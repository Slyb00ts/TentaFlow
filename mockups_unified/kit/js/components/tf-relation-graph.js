// ============ File: tf-relation-graph.js - Interactive relation graph for the SDK and first-party views ============
//
// SDK inputs: nodes, edges, layout, interactive, maxNodes, selectedNodeId.
// Streamed views: setGraph({ nodes, edges, scope }) followed by patchGraph
// upserts and removals. Node IDs are local to the view. stableKey is an opaque
// identifier for its position within a user-specific scope. Controls opt in
// through the controls attribute. All exploration stays inside this element.

import { I18n } from '../i18n.js';
import { GraphModel, rememberLayout, withinDates } from './relation-graph/model.js';
import { graphSurface, readPalette } from './relation-graph/renderer.js';
import { day, GraphControls } from './relation-graph/controls.js';

const LAYOUTS = ['force_directed', 'hierarchical', 'radial', 'manual'];
const CLICK_SLOP = 4;
const MAX_NODES = 50000;

// Index only the delta. A change to one link should not allocate two
// additional full-size ID maps before the new adjacency is constructed.
function mergeRows(rows, upserts, deleted, endpoints) {
  if (!deleted.size && !upserts.length && !endpoints?.size) return rows;
  const pending = new Map(upserts.map(row => [row.id, row]));
  const next = [];
  for (const row of rows) {
    if (deleted.has(row.id)) continue;
    if (endpoints?.size && (endpoints.has(row.sourceId) || endpoints.has(row.targetId))) continue;
    next.push(pending.get(row.id) ?? row);
    pending.delete(row.id);
  }
  for (const row of pending.values()) next.push(row);
  return next;
}

export class TfRelationGraph extends HTMLElement {
  static get observedAttributes() { return ['controls']; }

  constructor() {
    super();
    this._nodes = [];
    this._edges = [];
    this._scope = null;
    this._layout = 'force_directed';
    this._interactive = true;
    this._maxNodes = MAX_NODES;
    this._selectedId = null;
    this._hover = -1;
    this._query = '';
    this._filters = {};
    this._colorBy = 'nodeType';
    this._path = null;
    this._listMode = false;
    this._paused = false;
    this._media = window.matchMedia?.('(prefers-reduced-motion: reduce)');
    this._reducedMotion = Boolean(this._media?.matches);
    this._motionChanged = e => { this.reducedMotion = e.matches; };
    this._glChanged = available => {
      this._unavailable = !available;
      this._syncMode();
    };
    this._visible = false;
    this._view = { x: 0, y: 0, k: 1 };
    this._size = { w: 800, h: 500, dpr: 1 };
    this._pointers = new Map();
    this._raf = 0;
  }

  connectedCallback() {
    if (!this._canvas) {
      this._canvas = document.createElement('canvas');
      this._canvas.className = 'tf-graph-overlay';
      this._canvas.setAttribute('role', 'img');
      this._canvas.tabIndex = this.interactive ? 0 : -1;
      this.append(this._canvas);
      this._bindPointerEvents();
      this._canvas.addEventListener('keydown', e => this._keyDown(e));
    }
    this._media?.addEventListener('change', this._motionChanged);
    this._language = I18n.subscribe(() => this._mountControls());
    this._ro = new window.ResizeObserver(() => this._resize());
    this._ro.observe(this);
    this._io = new window.IntersectionObserver(entries => {
      const shown = entries.at(-1).isIntersecting;
      if (shown === this._visible) return;
      this._visible = shown;
      if (shown) this._resize();
      this._syncMode();
    });
    this._io.observe(this);
    this._theme = new window.MutationObserver(() => {
      this._palette = null;
      this._requestFrame();
    });
    this._theme.observe(document.documentElement, {
      attributes: true, attributeFilter: ['class', 'data-theme', 'style'],
    });
    this._rebuild();
    this._mountControls();
  }

