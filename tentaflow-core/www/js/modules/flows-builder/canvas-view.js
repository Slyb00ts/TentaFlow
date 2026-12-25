// ===== File: flows-builder/canvas-view.js - draws a diagram and moves over it: steps, arrows, lanes, loops, view, pointer =====
//
// The editor of flows and of processes is one canvas. This half knows how the
// diagram looks and where the pointer is; canvas.js holds the model and its
// changes. Places of arrows and captions are worked out by route.js from sizes
// that are known without a layout, so nothing here is measured in the document.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { isPhone } from '/js/lib/workspace.js';
import '/js/components/tf-input.js';
import { getNodeDisplayTitle } from './node-i18n.js';
import { processTone } from './node-visuals.js';
import { CONDITION_CHARS, drawnRect, processBody, processBoundaryKind } from './bpmn.js';
import { acceptsIncoming, acceptsOutgoing, blockHtml, blockLine, blockSources, blockTone, cardSize, isGateway, isProcessCard, missingSettings, portOffset, portsForNode, stepCaption, stepHtml } from './cards.js';
import { attachDiagramControls } from './diagram-controls.js';
import { loadOptions, referencePending } from './references.js';
import { LANE_NAME, laneRows, poolRows } from './lanes.js';
import { readAnswer } from './outcomes.js';
import { boxesMeet, layoutDiagram, pieceBox, resetTextWidths, routeIsClean, routePath, routePieces, shortenRoute, textWidth, wrapText } from './route.js';

export const GRID = 10;
// A pool lower than this has no room for its name written upwards.
const FLAT_POOL = 90;
const DRAG_THRESHOLD = 4;
const HOLD_MS = 450;
const DOUBLE_TAP_MS = 330;
const MIN_ZOOM = 0.3;
const MAX_ZOOM = 2;
const MAX_FIT = 1.15;
// How small a drawing may open and still be read; a bigger one opens at its beginning.
const READABLE = { desk: { min: 0.7, open: 0.8 }, phone: { min: 0.6, open: 0.85 } };
const FRAME = 20;
const REVEAL_MARGIN = 46;
// However far the view is moved, this much of the drawing stays in sight.
const KEEP_IN_SIGHT = 120;
const PLUS_SIZE = 24;
const LOOP_PAD = 16;
const LOOP_HEAD = 36;

const snap = (value) => Math.round(value / GRID) * GRID || 0;
const icon = (id) => `<svg aria-hidden="true"><use href="#i-${id}"/></svg>`;
const middle = (box) => [box.x + box.w / 2, box.y + box.h / 2];

/** The name of a loop: what its author called it, or its place among the unnamed ones. */
export function loopName(regionId, order = 0) {
  const known = I18n.t(`flows_builder.loop_names.${regionId}`);
  if (known !== `flows_builder.loop_names.${regionId}`) return known;
  return /^loop_[0-9a-z]+_[0-9a-z]{4}$/u.test(regionId) ? String(order + 1) : regionId.replaceAll('_', ' ');
}

export class CanvasView {
  constructor(rootEl, opts) {
    this.root = rootEl;
    this.opts = opts;
    this.mode = opts.mode || 'flow';
    // A read-only canvas can be looked at and moved over; every change is
    // refused at the state level, not only hidden.
    this.readOnly = !!opts.readOnly;
    this.nodes = [];
    this.edges = [];
    this.templates = new Map();
    this.selectedIds = new Set();
    this.selectedEdgeId = null;
    this.runtimeOverlay = null;
    this.view = { x: FRAME, y: FRAME, zoom: 1 };
    this.onSelect = opts.onSelect || (() => {});
    this.onViewChange = opts.onViewChange || (() => {});
    this.onMenu = opts.onMenu || (() => {});
    this._layout = { routes: {}, caps: {}, labels: {}, boxes: [] };
    this._elements = new Map();
    this._pointers = new Map();
    this._pendingFit = null;
    this._opened = null;
    // The view as the author last set it, with the size of the canvas it was set for.
    this._own = { x: FRAME, y: FRAME, width: 0, height: 0 };
    // Lists of names the drawn blocks are waiting for.
    this._awaited = new Set();
    this._marker = `fb-arrow-${crypto.randomUUID()}`;
    this._buildDom();
    this._bindEvents();
    this._controls = opts.controls ? attachDiagramControls(this) : null;
    this._resizeObserver = new ResizeObserver(() => {
      // The panels around a drawing find their places after it has opened; until someone moves it, it opens again in the room it got.
      if (this._pendingFit) this[this._pendingFit]();
      else if (this._opened === this._viewKey(this._own) && !this._edited) this.openView();
      else this._followSize();
    });
    this._resizeObserver.observe(this.root);
    // Captions are measured in the font of the page; one that arrives late changes them.
    document.fonts?.ready.then(() => {
      if (!this.root.isConnected || !this.nodes.length) return;
      resetTextWidths();
      this.render();
    });
  }

  _buildDom() {
    this.root.classList.add('fb-canvas');
    this.root.innerHTML = `
      <div class="fb-canvas-world">
        <div class="fb-regions-layer"></div>
        <svg class="fb-edges" xmlns="http://www.w3.org/2000/svg">
          <defs>${['', '-taken'].map((kind) => `<marker id="${this._marker}${kind}" viewBox="0 0 10 10" refX="9" refY="5" markerUnits="userSpaceOnUse" markerWidth="10.5" markerHeight="10.5" orient="auto-start-reverse"><path class="fb-edge-head${kind && ' is-taken'}" d="M0 1L9 5L0 9z"/></marker>`).join('')}</defs>
          <g data-role="modeling-edges"></g><g data-role="edges"></g><path class="fb-edge-new" data-role="new-edge" hidden></path>
        </svg>
        <div class="fb-nodes-layer"></div>
        <span class="fb-plus" data-role="plus" role="button" tabindex="0" hidden aria-label="${escapeAttr(I18n.t('flows_builder.add_next'))}" title="${escapeAttr(I18n.t('flows_builder.add_next_hint'))}">${icon('plus')}</span>
      </div>
      <div class="fb-canvas-hint" data-role="hint" hidden>${icon('plus')}<div>${escapeHtml(I18n.t('flows_builder.canvas_hint'))}</div></div>`;
    this.world = this.root.querySelector('.fb-canvas-world');
    this.regionsLayer = this.root.querySelector('.fb-regions-layer');
    this.svg = this.root.querySelector('[data-role="edges"]');
    this.modelingSvg = this.root.querySelector('[data-role="modeling-edges"]');
    this.nodesLayer = this.root.querySelector('.fb-nodes-layer');
    this.newEdgeEl = this.root.querySelector('[data-role="new-edge"]');
    this.plusEl = this.root.querySelector('[data-role="plus"]');
    this.hintEl = this.root.querySelector('[data-role="hint"]');
  }

  _bindEvents() {
    const on = (target, type, handler, options) => {
      target.addEventListener(type, handler, options);
      this._unbind.push(() => target.removeEventListener(type, handler, options));
    };
    this._unbind = [];
    on(this.root, 'pointerdown', (event) => this._onPointerDown(event));
    on(window, 'pointermove', (event) => this._onPointerMove(event));
    on(window, 'pointerup', (event) => this._onPointerUp(event));
    on(window, 'pointercancel', (event) => this._onPointerCancel(event));
    on(this.root, 'wheel', (event) => this._onWheel(event), { passive: false });
    on(this.root, 'click', (event) => this._onClick(event));
    on(this.root, 'dblclick', (event) => { if (event.target.closest('.fb-node')) this._openStep(event.target.closest('.fb-node').dataset.nodeId); });
    on(this.root, 'contextmenu', (event) => this._onContextMenu(event));
    on(this.root, 'keydown', (event) => this._onKeyDown(event));
    on(this.root, 'scroll', () => this._onScroll());
  }

  destroy() {
    this._resizeObserver.disconnect();
    clearTimeout(this._holdTimer);
    clearTimeout(this._tapTimer);
    for (const unbind of this._unbind) unbind();
    this.root.innerHTML = '';
  }

  // -------------------------------------------------------------------------
  // Geometry
  // -------------------------------------------------------------------------
  _body() { return processBody(this.processModel, this.processPath, this.selectedProcessId); }

  node(id) { return this.nodes.find((candidate) => candidate.id === id); }

  _size(node) { return cardSize(node, this.templates.get(node.type)); }

  _box(node) { return { x: node.x, y: node.y, ...this._size(node) }; }

