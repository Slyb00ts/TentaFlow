// ============ File: model.js - Dense local graph indices, visibility, navigation and picking ============

import { foldTableInstalled, foldText } from '../../sdk-runtime/collection-query.js';

const GOLDEN_ANGLE = 2.399963229728653;
const MAX_RADIUS = 24;
const EDGE_SLOP = 5;

export function withinDates(date, from, to) {
  return (from == null || (Number.isFinite(date) && date >= from))
    && (to == null || (Number.isFinite(date) && date <= to));
}

export function hashKey(key) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < key.length; i++) hash = Math.imul(hash ^ key.charCodeAt(i), 0x01000193);
  return hash >>> 0;
}

// A scope is supplied by the authenticated view. Only positions and opaque
// stable keys survive its removal, never labels, edges or search terms.
const layouts = new Map();

export function rememberLayout(scope, graph) {
  if (!scope || !graph?.nodes.length || graph.layout !== 'force_directed') return;
  layouts.delete(scope);
  if (layouts.size >= 4) layouts.delete(layouts.keys().next().value);
  layouts.set(scope, {
    index: graph.index,
    positions: graph.positions.slice(),
    pinned: graph.pinned.slice(),
    warm: graph.warm.slice(),
  });
}

function asSet(values) {
  return values == null ? null : new Set(values);
}

export class GraphModel {
  constructor(nodes, edges, maxNodes, layout, previous, scope) {
    this.layout = layout;
    this.nodes = [];
    this.edges = [];
    this.ids = new Map();
    this.index = new Map();
    this.edgeIds = new Map();
    this.nodeTypes = new Set();
    this.edgeTypes = new Set();
    this.dirtyEdges = new Set();
    this.maxWeight = 0;
    this.folded = [];
    const indexLabels = foldTableInstalled();
    for (const node of nodes) {
      if (this.nodes.length >= maxNodes) break;
      if (!node?.id || typeof node.id !== 'string' || this.ids.has(node.id)) continue;
      this.ids.set(node.id, this.nodes.length);
      this.index.set(node.stableKey ?? node.id, this.nodes.length);
      this.nodeTypes.add(node.nodeType);
      // Fold once in source order. Doing this on the first keystroke in
      // degree order causes an expensive random walk for large graphs.
      if (indexLabels) {
        const i = this.nodes.length;
        const cached = previous?.nodes[i]?.label === node.label ? previous?.folded[i] : null;
        this.folded.push(cached ?? foldText(node.label ?? ''));
      }
      this.nodes.push(node);
    }
    const n = this.nodes.length;
    const offsets = this.offsets = new Uint32Array(n + 1);
    const pairs = [];
    for (const edge of edges) {
      if (!edge?.id || this.edgeIds.has(edge.id)) continue;
      const a = this.ids.get(edge.sourceId);
      const b = this.ids.get(edge.targetId);
      if (a == null || b == null || a === b) continue;
      offsets[a + 1]++;
      offsets[b + 1]++;
      pairs.push(a, b);
      this.edgeIds.set(edge.id, this.edges.length);
      this.edges.push(edge);
      this.edgeTypes.add(edge.edgeType);
      this.maxWeight = Math.max(this.maxWeight, edge.weight ?? 0);
    }
    this.pairs = new Uint32Array(pairs);
    const radii = this.radii = new Uint8Array(n);
    const ranks = new Float32Array(n);
    const priority = this.priority = new Uint32Array(n);
    for (let i = 0; i < n; i++) {
      const degree = offsets[i + 1];
      const importance = Math.sqrt(degree);
      radii[i] = Math.min(MAX_RADIUS, 8 + importance * 2.5);
      ranks[i] = importance + (Number(this.nodes[i].weight) || 0);
      priority[i] = i;
      offsets[i + 1] += offsets[i];
    }
    priority.sort((a, b) => ranks[b] - ranks[a]);
    // Each row of the undirected adjacency names edge indices, so a filter
    // can exclude one of two parallel edges without disconnecting the other.
    this.adj = new Uint32Array(pairs.length);
    const write = offsets.slice();
    for (let i = 0; i < pairs.length; i++) this.adj[write[pairs[i]]++] = i ^ 1;

    this.visible = new Uint8Array(n).fill(1);
    this.edgeVisible = new Uint8Array(this.edges.length).fill(1);
    this.nodeCount = n;
    this.edgeCount = this.edges.length;
    this.matches = new Uint8Array(n);
    this.positions = new Float32Array(n * 2);
    this.positionRevision = 0;
    this.colorRevision = 0;
    this.pinned = new Uint8Array(n);
    this.groups = new Uint32Array(n);
    this.warm = new Uint8Array(n);
    this.grid = new PickingGrid(n);
    const cache = previous?.layout === layout ? previous : layouts.get(scope);
    if (layout === 'force_directed') this._seed(cache);
    else if (n) this._staticLayout();
    this.updateGrid();
  }