  disconnectedCallback() {
    this._media?.removeEventListener('change', this._motionChanged);
    this._language?.();
    this._ro?.disconnect();
    this._io?.disconnect();
    this._theme?.disconnect();
    this._visible = false;
    this._suspend();
    this._surface?.clients.delete(this._glChanged);
    this._surface = null;
    this._ui?.destroy();
    this._ui = null;
    rememberLayout(this._scope, this._graph);
  }

  attributeChangedCallback(name, before, value) {
    if (before !== value && this._canvas && this.isConnected) this._mountControls();
  }

  get controls() { return this.hasAttribute('controls'); }
  set controls(on) { this.toggleAttribute('controls', Boolean(on)); }

  get nodes() { return this._nodes; }
  set nodes(value) {
    const nodes = Array.isArray(value) ? value : [];
    if (this.isConnected && this._graph && nodes.length === this._nodes.length
        && this._updateNodes(nodes, true)) return;
    this._nodes = nodes.slice();
    if (this.isConnected) this._rebuild();
  }

  get edges() { return this._edges; }
  set edges(value) {
    const edges = Array.isArray(value) ? value : [];
    if (this.isConnected && this._graph && edges.length === this._edges.length
        && this._updateEdges(edges, [], true)) return;
    this._edges = edges.slice();
    if (this.isConnected) this._rebuild();
  }

  get maxNodes() { return this._maxNodes; }
  set maxNodes(value) {
    const n = Number(value);
    const limit = Number.isInteger(n) && n > 0 ? Math.min(MAX_NODES, n) : MAX_NODES;
    if (limit === this._maxNodes) return;
    this._maxNodes = limit;
    if (this.isConnected) this._rebuild();
  }

  get layout() { return this._layout; }
  set layout(value) {
    const layout = LAYOUTS.includes(value) ? value : 'force_directed';
    if (layout === this._layout) return;
    this._layout = layout;
    this._manualCamera = false;
    if (this.isConnected) this._rebuild();
  }

  get interactive() { return this._interactive; }
  set interactive(value) {
    this._interactive = Boolean(value);
    if (this._canvas) this._canvas.tabIndex = this._interactive ? 0 : -1;
  }

  get selectedNodeId() { return this._selectedId; }
  set selectedNodeId(id) {
    if (typeof id !== 'string' || (this._graph && !this._sim.has(id))) id = null;
    if (this._selectedId === id) return;
    this._selectedId = id;
    this._flight = null;
    this._anchor = null;
    this._ui?.updateSelection();
    this._invalidate();
  }

  get reducedMotion() { return this._reducedMotion; }
  set reducedMotion(value) {
    if (this._reducedMotion === Boolean(value)) return;
    this._reducedMotion = Boolean(value);
    this._stopWorker();
    this._startWorker();
    this._requestFrame();
  }

  get colorBy() { return this._colorBy; }
  set colorBy(key) {
    if (!['nodeType', 'group', 'owner', 'project'].includes(key) || this._colorBy === key) return;
    this._colorBy = key;
    this._ui?.updateColors();
    this._requestFrame();
  }

  get paused() { return this._paused; }
  set paused(value) {
    this._paused = Boolean(value);
    if (this._paused) this._stopWorker();
    else this._startWorker();
    this._ui?.updateMode();
  }

  get listMode() { return this._listMode || Boolean(this._unavailable); }
  set listMode(value) {
    this._listMode = Boolean(value);
    this._syncMode();
  }

  setGraph({ nodes, edges, scope = null }) {
    if (scope === this._scope && this.isConnected && this._graph
        && nodes.length === this._nodes.length && edges.length === this._edges.length
        && this._updateEdges(edges, nodes, true)) return;
    if (scope !== this._scope) {
      rememberLayout(this._scope, this._graph);
      this._scope = scope;
      this._graph = null;
      this._selectedId = null;
      this._manualCamera = false;
      this._query = '';
      this._filters = {};
      this._ui?.reset();
    }
    this._nodes = nodes.slice();
    this._edges = edges.slice();
    if (this.isConnected) this._rebuild();
  }

  nodeById(id) {
    return this._graph?.nodes[this._sim.get(id)];
  }