  _ports(node, side) { return portsForNode(node, this.templates.get(node.type))[side === 'in' ? 'inputs' : 'outputs']; }

  /** Whether an arrow may start at the step. */
  leadsOn(id) { return this._ports(this.node(id), 'out').length > 0; }

  _portPoint(node, port, side) {
    const { w } = this._size(node);
    const y = this.mode === 'bpmn' ? node.y + node.height / 2 : node.y + portOffset(this._ports(node, side), port);
    return { x: side === 'in' ? node.x : node.x + w, y };
  }

  /** The step a boundary event sits on. */
  _host(node) {
    return processBoundaryKind(node.type) ? this.nodes.find((candidate) => candidate.id === node.config.attachedToId) ?? null : null;
  }

  _boundarySide(node, host = this._host(node)) {
    if (!host) return 'b';
    const x = node.x + node.width / 2;
    const y = node.y + node.height / 2;
    return [['b', Math.abs(host.y + host.height - y)], ['t', Math.abs(host.y - y)],
      ['r', Math.abs(host.x + host.width - x)], ['l', Math.abs(host.x - x)]].sort((a, b) => a[1] - b[1])[0][0];
  }

  // Where an arrow may touch a step of a process: the end of the row it is read
  // along first, every other place at a price.
  _processPorts(node, into, other) {
    const { x, y, width: w, height: h } = node;
    const mx = x + w / 2;
    const my = y + h / 2;
    const at = (px, py, d, c) => ({ x: Math.round(px), y: Math.round(py), d, c });
    if (processBoundaryKind(node.type)) {
      const side = this._boundarySide(node);
      return [side === 'b' ? at(mx, y + h, 'b', 0) : side === 't' ? at(mx, y, 't', 0) : side === 'r' ? at(x + w, my, 'r', 0) : at(x, my, 'l', 0)];
    }
    const card = isProcessCard(node.type);
    const gate = isGateway(node.type);
    const main = into ? 'l' : 'r';
    const price = (d) => (d === main ? 0 : 16);
    const far = gate ? 260 : 24;
    const [alongSide, alongTop, inset] = card ? [Math.min(16, h / 2 - 8), Math.min(28, w / 2 - 8), 0] : gate ? [9, 9, 9] : [8, 8, 2];
    const ports = [];
    for (const [shift, cost] of [[0, 0], [alongSide, far], [-alongSide, far]]) {
      const q = shift ? inset : 0;
      ports.push(at(x + w - q, my + shift, 'r', price('r') + cost), at(x + q, my + shift, 'l', price('l') + cost));
    }
    for (const [shift, cost] of [[0, 0], [alongTop, far], [-alongTop, far]]) {
      const q = shift ? inset : 0;
      ports.push(at(mx + shift, y + q, 't', price('t') + cost), at(mx + shift, y + h - q, 'b', price('b') + cost));
    }
    if (card && other) {
      const ox = Math.round(other.x + other.width / 2);
      const oy = Math.round(other.y + other.height / 2);
      if (Math.abs(ox - mx) > 1 && ox > x + 16 && ox < x + w - 16) ports.push(at(ox, y, 't', price('t') + 14), at(ox, y + h, 'b', price('b') + 14));
      if (Math.abs(oy - my) > 1 && oy > y + 12 && oy < y + h - 12) ports.push(at(x + w, oy, 'r', price('r') + 14), at(x, oy, 'l', price('l') + 14));
    }
    return ports;
  }

  _edgePorts(edge, from, to) {
    if (this.mode === 'bpmn') return { a: this._processPorts(from, false, to), z: this._processPorts(to, true, from) };
    if (edge.kind === 'loop_back') {
      const below = (node) => { const { w, h } = this._size(node); return [{ x: node.x + w / 2, y: node.y + h, d: 'b' }]; };
      return { a: below(from), z: below(to) };
    }
    return { a: [{ ...this._portPoint(from, edge.from_port || 'full', 'out'), d: 'r' }], z: [{ ...this._portPoint(to, edge.to_port || 'in', 'in'), d: 'l' }] };
  }

  _edgeType(edge) {
    if (edge.kind === 'loop_back') return 'loop';
    const from = this.node(edge.from_node);
    return from ? (this._ports(from, 'out').find((port) => port.name === (edge.from_port || 'full'))?.type || 'any').toLowerCase() : 'any';
  }

  /** What is written on an arrow: the answer it is for, else its condition. */
  edgeCaption(edge) {
    if (this.mode !== 'bpmn') return '';
    if (this.node(edge.from_node)?.config.defaultFlowId === edge.id) {
      return this.edges.filter((other) => other.from_node === edge.from_node).length > 1 ? I18n.t('bpmn.default_path') : '';
    }
    return readAnswer(this, edge.condition)?.label || (edge.condition ?? '');
  }

  _loops() {
    const loops = new Map();
    for (const node of this.nodes) {
      if (!node.region) continue;
      const { w, h } = this._size(node);
      const box = loops.get(node.region) ?? { id: node.region, x: Infinity, y: Infinity, right: -Infinity, bottom: -Infinity };
      loops.set(node.region, { id: node.region, x: Math.min(box.x, node.x), y: Math.min(box.y, node.y), right: Math.max(box.right, node.x + w), bottom: Math.max(box.bottom, node.y + h) });
    }
    return [...loops.values()].map((box, index) => {
      const caption = I18n.t('flows_builder.loop_region_label', { id: loopName(box.id, index) });
      return { id: box.id, caption, x: box.x - LOOP_PAD, y: box.y - LOOP_HEAD, w: box.right - box.x + 2 * LOOP_PAD, h: box.bottom - box.y + LOOP_HEAD + 34, nameWidth: textWidth(caption, 12) + 34 };
    });
  }

  // Data objects, data stores and notes: drawn beside the steps, and the arrows go around them.
  _modelingItems() {
    if (this.mode !== 'bpmn') return [];
    const body = this._body();
    const shapes = new Map((body.diagram.modelingShapes || []).map((shape) => [shape.elementId, shape]));
    const { dataObjectReferences = [], dataStoreReferences = [], textAnnotations = [] } = body.modeling || {};
    return [...dataObjectReferences.map((item) => ['data', item]), ...dataStoreReferences.map((item) => ['store', item]),
      ...textAnnotations.map((item) => ['note', item])].flatMap(([kind, item]) => {
      const shape = shapes.get(item.id);
      if (!shape) return [];
      const { x, y, width: w, height } = drawnRect(shape, this.scale);
      const text = (kind === 'note' ? item.text : item.name) ?? item.id;
      // A small symbol has its name below, like an event; a wide one carries it.
      const outside = kind !== 'note' && w < 72;
      const lines = wrapText(text, outside ? 104 : Math.max(24, w - 16));
      return [{ id: item.id, kind, x, y, w, h: kind === 'note' ? Math.max(height, lines.length * 13 + 10) : height, text, lines, outside }];
    });
  }

  _modelingEdges() {
    const body = this._body();
    const { associations = [] } = body.modeling || {};
    const collaboration = this.processPath.length ? null : this.processModel.collaboration;
    const ends = new Map([...associations, ...(collaboration?.messageFlows || [])].map((item) => [item.id, item]));
    return [...(body.diagram.modelingEdges || []), ...(collaboration?.diagram.modelingEdges || [])]
      .map((edge) => ({ edge, item: ends.get(edge.elementId) }));
  }

  // An association keeps the way its author drew for as long as it still
  // touches both ends; after a move it is a straight line between them.
  _modelingRoute(edge, item, boxes) {
    const points = edge.waypoints.map((point) => [Math.round(point.x * this.scale), Math.round(point.y * this.scale)]);
    const a = boxes.get(item?.sourceRef);
    const z = boxes.get(item?.targetRef);
    const touches = (box, point) => !box || !point || boxesMeet({ x: point[0], y: point[1], w: 0, h: 0 }, box, 4);
    if (!a || !z || (touches(a, points[0]) && touches(z, points.at(-1)))) return { points, kept: true };
    const [ax, ay] = middle(a);
    const [zx, zy] = middle(z);
    const border = (box, x, y, tx, ty) => {
      const t = Math.min(tx === x ? Infinity : box.w / 2 / Math.abs(tx - x), ty === y ? Infinity : box.h / 2 / Math.abs(ty - y), 1);
      return [Math.round(x + (tx - x) * t), Math.round(y + (ty - y) * t)];
    };
    return { points: [border(a, ax, ay, zx, zy), border(z, zx, zy, ax, ay)], kept: false };
  }