  _seed(cache) {
    const groups = new Map();
    const counts = [];
    const count = this.nodes.length;
    for (let i = 0; i < count; i++) {
      const n = this.nodes[i];
      const key = n.group ?? n.folder ?? '';
      if (!groups.has(key)) {
        groups.set(key, groups.size);
        counts.push(0);
      }
      this.groups[i] = groups.get(key);
      counts[this.groups[i]]++;
    }
    // A readable first frame precedes the worker's first iteration. Keep
    // groups on separate discs even for a graph with disconnected islands.
    const centers = [];
    const order = counts.map((_, i) => i).sort((a, b) => counts[b] - counts[a]);
    let area = 0;
    for (let k = 0; k < order.length; k++) {
      const group = order[k];
      const spread = 30 * Math.sqrt(counts[group]);
      const radius = k ? Math.sqrt(area) + spread : 0;
      centers[group] = [Math.cos(k * GOLDEN_ANGLE) * radius, Math.sin(k * GOLDEN_ANGLE) * radius, spread];
      area += spread * spread * 1.4;
    }
    for (let i = 0; i < count; i++) {
      const n = this.nodes[i];
      const key = n.stableKey ?? n.id;
      const old = cache?.index.get(key);
      if (old != null) {
        this.positions[i * 2] = cache.positions[old * 2];
        this.positions[i * 2 + 1] = cache.positions[old * 2 + 1];
        this.pinned[i] = cache.pinned[old];
        this.warm[i] = cache.warm[old];
        continue;
      }
      const seed = hashKey(String(key));
      const angle = seed * GOLDEN_ANGLE;
      const [x, y, spread] = centers[this.groups[i]];
      const r = (Math.imul(seed, 0x9e3779b1) >>> 0) / 4294967296;
      const dist = (spread + 20) * Math.sqrt(r);
      this.positions[i * 2] = x + dist * Math.cos(angle);
      this.positions[i * 2 + 1] = y + dist * Math.sin(angle);
      this.warm[i] = 1;
    }
  }

  _staticLayout() {
    if (this.layout === 'manual') {
      this.nodes.forEach((node, i) => {
        this.positions[2 * i] = Number.isFinite(node.x) ? node.x : 80 * Math.sqrt(i) * Math.cos(i * GOLDEN_ANGLE);
        this.positions[2 * i + 1] = Number.isFinite(node.y) ? node.y : 80 * Math.sqrt(i) * Math.sin(i * GOLDEN_ANGLE);
      });
      return;
    }
    const levels = this._walk(this.priority[0]);
    let outer = 0;
    for (const depth of levels) outer = Math.max(outer, depth + 1);
    const layers = new Map();
    levels.forEach((depth, i) => {
      const key = depth < 0 ? outer : depth;
      if (!layers.has(key)) layers.set(key, []);
      layers.get(key).push(i);
    });
    let radius = 0;
    for (let depth = 0; depth <= outer; depth++) {
      const layer = layers.get(depth);
      if (!layer) continue;
      if (depth) radius = Math.max(radius + 120, layer.length * 10);
      layer.forEach((i, k) => {
        const angle = k * 2 * Math.PI / layer.length;
        const radial = this.layout === 'radial';
        this.positions[2 * i] = radial ? radius * Math.cos(angle) : (k - (layer.length - 1) / 2) * 140;
        this.positions[2 * i + 1] = radial ? radius * Math.sin(angle) : depth * 130;
      });
    }
  }