  patchGraph({ nodes = [], edges = [], removeNodes = [], removeEdges = [] }) {
    if (!removeNodes.length && !removeEdges.length) {
      if (!nodes.length && !edges.length) return;
      if (this.isConnected && (edges.length ? this._updateEdges(edges, nodes) : this._updateNodes(nodes))) return;
    }
    const removed = new Set(removeNodes);
    this._nodes = mergeRows(this._nodes, nodes, removed);
    this._edges = mergeRows(this._edges, edges, new Set(removeEdges), removed);
    if (this.isConnected) this._rebuild();
  }

  _updateEdges(edges, nodes, ordered = false) {
    const g = this._graph;
    for (let k = 0; k < edges.length; k++) {
      const e = edges[k];
      const i = ordered ? k : g.edgeIds.get(e.id);
      const old = g.edges[i];
      if (!old || old.id !== e?.id || this._edges[i] !== old || old.edgeType !== e.edgeType
          || old.sourceId !== e.sourceId || old.targetId !== e.targetId) return false;
    }
    if (nodes.length && !this._updateNodes(nodes, ordered)) return false;
    const max = g.maxWeight;
    const threshold = this._filters.minWeight;
    let mask = false, rescan = false;
    for (let k = 0; k < edges.length; k++) {
      const e = edges[k];
      const i = ordered ? k : g.edgeIds.get(e.id);
      const old = g.edges[i];
      g.edges[i] = this._edges[i] = e;
      if (e.weight !== old.weight) {
        if (threshold != null && ((old.weight ?? 1) >= threshold) !== ((e.weight ?? 1) >= threshold)) mask = true;
        if (old.weight === max) rescan = true;
        g.maxWeight = Math.max(g.maxWeight, e.weight ?? 0);
      }
      if (e.weight !== old.weight || e.tone !== old.tone || e.dashed !== old.dashed) g.dirtyEdges.add(i);
    }
    if (rescan && g.maxWeight === max) {
      g.maxWeight = 0;
      for (const edge of g.edges) g.maxWeight = Math.max(g.maxWeight, edge.weight ?? 0);
    }
    if (max !== g.maxWeight && this._ui?.panel && !this._ui.panel.hidden) this._ui.buildFilters();
    if (mask) this.setFilters(this._filters);
    else if (g.dirtyEdges.size) this._requestFrame();
    return true;
  }

  _updateNodes(nodes, ordered = false) {
    const graph = this._graph;
    // Saving a document changes its timestamp as well as its label.
    // Neither change restarts the layout or uploads the edge instances.
    // Check the whole batch before applying any in-place updates.
    for (let k = 0; k < nodes.length; k++) {
      const n = nodes[k];
      const i = ordered ? k : graph.ids.get(n.id);
      const old = graph.nodes[i];
      if (!old || old.id !== n?.id || this._nodes[i] !== old
          || old.stableKey !== n.stableKey || old.nodeType !== n.nodeType
          || old.group !== n.group || old.weight !== n.weight
          || old.x !== n.x || old.y !== n.y) return false;
    }
    let labels = false, options = false, mask = false, paint = false;
    const filters = this._filters;
    for (let k = 0; k < nodes.length; k++) {
      const n = nodes[k];
      const i = ordered ? k : graph.ids.get(n.id);
      const old = graph.nodes[i];
      graph.nodes[i] = this._nodes[i] = n;
      const tags = old.tags?.length !== n.tags?.length || old.tags?.some((tag, j) => tag !== n.tags[j]);
      const folder = old.folder !== n.folder, owner = old.owner !== n.owner;
      const project = old.project !== n.project, date = old.date !== n.date;
      const newDay = date && day(old.date) !== day(n.date);
      const colored = old.tone !== n.tone || old[this._colorBy] !== n[this._colorBy];
      if (old.label !== n.label) {
        labels = true;
        graph.folded[i] = undefined;
      }
      if (tags || folder || owner || project || (newDay && this._ui?.changesTimeline(old.date, n.date))) options = true;
      if ((tags && filters.tags) || (folder && filters.folders) || (owner && filters.owners)
          || (project && filters.projects) || (date && withinDates(old.date, filters.from, filters.to)
            !== withinDates(n.date, filters.from, filters.to))) mask = true;
      if (colored) paint = true;
      if (colored || folder || owner || project || newDay || old.label !== n.label
          || old.docId !== n.docId || old.projectId !== n.projectId) this._ui?.updateNode(n.id);
    }
    if (options && this._ui?.panel && !this._ui.panel.hidden) this._ui.buildFilters();
    if (paint) {
      graph.colorRevision++;
      this._ui?.updateColors(false);
    }
    if (mask) this.setFilters(filters);
    else if (labels && this._query) this.search(this._query);
    else if (labels || paint) this._requestFrame(!paint);
    return true;
  }