  _modelingRoutes() {
    if (this.mode !== 'bpmn') return [];
    const boxes = new Map(this._layout.solid.map((box) => [box.id, box]));
    return this._modelingEdges().map(({ edge, item }) => ({ edge, ...this._modelingRoute(edge, item, boxes) }));
  }

  /** Works out where every arrow and caption goes. `moving` = the steps under the pointer: only their arrows are looked at again. */
  _arrange(moving = null) {
    const process = this.mode === 'bpmn';
    const items = this._modelingItems();
    const boxes = this.nodes.map((node) => {
      const host = this._host(node);
      return { id: node.id, ...this._box(node), ...(host ? { host: host.id } : {}), ...(process && isProcessCard(node.type) ? { slide: true } : {}) };
    });
    const solid = [...boxes, ...items.map(({ id, x, y, w, h }) => ({ id, x, y, w, h }))];
    const known = new Map(this.nodes.map((node) => [node.id, node]));
    const captions = new Map(this.edges.map((edge) => [edge.id, this.edgeCaption(edge)]));
    const short = (text) => ([...text].length > CONDITION_CHARS ? `${[...text].slice(0, CONDITION_CHARS - 1).join('')}…` : text);
    const drawn = this.edges.filter((edge) => known.has(edge.from_node) && known.has(edge.to_node));
    const edges = drawn.map((edge) => ({ id: edge.id, from: edge.from_node, to: edge.to_node, label: short(captions.get(edge.id)),
      ...this._edgePorts(edge, known.get(edge.from_node), known.get(edge.to_node)) }));
    const caps = [...this.nodes.map((node) => {
      const cap = stepCaption(node, this.templates.get(node.type));
      if (!process || !processBoundaryKind(node.type) || node.config.attachedToId) return cap;
      const extra = I18n.t('bpmn.boundary_not_attached');
      return { id: node.id, lines: [...(cap?.lines ?? []), extra], w: Math.max(cap?.w ?? 0, textWidth(extra)), h: (cap?.h ?? 0) + 13 };
    }).filter(Boolean),
    ...items.filter((item) => item.outside).map(({ id, lines }) => ({ id, lines, w: Math.max(...lines.map((line) => textWidth(line))), h: lines.length * 13 }))];
    const lanes = process ? laneRows(this._body(), this.scale) : [];
    const loops = process ? [] : this._loops();
    const marks = loops.map((loop) => ({ x: loop.x + 4, y: loop.y + 4, w: Math.min(loop.w - 8, loop.nameWidth), h: 24 }));
    const left = Math.min(...solid.map((box) => box.x));
    const top = Math.min(...solid.map((box) => box.y));
    const right = Math.max(...solid.map((box) => box.x + box.w));
    const bottom = Math.max(...solid.map((box) => box.y + box.h));
    const frame = lanes.length ? {
      x0: Math.min(left - GRID, Math.max(...lanes.map((lane) => lane.x + LANE_NAME)) + 4), y0: Math.min(top - GRID, lanes[0].y),
      x1: right + 60, y1: Math.max(bottom + GRID, ...lanes.map((lane) => lane.y + lane.height)) - 5,
    } : { x0: left - 60, y0: top - 60, x1: right + 60, y1: bottom + 60 };
    const lines = [...new Set(lanes.map((lane) => lane.y + lane.height))].sort((a, b) => a - b).slice(0, -1);

    // Finding the ways is the slow part; what is only read from the model is taken fresh every time.
    const signature = JSON.stringify([solid, edges, caps, marks, lines, frame]);
    if (moving || signature !== this._signature) {
      const keep = {};
      for (const edge of drawn) {
        const drawnByAuthor = this._storedRoute(edge);
        if (moving && !moving.has(edge.from_node) && !moving.has(edge.to_node) && this._layout.routes[edge.id]) keep[edge.id] = this._layout.routes[edge.id];
        else if (drawnByAuthor && routeIsClean(drawnByAuthor, solid, edge.from_node, edge.to_node)) keep[edge.id] = drawnByAuthor;
      }
      this._layout = { keep, ...(solid.length ? layoutDiagram({ boxes: solid, edges, caps, lines, marks, keep, quick: !!moving, ...frame }) : { routes: {}, caps: {}, labels: {} }) };
      this._signature = moving ? null : signature;
    }
    Object.assign(this._layout, { boxes, solid, items, lanes, loops, captions,
      labelText: new Map(edges.map((edge) => [edge.id, edge.label])), capLines: new Map(caps.map((cap) => [cap.id, cap.lines])),
      pools: process && !this.processPath.length ? poolRows(this.processModel.collaboration, this.scale) : [] });
  }

  /** The way the author of a stored process drew an arrow, while the steps it joins stand where they stood. */
  _storedRoute(edge) {
    if (!(edge.waypoints?.length >= 2)) return null;
    const from = this.node(edge.from_node);
    const to = this.node(edge.to_node);
    const now = [from?.x, from?.y, to?.x, to?.y];
    if (!edge.originalEndpoints?.every((value, index) => value === now[index])) return null;
    return edge.waypoints.map((point) => [Math.round(point.x * this.scale), Math.round(point.y * this.scale)]);
  }

  // -------------------------------------------------------------------------
  // Drawing
  // -------------------------------------------------------------------------
  render() {
    this._arrange();
    this._renderBack();
    this._renderNodes();
    this._renderEdges();
    this._applySelectionClasses();
    this._settleView();
    this._drawView();
    this.hintEl.hidden = this.nodes.length > 0;
    if (this.mode !== 'bpmn') this._awaitNames();
  }

  // A block that points at an agent, a flow or a model is told by its name, and names come from the server.
  _awaitNames() {
    const wanted = new Set(this.nodes.flatMap((node) => blockSources(node, this.templates.get(node.type))));
    for (const source of wanted) {
      if (this._awaited.has(source) || !referencePending(source)) continue;
      this._awaited.add(source);
      loadOptions(source).catch(() => {}).then(() => {
        this._awaited.delete(source);
        if (this.root.isConnected) this.refreshLines();
      });
    }
  }

  /** Writes the second line of every block anew; the elements stay, so a drag or a name being typed goes on. */
  refreshLines() {
    for (const [id, element] of this._elements) {
      const node = this.node(id);
      const line = element.querySelector(':scope > .fb-node-sub');
      if (this.mode === 'bpmn' || !node || !line) continue;
      const { text, about } = blockLine(node, this.templates.get(node.type), this.busConsumer);
      line.textContent = text;
      line.title = about;
    }
  }

  // While something is dragged the elements stay and only their places change:
  // a touch whose element is replaced loses the rest of its events.
  _redrawMoving(moving) {
    this._arrange(moving);
    this._renderBack();
    this._placeNodes();
    this._renderEdges();
    this._placePlus();
  }

  _renderBack() {
    const { lanes, pools, loops } = this._layout;
    const at = (box) => `left:${box.x}px;top:${box.y}px;width:${box.width ?? box.w}px;height:${box.height ?? box.h}px`;
    const canEdit = !this.readOnly;
    const name = (kind, id, text, height, extra) => `<span class="fb-lane-name" ${extra} ${kind === 'lane' && canEdit ? `role="button" tabindex="0" aria-haspopup="menu" data-lane-menu="${escapeAttr(id)}"` : ''} aria-label="${escapeAttr(I18n.t(kind === 'lane' ? 'bpmn.lane_named' : 'bpmn.pool_named', { name: text }))}"><span style="max-width:${height - 10}px">${escapeHtml(text)}</span></span>`;
    const poolStrip = (pool) => {
      const inner = lanes.filter((lane) => lane.x >= pool.x && lane.y >= pool.y - 1 && lane.y < pool.y + pool.height).map((lane) => lane.x);
      return inner.length ? Math.min(...inner) - pool.x : LANE_NAME;
    };
    const strips = Math.max(0, ...pools.map((pool) => (poolStrip(pool) >= 18 ? poolStrip(pool) : 0)));
    let leaf = 0;
    this.regionsLayer.innerHTML = [
      ...pools.map((pool) => {
        const strip = poolStrip(pool);
        const text = pool.participant.name ?? pool.participant.id;
        return `<div class="fb-pool" data-modeling-id="${escapeAttr(pool.participant.id)}" style="${at(pool)}">${strip >= 18
          ? name('pool', pool.participant.id, text, pool.height, `${pool.height < FLAT_POOL ? 'data-flat ' : ''}style="--fb-at:${pool.x}px;--fb-stack:0px;width:${strip}px"`)
          : `<span class="fb-pool-tab">${escapeHtml(text)}</span>`}</div>`;
      }),
      ...lanes.map((lane) => `<div class="fb-lane${lane.leaf && leaf++ % 2 ? ' is-even' : ''}" data-modeling-id="${escapeAttr(lane.lane.id)}" style="${at(lane)}">${name('lane', lane.lane.id, lane.lane.name ?? lane.lane.id, lane.height,
        `style="--fb-at:${lane.x}px;--fb-stack:${strips + lane.depth * LANE_NAME}px"`)}${canEdit && lane.leaf ? `<i class="fb-lane-size" data-lane-size="${escapeAttr(lane.lane.id)}"></i>` : ''}</div>`),
      ...loops.map((loop) => `<div class="fb-loop" data-region-id="${escapeAttr(loop.id)}" style="${at(loop)}"><span class="fb-loop-name" ${canEdit ? `role="button" tabindex="0" aria-haspopup="menu" data-loop-menu="${escapeAttr(loop.id)}"` : ''}>${icon('rotate')}${escapeHtml(loop.caption)}</span></div>`),
    ].join('');
  }