  _walk(start, limit = Infinity, parents = null, end = -1) {
    const n = this.nodes.length;
    const depth = new Int32Array(n).fill(-1);
    if (!this.visible[start]) return depth;
    const queue = new Uint32Array(n);
    let next = 0;
    let size = 1;
    queue[0] = start;
    depth[start] = 0;
    while (next < size) {
      const i = queue[next++];
      if (depth[i] >= limit || i === end) break;
      for (let j = this.offsets[i]; j < this.offsets[i + 1]; j++) {
        const p = this.adj[j];
        const k = this.pairs[p];
        if (!this.edgeVisible[p >> 1] || !this.visible[k] || depth[k] >= 0) continue;
        depth[k] = depth[i] + 1;
        if (parents) parents[k] = p;
        queue[size++] = k;
      }
    }
    return depth;
  }

  filter(filters = {}) {
    const { centerId, depth, minWeight, from, to } = filters;
    const types = asSet(filters.nodeTypes);
    const links = asSet(filters.edgeTypes);
    const tags = asSet(filters.tags);
    const owners = asSet(filters.owners);
    const projects = asSet(filters.projects);
    const folders = asSet(filters.folders);
    for (let i = 0; i < this.nodes.length; i++) {
      const n = this.nodes[i];
      this.visible[i] = (!types || types.has(n.nodeType))
        && (!owners || owners.has(n.owner))
        && (!projects || projects.has(n.project))
        && (!folders || folders.has(n.folder))
        && (!tags || n.tags?.some(tag => tags.has(tag)))
        && withinDates(n.date, from, to) ? 1 : 0;
    }
    // The renderer uploads masks by identity. Camera moves and hover reuse
    // the current one and only a visibility change needs a fresh buffer.
    this.edgeVisible = new Uint8Array(this.edges.length);
    for (let i = 0; i < this.edges.length; i++) {
      const e = this.edges[i];
      this.edgeVisible[i] = (!links || links.has(e.edgeType))
        && (minWeight == null || (e.weight ?? 1) >= minWeight) ? 1 : 0;
    }
    const distances = centerId != null && depth != null ? this._walk(this.ids.get(centerId), depth) : null;
    this.nodeCount = 0;
    for (let i = 0; i < this.nodes.length; i++) {
      if (distances && distances[i] < 0) this.visible[i] = 0;
      this.nodeCount += this.visible[i];
    }
    this.edgeCount = 0;
    for (let i = 0; i < this.edges.length; i++) {
      this.edgeVisible[i] &= this.visible[this.pairs[i * 2]] & this.visible[this.pairs[i * 2 + 1]];
      this.edgeCount += this.edgeVisible[i];
    }
  }

  shortestPath(from, to) {
    const start = this.ids.get(from);
    const end = this.ids.get(to);
    if (!this.visible[start] || !this.visible[end]) return null;
    const parents = new Int32Array(this.nodes.length);
    if (this._walk(start, Infinity, parents, end)[end] < 0) return null;
    const nodes = [end];
    const edges = [];
    for (let i = end; i !== start;) {
      const p = parents[i];
      i = this.pairs[p ^ 1];
      edges.push(p >> 1);
      nodes.push(i);
    }
    return { nodes: nodes.reverse(), edges: edges.reverse() };
  }