  // A local graph may start empty or regain its center after a move.
  // The stream describes available hops. A new scope starts with direct
  // neighbours, and subsequent updates retain the reader's chosen radius.
  setNeighborhood(centerId, maxDepth) {
    if (centerId == null) return;
    const filters = this._filters;
    if (filters.centerId === centerId && filters.maxDepth === maxDepth) return;
    this.setFilters({ ...filters, centerId, maxDepth, depth: Math.min(maxDepth, filters.depth ?? 1) });
  }

  setFilters(filters = {}) {
    this._filters = { ...filters };
    if (!this._graph) return;
    this._graph.filter(this._filters);
    this._hover = -1;
    if (!this._graph.visible[this._sim.get(this._anchor)]) this._anchor = this._flight = null;
    this._path = null;
    this._edgeMask = null;
    this._results = this._graph.search(this._query, 20);
    this._ui?.updateFilters();
    this._invalidate();
  }

  search(query, limit = 20) {
    this._query = String(query ?? '').trim();
    this._results = this._graph?.search(this._query, limit) ?? [];
    this._ui?.updateSearch();
    this._invalidate();
    return this._results;
  }

  focusNode(id) {
    const i = this._sim?.get(id);
    if (!this._graph?.visible[i]) return false;
    this.selectedNodeId = id;
    this._manualCamera = true;
    this._anchor = id;
    this._flight = { index: i, from: this._view, start: performance.now() };
    this._requestFrame();
    return true;
  }

  pinNode(id, pinned = true) {
    const i = this._sim?.get(id);
    if (i == null) return;
    const g = this._graph;
    const changed = Boolean(g.pinned[i]) !== pinned;
    if (!changed && !this._worker) return;
    g.pinned[i] = Number(pinned);
    if (!pinned) g.warm[i] = 1;
    if (this._worker) {
      this._worker.postMessage({
        type: 'pin', index: i, pinned, x: g.positions[i * 2], y: g.positions[i * 2 + 1],
      });
    } else if (!pinned) this._startWorker();
    if (changed) {
      if (this._selectedId === id) this._ui?.updateSelection();
      this._invalidate();
    }
  }

  showPath(fromId, toId) {
    this._path = this._graph?.shortestPath(fromId, toId) ?? null;
    this._edgeMask = null;
    this._invalidate();
    return this._path?.nodes.map(i => this._graph.nodes[i].id) ?? [];
  }

  fitView() {
    this._manualCamera = false;
    this._flight = this._anchor = null;
    if (this._graph) this._fit();
    this._requestFrame();
  }

  zoomBy(factor) {
    this._zoomAt(this._size.w / 2, this._size.h / 2, factor);
  }