  _renderNodes() {
    const focused = this.nodesLayer.contains(document.activeElement) ? document.activeElement.dataset.nodeId : null;
    this._elements.clear();
    const items = this._layout.items ?? [];
    // A boundary event lies over the edge of its step, so it is drawn after it.
    const ordered = [...this.nodes].sort((a, b) => processBoundaryKind(a.type) - processBoundaryKind(b.type));
    this.nodesLayer.replaceChildren(...items.map((item) => this._buildItem(item)), ...ordered.map((node) => {
      const element = this._buildNode(node);
      this._elements.set(node.id, element);
      return element;
    }));
    this._placeNodes();
    this._applyRuntimeNodes();
    if (focused) this._elements.get(focused)?.focus({ preventScroll: true });
  }

  _buildItem({ id, kind, x, y, w, h, text, lines, outside }) {
    const element = document.createElement('div');
    element.className = `fb-item is-${kind}`;
    element.dataset.modelingId = id;
    element.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px`;
    element.title = text;
    element.innerHTML = outside
      ? `${icon(kind === 'store' ? 'database' : 'file')}<b class="fb-process-label">${lines.map(escapeHtml).join('<br>')}</b>`
      : `<span>${lines.map(escapeHtml).join('<br>')}</span>`;
    if (outside) this._placeCaption(element.querySelector('.fb-process-label'), { x, y }, this._layout.caps[id]);
    return element;
  }

  _buildNode(node) {
    const template = this.templates.get(node.type);
    const element = document.createElement('div');
    const title = getNodeDisplayTitle(node, template);
    const { w, h } = this._size(node);
    element.dataset.nodeId = node.id;
    element.tabIndex = 0;
    element.setAttribute('role', 'button');
    element.setAttribute('aria-label', title);
    if (this.mode !== 'bpmn') {
      element.className = `fb-node fb-block${missingSettings(node, template).length ? ' error' : ''}`;
      element.style.setProperty('--fb-tone', blockTone(node, template));
      element.innerHTML = blockHtml(node, template, { busConsumer: this.busConsumer });
    } else {
      const boundary = processBoundaryKind(node.type);
      const warnings = this._processWarnings(node);
      element.className = ['fb-node', 'fb-process-node', node.type,
        isProcessCard(node.type) ? 'is-card' : isGateway(node.type) ? 'is-gate' : 'is-event',
        boundary && (node.type === 'bpmn_boundary_error' || node.config.cancelActivity ? 'is-interrupting' : boundary && 'is-soft'),
        warnings.includes('boundary_unattached') && 'is-unattached',
        warnings.some((key) => ['unbound', 'import_attention', 'attention_inside'].includes(key)) && 'fb-needs-attention'].filter(Boolean).join(' ');
      if (element.classList.contains('fb-needs-attention')) {
        element.dataset.attention = warnings.includes('unbound') ? 'unbound' : warnings.includes('import_attention') ? 'import' : 'inside';
      }
      element.style.setProperty('--fb-tone', processTone(node.type));
      const lines = this._layout.capLines.get(node.id);
      element.innerHTML = stepHtml(node, template, { warnings: warnings.map((key) => [key, this._processWarningText(node, key)]),
        options: { ...this.opts.processOptions, messages: this.processModel.messages, fields: this.processModel.fields }, caption: lines ? { lines } : null });
      if (isProcessCard(node.type)) this._clearOfEvents(node, element);
    }
    element.style.width = `${w}px`;
    element.style.height = `${h}px`;
    return element;
  }

  // The text of a step keeps clear of the events that sit on its edges.
  _clearOfEvents(node, element) {
    const inside = { t: 0, b: 0 };
    for (const event of this.nodes) {
      if (event.config?.attachedToId !== node.id || !processBoundaryKind(event.type)) continue;
      const side = this._boundarySide(event, node);
      if (side === 't') inside.t = Math.max(inside.t, event.y + event.height - node.y);
      if (side === 'b') inside.b = Math.max(inside.b, node.y + node.height - event.y);
    }
    if (!inside.t && !inside.b) return;
    element.classList.add('has-events');
    element.classList.toggle('has-top-event', inside.t > 0);
    element.classList.toggle('is-tight', node.height - inside.t - inside.b < 33);
    if (inside.t) element.style.paddingTop = `${inside.t + 1}px`;
    if (inside.b) element.style.paddingBottom = `${inside.b + 1}px`;
  }

  _placeCaption(label, box, cap) {
    if (!label || !cap) return;
    label.dataset.align = cap.al;
    label.style.left = `${cap.x - box.x}px`;
    label.style.top = `${cap.y - box.y}px`;
    label.style.width = `${cap.w}px`;
  }

  _placeNodes() {
    for (const node of this.nodes) {
      const element = this._elements.get(node.id);
      if (!element) continue;
      element.style.left = `${node.x}px`;
      element.style.top = `${node.y}px`;
      this._placeCaption(element.querySelector(':scope > .fb-process-label'), node, this._layout.caps[node.id]);
    }
  }

  _renderEdges() {
    const { routes, labels, labelText, captions } = this._layout;
    const title = (id) => { const node = this.node(id); return getNodeDisplayTitle(node, this.templates.get(node.type)); };
    this.svg.innerHTML = this.edges.filter((edge) => routes[edge.id]).map((edge) => {
      const id = escapeAttr(edge.id);
      const loop = edge.kind === 'loop_back';
      // The arrowhead of a flow stops before the ring of the port.
      const d = routePath(this.mode === 'bpmn' || loop ? routes[edge.id] : shortenRoute(routes[edge.id], 8));
      const label = labels[edge.id];
      const caption = captions.get(edge.id);
      return `<g class="fb-edge" data-type="${this.mode === 'bpmn' ? 'process' : escapeAttr(this._edgeType(edge))}">
        <path class="fb-edge-hit" d="${d}" data-edge-id="${id}" tabindex="0" role="button" aria-label="${escapeAttr(`${title(edge.from_node)} → ${title(edge.to_node)}`)}">${caption ? `<title>${escapeHtml(caption)}</title>` : ''}</path>
        <path class="fb-edge-path${loop ? ' loop-back' : ''}" d="${d}" data-edge-id="${id}" marker-end="url(#${this._marker})"></path>
        <path class="fb-edge-flow" d="${d}"></path>${label ? `<text class="fb-process-edge-label" x="${label.x}" y="${label.y + 10.5}">${escapeHtml(labelText.get(edge.id))}</text>` : ''}</g>`;
    }).join('');
    this.modelingSvg.innerHTML = this._modelingRoutes().map(({ edge, points }) => `<path class="fb-modeling-edge" data-modeling-id="${escapeAttr(edge.elementId)}" d="${routePath(points)}"></path>`).join('');
    this._applyRuntimeEdges();
    this._applySelectedEdge();
  }

  _applySelectedEdge() {
    for (const path of this.svg.querySelectorAll('.fb-edge-path')) path.classList.toggle('selected', path.dataset.edgeId === this.selectedEdgeId);
  }

  _applySelectionClasses() {
    for (const [id, element] of this._elements) element.classList.toggle('selected', this.selectedIds.has(id));
    this._applySelectedEdge();
    this._placePlus();
  }

  // The plus stands outside the selected step, at the corner where it covers
  // least. Its size on the screen does not depend on the zoom.
  _placePlus() {
    const node = this.selectedIds.size === 1 ? this.node([...this.selectedIds][0]) : null;
    const shown = node && !this.readOnly && !this.runtimeOverlay && (this.mode === 'bpmn' ? acceptsOutgoing(node.type) : this._ports(node, 'out').length > 0);
    this.plusEl.hidden = !shown;
    if (!shown) return;
    const { zoom } = this.view;
    const { w, h } = this._size(node);
    const s = PLUS_SIZE * (isPhone() ? 1.5 / zoom : Math.min(3.2, Math.max(1, 0.8 / zoom)));
    const { boxes, caps, labels, routes, lanes } = this._layout;
    const solid = [...boxes.filter((box) => box.id !== node.id), ...Object.values(caps), ...Object.values(labels)];
    const lines = Object.values(routes).flatMap((points) => routePieces(points, '').map(pieceBox));
    let best = null;
    for (const [index, [x, y]] of [[w + 3, h + 3], [w + 3, -s - 3], [-s - 3, h + 3], [-s - 3, -s - 3], [w + 5, h / 2 - s / 2], [w / 2 - s / 2, h + 5], [w / 2 - s / 2, -s - 5]].entries()) {
      const box = { x: node.x + x, y: node.y + y, w: s, h: s };
      const cost = index + solid.reduce((sum, other) => sum + (boxesMeet(box, other, 1) ? 100 : 0), 0)
        + lines.reduce((sum, line) => sum + (boxesMeet(box, line, 1) ? 40 : 0), 0) + (lanes?.length && box.y < lanes[0].y ? 60 : 0);
      if (!best || cost < best.cost) best = { cost, box };
    }
    Object.assign(this.plusEl.style, { left: `${best.box.x}px`, top: `${best.box.y}px`, width: `${s}px`, height: `${s}px` });
  }

  // -------------------------------------------------------------------------
  // A run drawn over the diagram
  // -------------------------------------------------------------------------
  /**
   * Draws the tokens of a run over the diagram: `nodes` maps an element id to
   * { count, tone, icon, label }, `takenEdgeIds` and `visitedNodeIds` mark the
   * path. Only classes and a badge are touched, never the element itself, so a
   * focused element keeps its focus across a refresh. `null` clears it.
   */
  setRuntimeOverlay(overlay) {
    this.runtimeOverlay = overlay;
    this.root.classList.toggle('fb-runtime', !!overlay);
    this._applyRuntimeNodes();
    this._applyRuntimeEdges();
    this._placePlus();
  }

  _applyRuntimeNodes() {
    const overlay = this.runtimeOverlay;
    for (const [id, element] of this._elements) {
      const entry = overlay?.nodes.get(id);
      element.classList.toggle('fb-node--visited', !!overlay?.visitedNodeIds.has(id) && !entry);
      for (const tone of ['active', 'waiting', 'incident']) element.classList.toggle(`fb-node--token-${tone}`, entry?.tone === tone);
      const badge = element.querySelector(':scope > .fb-runtime-badge');
      if (!entry) {
        badge?.remove();
        if ('baseLabel' in element.dataset) { element.setAttribute('aria-label', element.dataset.baseLabel); delete element.dataset.baseLabel; }
        continue;
      }
      if (!('baseLabel' in element.dataset)) element.dataset.baseLabel = element.getAttribute('aria-label') || '';
      element.setAttribute('aria-label', `${element.dataset.baseLabel.replace(/[.\s]+$/u, '')}. ${entry.label}`);
      const signature = `${entry.tone}|${entry.count}|${entry.icon}|${entry.label}`;
      if (badge?.dataset.signature === signature) continue;
      badge?.remove();
      const fresh = document.createElement('span');
      fresh.className = 'fb-runtime-badge';
      fresh.dataset.tone = entry.tone;
      fresh.dataset.signature = signature;
      fresh.setAttribute('role', 'img');
      fresh.setAttribute('aria-label', entry.label);
      fresh.title = entry.label;
      fresh.innerHTML = `${icon(escapeAttr(entry.icon))}${entry.count > 0 ? `<b>${entry.count}</b>` : ''}`;
      element.append(fresh);
    }
  }

  _applyRuntimeEdges() {
    const overlay = this.runtimeOverlay;
    const taken = overlay?.takenEdgeIds;
    for (const path of this.svg.querySelectorAll('.fb-edge-path')) {
      const went = path.classList.toggle('fb-edge--taken', !!taken?.has(path.dataset.edgeId));
      path.setAttribute('marker-end', `url(#${this._marker}${went ? '-taken' : ''})`);
    }
    // The stroke alone says nothing to a screen reader: the tab stop names the state.
    for (const hit of this.svg.querySelectorAll('.fb-edge-hit')) {
      if (!('baseLabel' in hit.dataset)) hit.dataset.baseLabel = hit.getAttribute('aria-label') || '';
      const state = overlay?.edgeTakenLabel ? (taken.has(hit.dataset.edgeId) ? overlay.edgeTakenLabel : overlay.edgeNotTakenLabel) : '';
      hit.setAttribute('aria-label', state ? `${hit.dataset.baseLabel.replace(/[.\s]+$/u, '')}. ${state}` : hit.dataset.baseLabel);
    }
  }