  search(query, limit) {
    this.matches.fill(0);
    const needle = query.trim();
    if (!needle) return [];
    const terms = foldText(needle).split(/\s+/);
    const hits = [];
    const other = [];
    for (const i of this.priority) {
      if (!this.visible[i]) continue;
      const label = this.folded[i] ??= foldText(this.nodes[i].label ?? '');
      if (terms.length === 1 ? !label.includes(terms[0]) : !terms.every(term => label.includes(term))) continue;
      this.matches[i] = 1;
      const list = label.startsWith(terms[0]) ? hits : other;
      if (list.length < limit) list.push(this.nodes[i]);
    }
    return hits.concat(other).slice(0, limit);
  }

  updateGrid() {
    this.positionRevision++;
    this.grid.update(this.positions);
  }

  pickNode(x, y, scale) {
    return this.grid.nearest(this, x, y, scale);
  }

  pickEdge(x, y, scale) {
    const xy = this.positions;
    const delta = EDGE_SLOP / scale;
    let distance = delta * delta;
    let hit = -1;
    // An edge can cross the cursor without either end in the node's cell.
    // Test its bounds first, and only on a click that missed all nodes.
    for (let i = 0; i < this.edges.length; i++) {
      if (!this.edgeVisible[i]) continue;
      const a = this.pairs[i * 2] * 2;
      const b = this.pairs[i * 2 + 1] * 2;
      const ax = xy[a], ay = xy[a + 1], bx = xy[b], by = xy[b + 1];
      if (x + delta < Math.min(ax, bx) || x - delta > Math.max(ax, bx)
        || y + delta < Math.min(ay, by) || y - delta > Math.max(ay, by)) continue;
      const dx = bx - ax, dy = by - ay;
      const t = Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy || 1)));
      const d = (x - ax - t * dx) ** 2 + (y - ay - t * dy) ** 2;
      if (d < distance) {
        hit = i;
        distance = d;
      }
    }
    return hit;
  }
}

// Rebuilding a bounded grid after a worker update costs O(n), independently
// of the distance a user drags an outlier or the zoom of the camera.
class PickingGrid {
  constructor(n) {
    this.size = Math.ceil(Math.sqrt(n)) || 1;
    this.head = new Int32Array(this.size * this.size);
    this.next = new Int32Array(n);
  }

  update(xy) {
    let x = Infinity, y = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (let i = 0; i < xy.length; i += 2) {
      x = Math.min(x, xy[i]);
      y = Math.min(y, xy[i + 1]);
      maxX = Math.max(maxX, xy[i]);
      maxY = Math.max(maxY, xy[i + 1]);
    }
    this.x = x;
    this.y = y;
    this.cell = Math.max(1, (maxX - x + 1) / this.size, (maxY - y + 1) / this.size);
    this.head.fill(-1);
    for (let i = 0; i < this.next.length; i++) {
      const cx = Math.floor((xy[i * 2] - x) / this.cell);
      const cy = Math.floor((xy[i * 2 + 1] - y) / this.cell);
      const cell = cy * this.size + cx;
      this.next[i] = this.head[cell];
      this.head[cell] = i;
    }
  }

  nearest(model, x, y, scale) {
    const radius = MAX_RADIUS + 6 / scale;
    const x0 = Math.max(0, Math.floor((x - radius - this.x) / this.cell));
    const x1 = Math.min(this.size - 1, Math.floor((x + radius - this.x) / this.cell));
    const y0 = Math.max(0, Math.floor((y - radius - this.y) / this.cell));
    const y1 = Math.min(this.size - 1, Math.floor((y + radius - this.y) / this.cell));
    let closest = Infinity, hit = -1;
    for (let cy = y0; cy <= y1; cy++) {
      for (let cx = x0; cx <= x1; cx++) {
        for (let i = this.head[cy * this.size + cx]; i >= 0; i = this.next[i]) {
          if (!model.visible[i]) continue;
          const d = (x - model.positions[2 * i]) ** 2 + (y - model.positions[2 * i + 1]) ** 2;
          const reach = Math.max(2 / scale, model.radii[i]) + 4 / scale;
          if (d <= reach * reach && d < closest) {
            closest = d;
            hit = i;
          }
        }
      }
    }
    return hit;
  }
}