  _rebuild() {
    this._stopWorker();
    this._flight = null;
    this._path = null;
    this._edgeMask = null;
    this._hover = -1;
    this._drag = this._pinch = null;
    this._pointers.clear();
    const selected = this.nodeById(this._selectedId);
    const g = new GraphModel(this._nodes, this._edges, this._maxNodes, this.layout, this._graph, this._scope);
    this._graph = g;
    this._sim = g.ids;
    this._edgeList = g.edges;
    if (selected) {
      // Dense IDs may be reassigned across snapshots of the same view.
      const i = g.index.get(selected.stableKey ?? selected.id);
      this._selectedId = g.nodes[i]?.id ?? null;
      if (this._anchor) this._anchor = this._selectedId;
    } else if (!this._sim.has(this._selectedId)) {
      this._selectedId = this._anchor = null;
    }
    if (Object.keys(this._filters).length) g.filter(this._filters);
    this._results = g.search(this._query, 20);
    this._ui?.updateData();
    if (!this._manualCamera) this._fit();
    this._startWorker();
    this._invalidate();
  }

  _mountControls() {
    this._canvas.setAttribute('aria-label', I18n.t('relationGraph.canvas'));
    this._ui?.destroy();
    this._ui = new GraphControls(this);
    this._ui.updateData();
    this._ui.updateMode();
    this._requestFrame();
  }

  _syncMode() {
    if (!this.isConnected || !this._canvas) return;
    // Do not initialise a graphics context or start a worker when constructing
    // an editor's hidden context tab.
    if (this._visible && !this._surface && !this._listMode) {
      this._surface = graphSurface(this.ownerDocument);
      this._surface.clients.add(this._glChanged);
      this._unavailable = !this._surface.gl || this._surface.gl.isContextLost();
    }
    this._canvas.hidden = this.listMode;
    if (this._visible && !this.listMode) {
      this._startWorker();
      this._requestFrame();
    } else {
      this._suspend();
    }
    this._ui?.updateMode();
  }

  _suspend() {
    this._stopWorker();
    if (this._raf) cancelAnimationFrame(this._raf);
    this._raf = 0;
    this._surface?.release(this._canvas);
    this._pointers.clear();
    this._pinch = this._drag = null;
  }

  _startWorker() {
    const g = this._graph;
    if (this._worker || !this._visible || !g || this.paused || this.listMode
      || g.layout !== 'force_directed' || !g.warm.includes(1) || g.nodes.length < 2) return;
    const worker = new Worker(new URL('./relation-graph/layout-worker.js', import.meta.url), { type: 'module' });
    this._worker = worker;
    worker.onmessage = ({ data }) => {
      if (this._worker !== worker) return;
      const previous = g.positions;
      const pos = data.positions;
      // A worker frame may have been queued just before a drag or pin.
      for (let i = 0; i < g.pinned.length; i++) {
        if (!g.pinned[i]) continue;
        pos[i * 2] = previous[i * 2];
        pos[i * 2 + 1] = previous[i * 2 + 1];
      }
      g.positions = pos;
      g.updateGrid();
      if (data.done) {
        this._stopWorker();
        g.warm.fill(0);
        rememberLayout(this._scope, g);
      } else {
        worker.postMessage({ type: 'recycle', positions: previous }, [previous.buffer]);
      }
      if (!this._manualCamera) this._fit();
      this._requestFrame();
    };
    worker.onerror = () => {
      if (this._worker !== worker) return;
      this._stopWorker();
      this._unavailable = true;
      this._syncMode();
    };
    worker.postMessage({
      type: 'start', positions: g.positions, groups: g.groups, pairs: g.pairs,
      pinned: g.pinned, warm: g.warm, reducedMotion: this.reducedMotion,
    });
  }

  _stopWorker() {
    this._worker?.terminate();
    this._worker = null;
  }

  _resize() {
    if (!this._visible) return;
    const w = Math.max(1, this.clientWidth);
    const h = Math.max(1, this.clientHeight);
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    this._size = { w, h, dpr };
    this._canvas.width = Math.round(w * dpr);
    this._canvas.height = Math.round(h * dpr);
    if (!this._manualCamera) this._fit();
    this._requestFrame();
  }