  // -------------------------------------------------------------------------
  // View
  // -------------------------------------------------------------------------
  stepBoxes() { return this._layout.boxes; }

  /** The rectangle around everything drawn, or null for an empty diagram. */
  bounds() {
    const { boxes, items = [], caps, labels, lanes = [], pools = [], loops = [], routes } = this._layout;
    const all = [...boxes, ...items, ...Object.values(caps), ...Object.values(labels), ...loops,
      ...[...lanes, ...pools].map((row) => ({ x: row.x, y: row.y, w: row.width, h: row.height })),
      ...Object.values(routes).flatMap((points) => points.map(([x, y]) => ({ x, y, w: 0, h: 0 })))];
    if (!all.length) return null;
    const x = Math.min(...all.map((box) => box.x));
    const y = Math.min(...all.map((box) => box.y));
    return { x, y, w: Math.max(...all.map((box) => box.x + box.w)) - x, h: Math.max(...all.map((box) => box.y + box.h)) - y };
  }

  /** The room the drawing has. By the layout: while somebody signs in, the whole program is drawn smaller for a moment. */
  _frame() {
    const { clientWidth: width, clientHeight: height } = this.root;
    return width > 0 && height > 0 ? { width, height } : null;
  }

  // What floats over the canvas (the zoom bar, the map), in its own coordinates.
  _overlays() {
    const base = this.root.getBoundingClientRect();
    return [...this.root.querySelectorAll('[data-overlay]')].filter((element) => !element.hidden).map((element) => {
      const rect = element.getBoundingClientRect();
      return { x: rect.left - base.left, y: rect.top - base.top, w: rect.width, h: rect.height };
    }).filter((box) => box.w > 0);
  }

  /** Draws the view and keeps it as the author's own: what every later size of the canvas starts from. */
  _applyView() {
    this._settleView();
    const { clientWidth: width, clientHeight: height } = this.root;
    this._own = { ...this.view, width, height };
    this._drawView();
  }

  // A new size moves the drawing only as far as it has to, counted each time from the view the author left: a
  // window made small and large again, or a panel opened and closed, gives that view back. A smaller canvas keeps
  // in sight the selected step that was in sight before. Under a press the drawing stays put: the click that ends
  // it is looked up by position.
  _followSize() {
    const frame = this._frame();
    if (!frame) return;
    this._followLater = this._pointers.size > 0;
    if (this._followLater) return;
    const own = this._own;
    Object.assign(this.view, { x: own.x, y: own.y });
    this._settleView();
    const node = frame.width < own.width || frame.height < own.height ? this.selectedIds.size === 1 && this.node([...this.selectedIds][0]) : null;
    if (node) {
      const { zoom } = this.view;
      const { w, h } = this._size(node);
      const seen = (at, length, extent) => at < extent && at + length * zoom > 0;
      if (seen(own.x + node.x * zoom, w, own.width) && seen(own.y + node.y * zoom, h, own.height)) {
        const [dx, dy] = this._wayToShow(node, frame);
        this.view.x += dx;
        this.view.y += dy;
      }
    }
    this._drawView();
  }