  _fit() {
    const g = this._graph;
    if (!g.nodeCount) return;
    const { w, h } = this._size;
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (let i = 0; i < g.nodes.length; i++) {
      if (!g.visible[i]) continue;
      const x = g.positions[i * 2], y = g.positions[i * 2 + 1], r = g.radii[i];
      minX = Math.min(minX, x - r);
      minY = Math.min(minY, y - r);
      maxX = Math.max(maxX, x + r);
      maxY = Math.max(maxY, y + r);
    }
    const top = !this.controls && this._filters.centerId != null ? 48 : 0;
    const height = Math.max(80, h - (this.controls ? 110 : top));
    const k = Math.min(2, 0.88 * w / Math.max(100, maxX - minX), 0.88 * height / Math.max(100, maxY - minY));
    this._view = { k, x: w / 2 - (maxX + minX) * k / 2, y: (h + top) / 2 - (maxY + minY) * k / 2 };
  }

  _zoomAt(x, y, factor) {
    this._manualCamera = true;
    this._flight = this._anchor = null;
    const view = this._view;
    const k = Math.min(6, Math.max(0.001, view.k * factor));
    const scale = k / view.k;
    this._view = { k, x: x - (x - view.x) * scale, y: y - (y - view.y) * scale };
    this._requestFrame();
  }

  _hit(x, y) {
    const v = this._view;
    return this._graph.pickNode((x - v.x) / v.k, (y - v.y) / v.k, v.k);
  }

  _select(id, focus = false) {
    if (!this.interactive) return;
    if (focus) this.focusNode(id);
    else this.selectedNodeId = id;
    this._ui?.select(id);
    this.dispatchEvent(new CustomEvent(id ? 'node_click' : 'deselect', { detail: id ? { node_id: id } : {} }));
  }

  _open(id) {
    if (!this.interactive || !this._graph.visible[this._sim.get(id)]) return;
    if (this.canOpenNode && !this.canOpenNode(this.nodeById(id))) return;
    this.dispatchEvent(new CustomEvent('node_open', { detail: { node_id: id } }));
  }

  _keyDown(e) {
    if (!this.interactive || e.altKey || e.ctrlKey || e.metaKey) return;
    const g = this._graph;
    switch (e.key) {
      case '0': this.fitView(); break;
      case '+': case '=': this.zoomBy(1.3); break;
      case '-': this.zoomBy(1 / 1.3); break;
      case 'Escape': this._select(null); break;
      case 'Enter': this._open(this.selectedNodeId); break;
      case ' ': {
        const i = this._sim.get(this._selectedId);
        if (i != null) this.pinNode(this._selectedId, !g.pinned[i]);
        break;
      }
      case '/': this._ui?.focusSearch(); break;
      case 'l': this.listMode = true; break;
      case 'ArrowRight': case 'ArrowDown': case 'ArrowLeft': case 'ArrowUp': {
        const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : -1;
        let i = this._sim.get(this._selectedId) ?? (step === 1 ? -1 : 0);
        for (let k = 0; k < g.nodes.length; k++) {
          i = (i + step + g.nodes.length) % g.nodes.length;
          if (!g.visible[i]) continue;
          this._select(g.nodes[i].id, true);
          break;
        }
        break;
      }
      default: return;
    }
    e.preventDefault();
    e.stopPropagation();
  }

  _bindPointerEvents() {
    const cv = this._canvas;
    const point = e => {
      const rect = cv.getBoundingClientRect();
      return { x: e.clientX - rect.left, y: e.clientY - rect.top };
    };
    cv.addEventListener('wheel', e => {
      if (!this.interactive) return;
      e.preventDefault();
      const p = point(e);
      this._zoomAt(p.x, p.y, Math.exp(-e.deltaY * 0.0016));
    }, { passive: false });
    cv.addEventListener('pointerdown', e => {
      if (!this.interactive || e.button !== 0) return;
      const p = point(e);
      this._flight = this._anchor = null;
      this._pointers.set(e.pointerId, p);
      if (e.pointerId != null) cv.setPointerCapture?.(e.pointerId);
      if (this._pointers.size >= 2) {
        const [a, b] = this._pointers.values();
        this._pinch = Math.hypot(a.x - b.x, a.y - b.y) || 1;
        this._drag = null;
      } else {
        this._drag = { ...p, i: this._hit(p.x, p.y), moved: false, from: this._view };
      }
    });
    cv.addEventListener('pointermove', e => {
      if (!this.interactive) return;
      const p = point(e);
      if (this._pointers.has(e.pointerId)) this._pointers.set(e.pointerId, p);
      if (this._pinch) {
        const [a, b] = this._pointers.values();
        const dist = Math.hypot(a.x - b.x, a.y - b.y) || 1;
        this._zoomAt((a.x + b.x) / 2, (a.y + b.y) / 2, dist / this._pinch);
        this._pinch = dist;
        return;
      }
      const drag = this._drag;
      if (!drag) {
        this._setHover(this._hit(p.x, p.y));
        return;
      }
      const dx = p.x - drag.x, dy = p.y - drag.y;
      if (!drag.moved && Math.hypot(dx, dy) < CLICK_SLOP) return;
      this._manualCamera = drag.moved = true;
      const v = drag.from;
      if (drag.i < 0) {
        this._view = { x: v.x + dx, y: v.y + dy, k: v.k };
      } else {
        const g = this._graph;
        g.positions[drag.i * 2] = (p.x - v.x) / v.k;
        g.positions[drag.i * 2 + 1] = (p.y - v.y) / v.k;
        g.updateGrid();
        this.pinNode(g.nodes[drag.i].id);
      }
      this._requestFrame();
    });
    cv.addEventListener('pointerleave', () => this._setHover(-1));
    const release = e => {
      this._pointers.delete(e.pointerId);
      if (this._pointers.size < 2) this._pinch = null;
      const drag = this._drag;
      this._drag = null;
      if (!this.interactive || !drag || drag.moved || e.type !== 'pointerup') return;
      if (drag.i >= 0) {
        const node = this._graph.nodes[drag.i];
        if (this.openOnClick && (!this.canOpenNode || this.canOpenNode(node))) this._open(node.id);
        else this._select(node.id);
        return;
      }
      const p = point(e);
      const v = this._view;
      const edge = this._graph.pickEdge((p.x - v.x) / v.k, (p.y - v.y) / v.k, v.k);
      if (edge >= 0) {
        this.dispatchEvent(new CustomEvent('edge_click', { detail: { edge_id: this._edgeList[edge].id } }));
      } else if (this._selectedId !== null) this._select(null);
    };
    cv.addEventListener('pointerup', release);
    cv.addEventListener('pointercancel', release);
    cv.addEventListener('dblclick', e => {
      if (this.openOnClick) return;
      const p = point(e);
      const i = this._hit(p.x, p.y);
      if (i >= 0) this._open(this._graph.nodes[i].id);
    });
  }

  _setHover(i) {
    if (this._hover === i) return;
    this._hover = i;
    this._canvas.style.cursor = i < 0 ? 'grab' : 'pointer';
    this._invalidate();
  }

  _invalidate() {
    this._state = null;
    this._requestFrame();
  }

  _highlights() {
    const g = this._graph;
    const flags = g.visible.slice();
    const selected = this._sim.get(this._selectedId);
    for (let i = 0; i < flags.length; i++) {
      if (g.matches[i]) flags[i] |= 8;
      if (g.pinned[i]) flags[i] |= 32;
    }
    for (const i of [selected, this._hover]) {
      if (!g.visible[i]) continue;
      flags[i] |= 4;
      for (let j = g.offsets[i]; j < g.offsets[i + 1]; j++) {
        const p = g.adj[j];
        if (g.edgeVisible[p >> 1]) flags[g.pairs[p]] |= 2;
      }
    }
    if (!this._edgeMask) {
      this._edgeMask = g.edgeVisible;
      if (this._path) {
        this._edgeMask = g.edgeVisible.slice();
        for (const e of this._path.edges) this._edgeMask[e] = 2;
      }
    }
    if (this._path) for (const i of this._path.nodes) flags[i] |= 16;
    const focus = Boolean(g.visible[selected] || this._hover >= 0 || this._query || this._path);
    return { nodes: flags, edges: this._edgeMask, focus };
  }