  // Keeps the view a finite number and a part of the drawing in sight.
  _settleView() {
    const { view } = this;
    for (const key of ['x', 'y']) if (!Number.isFinite(view[key])) view[key] = 0;
    if (!(Number.isFinite(view.zoom) && view.zoom > 0)) view.zoom = 1;
    const frame = this._frame();
    const bounds = frame && this.bounds();
    if (bounds) {
      const within = (value, extent, from, length) => {
        const stay = Math.min(KEEP_IN_SIGHT, length * view.zoom);
        return Math.min(Math.max(value, stay - (from + length) * view.zoom), extent - stay - from * view.zoom);
      };
      view.x = within(view.x, frame.width, bounds.x, bounds.w);
      view.y = within(view.y, frame.height, bounds.y, bounds.h);
    }
  }

  _drawView() {
    const { view } = this;
    this.world.style.transform = `translate(${view.x}px,${view.y}px) scale(${view.zoom})`;
    // The names of lanes stay at the edge of the canvas while the drawing moves under them.
    this.world.style.setProperty('--fb-left', `${-view.x / view.zoom - 1.5}px`);
    this.root.style.backgroundSize = `${20 * view.zoom}px ${20 * view.zoom}px`;
    this.root.style.backgroundPosition = `${view.x}px ${view.y}px`;
    this._placePlus();
    this._controls?.draw();
    this.onViewChange(view);
  }

  _smooth() {
    this.world.classList.add('is-gliding');
    clearTimeout(this._glideTimer);
    this._glideTimer = setTimeout(() => this.world.classList.remove('is-gliding'), 320);
  }

  _reserve() { return this._overlays().some((box) => box.w < 260) ? 48 : 0; }

  /** Shows the whole drawing. */
  fitToContent({ smooth = false } = {}) {
    const bounds = this.bounds();
    const frame = this._frame();
    if (!bounds) { this.view = { x: FRAME, y: FRAME, zoom: 1 }; this._applyView(); return; }
    if (!frame) { this._pendingFit = 'fitToContent'; return; }
    this._pendingFit = null;
    const reserve = this._reserve();
    const zoom = Math.max(MIN_ZOOM, Math.min(MAX_FIT, (frame.width - 2 * FRAME) / bounds.w, (frame.height - reserve - 2 * FRAME) / bounds.h));
    this.view = { zoom, x: Math.max(FRAME, (frame.width - bounds.w * zoom) / 2) - bounds.x * zoom, y: Math.max(FRAME, (frame.height - reserve - bounds.h * zoom) / 2) - bounds.y * zoom };
    if (smooth) this._smooth();
    this._applyView();
  }

  _viewKey({ x, y, zoom } = this.view) { return `${x} ${y} ${zoom}`; }

  /** Where a drawing opens: whole when it can still be read, otherwise from its beginning. */
  openView() {
    this.fitToContent();
    if (this._pendingFit) { this._pendingFit = 'openView'; return; }
    this._openReadable();
    this._opened = this._viewKey();
  }

  _openReadable() {
    const readable = isPhone() ? READABLE.phone : READABLE.desk;
    if (this.view.zoom >= readable.min || !this.nodes.length) return;
    const frame = this._frame();
    const bounds = this.bounds();
    const height = frame.height - this._reserve();
    const zoom = Math.max(readable.min, Math.min(readable.open, (height - 2 * FRAME) / bounds.h));
    const start = [...this.nodes].sort((a, b) => acceptsIncoming(a.type) - acceptsIncoming(b.type) || a.x - b.x)[0];
    const y = bounds.h * zoom <= height - 2 * FRAME ? (height - bounds.h * zoom) / 2 - bounds.y * zoom
      : Math.min(FRAME - bounds.y * zoom, Math.max(height - FRAME - (bounds.y + bounds.h) * zoom, height / 2 - (start.y + this._size(start).h / 2) * zoom));
    this.view = { zoom, x: FRAME - bounds.x * zoom, y };
    this._applyView();
  }

  /**
   * Frames a running diagram: the whole of it when it stays legible, else
   * centred on the elements holding tokens, so a long process opens where the
   * work is.
   */
  fitRuntime(focusIds) {
    this.fitToContent();
    const frame = this._frame();
    const focus = this.nodes.filter((node) => focusIds.has(node.id)).map((node) => this._box(node));
    if (!frame || this.view.zoom >= 0.45 || !focus.length) return;
    const x = Math.min(...focus.map((box) => box.x));
    const y = Math.min(...focus.map((box) => box.y));
    const w = Math.max(...focus.map((box) => box.x + box.w)) - x;
    const h = Math.max(...focus.map((box) => box.y + box.h)) - y;
    const zoom = Math.min(1, Math.max(READABLE.desk.min, Math.min(frame.width / (w + 80), frame.height / (h + 80))));
    this.view = { zoom, x: frame.width / 2 - (x + w / 2) * zoom, y: frame.height / 2 - (y + h / 2) * zoom };
    this._applyView();
  }

  setZoom(zoom, cx, cy) {
    if (!Number.isFinite(zoom)) return;
    const x = Number.isFinite(cx) ? cx : this.root.clientWidth / 2;
    const y = Number.isFinite(cy) ? cy : this.root.clientHeight / 2;
    const next = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, zoom));
    const { view } = this;
    this.view = { zoom: next, x: x - (x - view.x) * next / view.zoom, y: y - (y - view.y) * next / view.zoom };
    this._pendingFit = null;
    this._applyView();
  }

  zoomBy(factor) { this.setZoom(this.view.zoom * factor); }

  /** Puts a point of the drawing at the middle of the canvas. */
  centerOn(x, y) {
    if (!Number.isFinite(x) || !Number.isFinite(y)) return;
    this.view.x = this.root.clientWidth / 2 - x * this.view.zoom;
    this.view.y = this.root.clientHeight / 2 - y * this.view.zoom;
    this._applyView();
  }

  /** The shortest move that shows a step, clear of what floats over the canvas. */
  revealNode(id) {
    const node = this.node(id);
    const frame = this._frame();
    if (!node || !frame) return;
    const [dx, dy] = this._wayToShow(node, frame);
    if (!dx && !dy) return;
    this.view.x += dx;
    this.view.y += dy;
    this._smooth();
    this._applyView();
  }

  _wayToShow(node, frame) {
    const { view } = this;
    const { w, h } = this._size(node);
    const [width, height] = [w * view.zoom, h * view.zoom];
    const x = view.x + node.x * view.zoom;
    const y = view.y + node.y * view.zoom;
    const shortest = (at, length, extent) => (at < REVEAL_MARGIN ? REVEAL_MARGIN - at : at + length > extent - REVEAL_MARGIN ? extent - REVEAL_MARGIN - at - length : 0);
    const dx = shortest(x, width, frame.width);
    let dy = shortest(y, height, frame.height);
    const covered = this._overlays().filter((box) => x + dx < box.x + box.w + 12 && x + dx + width > box.x - 12).map((box) => y + dy + height - (box.y - 40));
    dy -= Math.max(0, ...covered);
    return [dx, dy];
  }

  _clientToWorld(clientX, clientY) {
    const rect = this.root.getBoundingClientRect();
    return { x: (clientX - rect.left - this.view.x) / this.view.zoom, y: (clientY - rect.top - this.view.y) / this.view.zoom };
  }

  // -------------------------------------------------------------------------
  // Pointer
  // -------------------------------------------------------------------------
  // The canvas cancels the default of a press, which is also what would move
  // focus: a name edited just before would keep it, and Delete would be taken
  // for typing.
  _takeFocusFromOutside() {
    let active = document.activeElement;
    while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
    if (!active || active === document.body || this.root.contains(active)) return;
    active.blur?.();
    if (!this.root.hasAttribute('tabindex')) this.root.tabIndex = -1;
    this.root.focus({ preventScroll: true });
  }

  _onPointerDown(event) {
    this._touch = event.pointerType === 'touch';
    if (event.button || event.target.closest('[data-overlay], tf-input')) return;
    // First the press, then the focus: leaving a field commits its text, and that must know a press is under way.
    this._pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    this._takeFocusFromOutside();
    if (this._pointers.size === 2) {
      this._cancelGesture();
      const [a, b] = [...this._pointers.values()];
      this._pinch = { distance: Math.hypot(a.x - b.x, a.y - b.y), x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
      return;
    }
    if (this._pointers.size > 2) return;
    const hit = (selector) => event.target.closest(selector);
    const nodeId = hit('.fb-node')?.dataset.nodeId;
    const lane = hit('[data-lane-size]')?.dataset.laneSize;
    const plus = hit('.fb-plus');
    const port = hit('.fb-port-out');
    const gesture = { pointerId: event.pointerId, x: event.clientX, y: event.clientY, view: { ...this.view }, moved: false, target: event.target, nodeId, plus: !!plus, act: null };
    if (!this.readOnly && !this.runtimeOverlay) {
      if (plus) gesture.act = this._connectGesture([...this.selectedIds][0]);
      else if (port) gesture.act = this._connectGesture(nodeId, port.dataset.port);
      else if (lane) gesture.act = this._laneGesture(lane);
      // With a finger, one that is not selected yet stays put and the canvas moves.
      else if (nodeId && (!this._touch || this.selectedIds.has(nodeId))) gesture.act = this._dragGesture(nodeId);
    }
    if (!nodeId && !plus && !lane && !hit('.fb-edge-hit, .fb-lane-name, .fb-loop-name')) gesture.empty = true;
    this._gesture = gesture;
    if (this._touch && nodeId && !port) {
      this._holdTimer = setTimeout(() => {
        if (this._gesture !== gesture || gesture.moved) return;
        gesture.held = true;
        if (!this.readOnly && !this.runtimeOverlay) gesture.act = this._dragGesture(nodeId);
        this._elements.get(nodeId)?.classList.add('is-held');
      }, HOLD_MS);
    }
    event.preventDefault();
  }

  _onPointerMove(event) {
    if (!this._pointers.has(event.pointerId)) return;
    this._pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (this._pinch && this._pointers.size === 2) {
      const [a, b] = [...this._pointers.values()];
      const now = { distance: Math.hypot(a.x - b.x, a.y - b.y), x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
      const rect = this.root.getBoundingClientRect();
      this.view.x += now.x - this._pinch.x;
      this.view.y += now.y - this._pinch.y;
      this.setZoom(this.view.zoom * now.distance / this._pinch.distance, now.x - rect.left, now.y - rect.top);
      this._pinch = now;
      return;
    }
    if (this._gesture?.pointerId !== event.pointerId) return;
    this._lastMove = event;
    if (this._frameAsked) return;
    this._frameAsked = true;
    requestAnimationFrame(() => {
      this._frameAsked = false;
      this._moveGesture();
    });
  }

  _moveGesture() {
    const event = this._lastMove;
    const gesture = this._gesture;
    this._lastMove = null;
    if (!event || !gesture) return;
    const dx = event.clientX - gesture.x;
    const dy = event.clientY - gesture.y;
    if (!gesture.moved) {
      if (Math.hypot(dx, dy) < DRAG_THRESHOLD) return;
      gesture.moved = true;
      this.root.classList.add(gesture.act ? 'is-acting' : 'is-panning');
    }
    if (gesture.act) gesture.act.move(event, dx / this.view.zoom, dy / this.view.zoom);
    else {
      this.view.x = gesture.view.x + dx;
      this.view.y = gesture.view.y + dy;
      this._pendingFit = null;
      this._applyView();
    }
  }

  _endGesture() {
    const gesture = this._gesture;
    clearTimeout(this._holdTimer);
    this._gesture = null;
    this.root.classList.remove('is-acting', 'is-panning');
    if (gesture?.nodeId) this._elements.get(gesture.nodeId)?.classList.remove('is-held');
    return gesture;
  }

  _cancelGesture() {
    const gesture = this._endGesture();
    if (gesture?.moved && gesture.act) gesture.act.cancel();
  }

  // What the screen says about a change (a notice that goes away, a status in other words) can move the canvas.
  // A text committed by the very press that starts an arrow must not do so under the pointer: the arrow is
  // dropped by position.
  _announce() {
    this._tellLater = this._pointers.size > 0;
    if (!this._tellLater) this.onChange();
  }

  // What had to wait for the end of the press.
  _afterPress() {
    if (this._pointers.size) return;
    if (this._tellLater) this._announce();
    if (this._followLater) setTimeout(() => this._followSize());
  }

  _onPointerCancel(event) {
    this._pointers.delete(event.pointerId);
    this._pinch = null;
    if (this._gesture?.pointerId === event.pointerId) this._cancelGesture();
    this._afterPress();
  }

  _onPointerUp(event) {
    if (!this._pointers.delete(event.pointerId)) return;
    this._endPress(event);
    this._afterPress();
  }

  _endPress(event) {
    if (this._pinch) {
      if (this._pointers.size === 0) { this._pinch = null; this._ignoreClick(); }
      return;
    }
    if (this._gesture?.pointerId !== event.pointerId) return;
    if (this._lastMove) this._moveGesture();
    const gesture = this._endGesture();
    if (gesture.moved) {
      this._ignoreClick();
      gesture.act?.end(event);
    } else if (gesture.held) {
      this._ignoreClick();
      this.selectNode(gesture.nodeId, { quiet: true });
      this._nodeMenu(gesture.nodeId);
    } else if (!gesture.target.isConnected) {
      // The text this very press committed drew the canvas anew, and the browser gives no click for an element that is
      // gone. It belongs to what stands there now.
      const target = document.elementFromPoint(event.clientX, event.clientY);
      if (target && this.root.contains(target)) this._clickOn(target, event);
      this._ignoreClick();
    }
  }

  // The click the browser sends after a drag is not a click on anything.
  _ignoreClick() {
    this._clickIgnored = true;
    setTimeout(() => { this._clickIgnored = false; }, 0);
  }

  _onClick(event) {
    if (this._clickIgnored) { this._clickIgnored = false; return; }
    this._clickOn(event.target, event);
  }

  _clickOn(target, event) {
    if (target.closest('[data-overlay], tf-input')) return;
    const hit = (selector) => target.closest(selector);
    if (hit('.fb-plus')) { this._addMenu(); return; }
    const lane = hit('[data-lane-menu]');
    if (lane) { this.onMenu({ kind: 'lane', id: lane.dataset.laneMenu, anchor: lane }); return; }
    const loop = hit('[data-loop-menu]');
    if (loop) { this.onMenu({ kind: 'loop', id: loop.dataset.loopMenu, anchor: loop }); return; }
    const nodeId = hit('.fb-node')?.dataset.nodeId;
    if (nodeId) { this._tapNode(nodeId, event); return; }
    const edgeId = hit('.fb-edge-hit')?.dataset.edgeId;
    if (edgeId) { this.selectEdge(edgeId); return; }
    if (hit('.fb-lane-size')) return;
    this.clearSelection();
  }

  // On a phone the settings wait for a second tap, because they would move the
  // step from under the finger.
  _tapNode(id, event) {
    if (!this._touch) { this.selectNode(id, { additive: event.shiftKey }); return; }
    const twice = this._tap?.id === id && event.timeStamp - this._tap.at < DOUBLE_TAP_MS;
    clearTimeout(this._tapTimer);
    this._tap = twice ? null : { id, at: event.timeStamp };
    this.selectNode(id, { quiet: true });
    if (twice) { this._openStep(id); return; }
    this._tapTimer = setTimeout(() => { if (this.selectedIds.has(id) && !this.root.querySelector('.fb-rename')) this.selectNode(id); }, DOUBLE_TAP_MS);
  }

  _openStep(id) {
    const node = this.node(id);
    if (node?.type === 'bpmn_sub_process' && this.opts.onOpenBody) this.opts.onOpenBody(id);
    else if (node && !this.readOnly && !this.runtimeOverlay) this.renameNode(id);
  }

  _onContextMenu(event) {
    const nodeId = event.target.closest('.fb-node')?.dataset.nodeId;
    const edgeId = event.target.closest('.fb-edge-hit')?.dataset.edgeId;
    if (!nodeId && !edgeId) return;
    event.preventDefault();
    // A finger held on a step opens the menu when it is lifted.
    if (this._touch) return;
    if (edgeId) { this.selectEdge(edgeId); return; }
    if (!this.selectedIds.has(nodeId)) this.selectNode(nodeId);
    this._nodeMenu(nodeId);
  }

  _onKeyDown(event) {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    const target = event.target.closest('.fb-node, .fb-edge-hit, .fb-plus, [data-lane-menu], [data-loop-menu]');
    if (!target || event.target !== target) return;
    event.preventDefault();
    if (target.matches('.fb-node')) this.selectNode(target.dataset.nodeId);
    else if (target.matches('.fb-edge-hit')) this.selectEdge(target.dataset.edgeId);
    else if (target.matches('.fb-plus')) this._addMenu();
    else target.click();
  }

  // The frame only clips, yet the browser scrolls it to show a step that takes the focus. Places are counted from
  // an unscrolled frame, so such a scroll becomes a move of the view.
  _onScroll() {
    const { scrollLeft, scrollTop } = this.root;
    if (!scrollLeft && !scrollTop) return;
    this.root.scrollLeft = 0;
    this.root.scrollTop = 0;
    this.view.x -= scrollLeft;
    this.view.y -= scrollTop;
    this._applyView();
  }

  _onWheel(event) {
    event.preventDefault();
    if (event.ctrlKey || event.metaKey) {
      const rect = this.root.getBoundingClientRect();
      this.setZoom(this.view.zoom * Math.exp(-event.deltaY * 0.01), event.clientX - rect.left, event.clientY - rect.top);
      return;
    }
    const unit = event.deltaMode === 1 ? 16 : 1;
    this.view.x -= (event.shiftKey ? event.deltaY : event.deltaX) * unit;
    this.view.y -= event.shiftKey ? 0 : event.deltaY * unit;
    this._pendingFit = null;
    this._applyView();
  }

  _nodeMenu(id) { this.onMenu({ kind: 'node', id, anchor: this._elements.get(id) }); }

  _addMenu() { this.onMenu({ kind: 'add', from: [...this.selectedIds][0], anchor: this.plusEl }); }

  // ----- What a drag does: { move(event, dx, dy), end(event), cancel() } -----

  _connectGesture(id, port = null) {
    const node = this.node(id);
    if (!node) return null;
    const from = port ?? this._ports(node, 'out')[0]?.name;
    const start = this._portPoint(node, from, 'out');
    let over = null;
    const targetAt = (event) => {
      const element = document.elementFromPoint(event.clientX, event.clientY);
      const found = this.root.contains(element) ? element.closest('.fb-node') : null;
      const target = found && this.node(found.dataset.nodeId);
      if (!target || target.id === id || !this._ports(target, 'in').length) return null;
      return { element: found, id: target.id, port: element.closest('.fb-port-in')?.dataset.port ?? null };
    };
    const clear = () => { over?.classList.remove('is-over', 'is-refused'); over = null; this.newEdgeEl.setAttribute('hidden', ''); };
    return {
      move: (event) => {
        const point = this._clientToWorld(event.clientX, event.clientY);
        this.newEdgeEl.removeAttribute('hidden');
        this.newEdgeEl.setAttribute('d', `M${start.x} ${start.y}L${point.x} ${point.y}`);
        const target = targetAt(event);
        over?.classList.remove('is-over', 'is-refused');
        over = target?.element ?? null;
        over?.classList.add(this.connectionRefusal(id, target.id, from, target.port) ? 'is-refused' : 'is-over');
      },
      cancel: clear,
      end: (event) => {
        const target = targetAt(event);
        clear();
        if (target) { this.tryConnect(id, target.id, from, target.port); return; }
        const rect = this.root.getBoundingClientRect();
        if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) return;
        this.onMenu({ kind: 'add', from: id, port: from, at: this._clientToWorld(event.clientX, event.clientY), point: { x: event.clientX, y: event.clientY } });
      },
    };
  }

  // Steps are lined up by their centres in a process and by their top left
  // corners in a flow, first with each other and only then with the grid.
  _dragGesture(id) {
    const ids = this.selectedIds.has(id) ? [...this.selectedIds] : [id];
    const process = this.mode === 'bpmn';
    if (process && ids.length === 1 && this._host(this.node(id))) return this._boundaryGesture(this.node(id));
    const moving = new Set(ids);
    if (process) for (const node of this.nodes) if (moving.has(node.config.attachedToId)) moving.add(node.id);
    const starts = this.nodes.filter((node) => moving.has(node.id)).map((node) => [node, node.x, node.y]);
    const lead = starts.find(([node]) => node.id === id);
    const { w, h } = this._size(lead[0]);
    const [ax, ay] = process ? [w / 2, h / 2] : [0, 0];
    const others = this.nodes.filter((node) => !moving.has(node.id) && !processBoundaryKind(node.type)).map((node) => {
      const size = this._size(node);
      return process ? [node.x + size.w / 2, node.y + size.h / 2] : [node.x, node.y];
    });
    const line = (value, axis) => {
      const near = others.map((point) => point[axis]).filter((at) => Math.abs(at - value) <= GRID / 2).sort((a, b) => Math.abs(a - value) - Math.abs(b - value))[0];
      return near ?? snap(value);
    };
    const limits = this._dragLimits(starts);
    let last = '';
    const put = (dx, dy) => { for (const [node, x, y] of starts) { node.x = x + dx; node.y = y + dy; } };
    for (const nodeId of moving) this._elements.get(nodeId)?.classList.add('dragging');
    const finish = () => { for (const nodeId of moving) this._elements.get(nodeId)?.classList.remove('dragging'); };
    return {
      move: (event, dx, dy) => {
        const sx = Math.min(Math.max(line(lead[1] + ax + dx, 0) - ax - lead[1], limits.left), limits.right);
        const sy = Math.min(Math.max(line(lead[2] + ay + dy, 1) - ay - lead[2], limits.up), limits.down);
        if (`${sx} ${sy}` === last) return;
        last = `${sx} ${sy}`;
        put(sx, sy);
        this._redrawMoving(moving);
      },
      cancel: () => { finish(); put(0, 0); this.render(); },
      end: () => {
        finish();
        if (!this.selectedIds.has(id)) this.selectNode(id, { quiet: true });
        this._keepApart(moving);
        this._geometryChanged();
      },
    };
  }

  // With lanes a step stays in them, right of their names.
  _dragLimits(starts) {
    const { lanes } = this._layout;
    if (!lanes?.length) return { left: -Infinity, right: Infinity, up: -Infinity, down: Infinity };
    const top = Math.min(...lanes.map((lane) => lane.y)) + 6;
    const bottom = Math.max(...lanes.map((lane) => lane.y + lane.height)) - 6;
    const left = Math.max(...lanes.map((lane) => lane.x)) + LANE_NAME + GRID;
    return {
      left: Math.min(0, left - Math.min(...starts.map(([, x]) => x))), right: Infinity,
      up: Math.min(0, top - Math.min(...starts.map(([, , y]) => y))),
      down: Math.max(0, bottom - Math.max(...starts.map(([node, , y]) => y + node.height))),
    };
  }

  // An event on the edge of a step, dragged by itself, changes sides or goes to another step.
  _boundaryGesture(node) {
    const start = { x: node.x, y: node.y };
    const moving = new Set([node.id]);
    return {
      move: (event, dx, dy) => {
        node.x = Math.round(start.x + dx);
        node.y = Math.round(start.y + dy);
        this._redrawMoving(moving);
      },
      cancel: () => { Object.assign(node, start); this.render(); },
      end: () => {
        this.selectNode(node.id, { quiet: true });
        if (this._attachBoundary(node)) this._geometryChanged();
        else { Object.assign(node, start); this.render(); }
      },
    };
  }

  _laneGesture(id) {
    const { height } = this._layout.lanes.find((lane) => lane.lane.id === id);
    const before = structuredClone(this._body().diagram.modelingShapes);
    const places = this.nodes.map((node) => [node, node.y]);
    return {
      move: (event, dx, dy) => { this._resizeLane(id, snap(height + dy)); this._redrawMoving(new Set(this.nodes.map((node) => node.id))); },
      cancel: () => {
        this._body().diagram.modelingShapes = before;
        for (const [node, y] of places) node.y = y;
        this.render();
      },
      end: () => this._geometryChanged(),
    };
  }

  /** Lets a person write the name of a step in its place. */
  renameNode(id) {
    const node = this.node(id);
    if (!node || this.readOnly) return;
    this.root.querySelector('.fb-rename')?.remove();
    const [x, y] = middle(this._box(node));
    const input = document.createElement('tf-input');
    input.className = 'fb-rename';
    input.value = node.label || '';
    input.setAttribute('placeholder', getNodeDisplayTitle({ ...node, label: '' }, this.templates.get(node.type)));
    input.setAttribute('aria-label', I18n.t('flows_builder.step_name'));
    input.style.left = `${x}px`;
    input.style.top = `${y}px`;
    let done = false;
    const finish = (save) => {
      if (done) return;
      done = true;
      const { value } = input;
      input.remove();
      if (save) this.updateNodeLabel(id, value.trim());
    };
    input.addEventListener('keydown', (event) => {
      event.stopPropagation();
      if (event.key === 'Enter') finish(true);
      if (event.key === 'Escape') { event.preventDefault(); finish(false); }
    });
    input.addEventListener('focusout', () => finish(true));
    this.world.append(input);
    input.focus();
    input.select?.();
  }
}