  _requestFrame(labelsOnly = false) {
    if (!this._visible || !this.isConnected || this.listMode) return;
    if (this._raf) {
      if (!labelsOnly) this._labelsOnly = false;
      return;
    }
    this._labelsOnly = labelsOnly;
    this._raf = requestAnimationFrame(now => {
      this._raf = 0;
      if (!this._surface?.gl || this.listMode) return;
      // Reuse a still frame underneath the label overlay. A simultaneous
      // pan, layout tick or edit to an edge always promotes it to a full draw.
      if (this._labelsOnly && this._surface.graph === this._graph && this._state && this._palette) {
        this._drawLabels();
        return;
      }
      if (this._flight) {
        const { from, index, start } = this._flight;
        const t = this.reducedMotion ? 1 : Math.min(1, Math.max(0, now - start) / 280);
        const ease = 1 - (1 - t) ** 3;
        const target = Math.max(1, from.k);
        const p = this._graph.positions;
        this._view = {
          k: from.k + (target - from.k) * ease,
          x: from.x + (this._size.w / 2 - p[index * 2] * target - from.x) * ease,
          y: from.y + (this._size.h / 2 - p[index * 2 + 1] * target - from.y) * ease,
        };
        if (t >= 1) this._flight = null;
        else this._requestFrame();
      } else if (this._anchor) {
        const i = this._sim.get(this._anchor);
        const p = this._graph.positions;
        const k = this._view.k;
        this._view = { k, x: this._size.w / 2 - p[2 * i] * k, y: this._size.h / 2 - p[2 * i + 1] * k };
      }
      this._palette ??= readPalette(this);
      this._state ??= this._highlights();
      this._surface.draw(this._canvas, this._graph, this._view, this._size, this._palette, this._colorBy, this._state);
      this._drawLabels();
    });
  }

  _drawLabels() {
    const g = this._graph;
    const ctx = this._canvas.getContext('2d');
    const { w, h, dpr } = this._size;
    const { k, x, y } = this._view;
    const palette = this._palette.css;
    const selected = this._sim.get(this._selectedId);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    ctx.lineWidth = 3;
    ctx.lineJoin = 'round';
    ctx.strokeStyle = palette.bg;
    ctx.textBaseline = 'middle';
    const boxes = [];
    const budget = Math.min(90, 8 + Math.floor(w * h * Math.min(1, k) / 11000));
    let measured = 0;
    const label = i => {
      if (!g.visible[i]) return;
      const px = g.positions[i * 2] * k + x, py = g.positions[i * 2 + 1] * k + y;
      if (px < 0 || px > w || py < 0 || py > h) return;
      const text = g.nodes[i].label;
      if (!text) return;
      const active = selected === i || this._hover === i;
      const highlighted = (this._state.nodes[i] & 30) !== 0;
      if (!highlighted && this._state.focus) return;
      measured++;
      ctx.font = active ? '700 13px Manrope, system-ui' : '600 12px Manrope, system-ui';
      const width = Math.min(ctx.measureText(text).width, Math.max(1, w - 12));
      const left = Math.max(6, Math.min(px - width / 2, w - width - 6));
      const offset = Math.max(2, g.radii[i] * k) + 10;
      const top = py + offset + 10 > h ? py - offset : py + offset;
      if (boxes.some(b => Math.abs(b.top - top) < 17 && b.right + 5 > left && left + width + 5 > b.left)) return;
      boxes.push({ left, right: left + width, top });
      ctx.fillStyle = active || highlighted ? palette.text : palette['text-2'];
      ctx.strokeText(text, left, top, width);
      ctx.fillText(text, left, top, width);
    };
    label(this._hover);
    if (selected !== this._hover) label(selected);
    for (const i of g.priority) {
      if (boxes.length >= budget || measured > budget * 4) break;
      if (i !== this._hover && i !== selected) label(i);
    }
  }
}

if (!customElements.get('tf-relation-graph')) customElements.define('tf-relation-graph', TfRelationGraph);
