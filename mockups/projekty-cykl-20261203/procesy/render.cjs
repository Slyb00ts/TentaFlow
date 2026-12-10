// =============================================================================
// Plik: render.cjs
// Opis: Rysuje procesy BPMN 2.0 z DI plików .bpmn do SVG w ciemnym motywie
//       mockupów. Bez zależności; rysunek zawsze odpowiada modelowi.
// Przykład: node render.cjs            (wszystkie *.bpmn w tym katalogu)
//           node render.cjs wydanie    (jeden plik)
// =============================================================================
'use strict';
const fs = require('fs');
const path = require('path');

const DIR = __dirname;

// Paleta i wymiary w jednym miejscu.
const STYLE = {
  bg: '#050818',
  frame: 'rgba(255,255,255,.08)',
  band: 'rgba(255,255,255,.025)',
  laneText: '#8b93c9',
  taskFill: '#0f1330',
  taskStroke: '#2a3170',
  text: '#e7e9ff',
  muted: '#9aa1d6',
  agent: '#2dd4bf',
  start: '#34d399',
  end: '#fb7185',
  timer: '#fbbf24',
  message: '#60a5fa',
  escalation: '#f472b6',
  link: '#a5b4fc',
  flow: '#6b7299',
  font: 'Manrope, sans-serif',
  fontSize: 12,
  charW: 6.5,
};

// ---------- minimalny parser XML ----------
function decode(s) {
  return s.replace(/&(#x[0-9a-f]+|#\d+|lt|gt|amp|quot|apos);/gi, (m, e) => {
    if (e[0] === '#') return String.fromCodePoint(e[1] === 'x' || e[1] === 'X' ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10));
    return { lt: '<', gt: '>', amp: '&', quot: '"', apos: "'" }[e.toLowerCase()];
  });
}

function parseXml(xml) {
  const root = { name: '#root', attrs: {}, children: [], text: '' };
  const stack = [root];
  const re = /<!--[\s\S]*?-->|<!\[CDATA\[([\s\S]*?)\]\]>|<\?[\s\S]*?\?>|<\/([^\s>]+)\s*>|<([^\s/>]+)((?:\s+[^\s=>]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/?)>|([^<]+)/g;
  let m;
  while ((m = re.exec(xml))) {
    const top = stack[stack.length - 1];
    if (m[1] !== undefined) top.text += m[1];
    else if (m[2]) stack.pop();
    else if (m[3]) {
      const attrs = {};
      const ar = /([^\s=]+)\s*=\s*("([^"]*)"|'([^']*)')/g;
      let a;
      while ((a = ar.exec(m[4]))) attrs[a[1]] = decode(a[3] ?? a[4]);
      const el = { name: m[3].replace(/^.*:/, ''), attrs, children: [], text: '', parent: top };
      top.children.push(el);
      if (!m[5]) stack.push(el);
    } else if (m[6]) top.text += decode(m[6]);
  }
  return root;
}

const kids = (el, name) => el.children.filter((c) => !name || c.name === name);
const kid = (el, name) => el.children.find((c) => c.name === name);
function walk(el, fn) { fn(el); for (const c of el.children) walk(c, fn); }

// ---------- model ----------
const TASKS = new Set(['task', 'userTask', 'serviceTask', 'scriptTask', 'sendTask', 'receiveTask', 'manualTask', 'callActivity', 'subProcess', 'businessRuleTask']);
const EVENTS = new Set(['startEvent', 'endEvent', 'intermediateCatchEvent', 'intermediateThrowEvent', 'boundaryEvent']);
const GATEWAYS = new Set(['exclusiveGateway', 'parallelGateway', 'inclusiveGateway', 'eventBasedGateway', 'complexGateway']);

function readModel(xml) {
  const doc = parseXml(xml);
  const defs = doc.children.find((c) => c.name === 'definitions');
  const elements = new Map();
  const messages = new Map();
  walk(defs, (el) => {
    if (el.attrs.id) elements.set(el.attrs.id, el);
    if (el.name === 'message' && el.parent === defs) messages.set(el.attrs.id, el.attrs.name);
  });
  const shapes = new Map();
  const edges = new Map();
  walk(defs, (el) => {
    if (el.name === 'BPMNShape') {
      const b = kid(el, 'Bounds');
      shapes.set(el.attrs.bpmnElement, { x: +b.attrs.x, y: +b.attrs.y, w: +b.attrs.width, h: +b.attrs.height, expanded: el.attrs.isExpanded });
    } else if (el.name === 'BPMNEdge') {
      edges.set(el.attrs.bpmnElement, kids(el, 'waypoint').map((p) => [+p.attrs.x, +p.attrs.y]));
    }
  });
  return { defs, elements, messages, shapes, edges };
}

// ---------- pomocnicze ----------
const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const f = (v) => Math.round(v * 10) / 10;

function wrap(text, maxWidth, charW) {
  const words = String(text).split(/\s+/).filter(Boolean);
  const lines = [];
  let line = '';
  for (const word of words) {
    const candidate = line ? `${line} ${word}` : word;
    if (candidate.length * charW <= maxWidth || !line) line = candidate;
    else { lines.push(line); line = word; }
  }
  if (line) lines.push(line);
  return lines;
}

function textBlock(lines, x, y, { size = STYLE.fontSize, color = STYLE.text, anchor = 'middle', weight = 500, lineH = size + 3 } = {}) {
  return `<text x="${f(x)}" y="${f(y)}" fill="${color}" font-size="${size}" font-weight="${weight}" text-anchor="${anchor}">${lines
    .map((l, i) => `<tspan x="${f(x)}" dy="${i === 0 ? 0 : lineH}">${esc(l)}</tspan>`).join('')}</text>`;
}

function extOf(el) {
  const ext = kid(el, 'extensionElements');
  return ext ? ext.children : [];
}

function serviceKind(el) {
  const svc = extOf(el).find((c) => c.name === 'service');
  if (!svc) return 'service';
  const impl = svc.attrs.implementation || 'flow';
  if (impl === 'agent') return 'agent';
  if (impl === 'unbound') return 'unbound';
  return 'service';
}

function eventDef(el) {
  const def = el.children.find((c) => /EventDefinition$/.test(c.name));
  return def ? def.name.replace('EventDefinition', '') : 'none';
}

// ---------- ikony ----------
const ICON = {
  user: (x, y, c) => `<g transform="translate(${f(x)},${f(y)})" fill="none" stroke="${c}" stroke-width="1.4"><circle cx="7" cy="4.5" r="3"/><path d="M1.5 13c0-3.2 2.4-5 5.5-5s5.5 1.8 5.5 5"/></g>`,
  service: (x, y, c) => `<g transform="translate(${f(x)},${f(y)})" fill="none" stroke="${c}" stroke-width="1.4"><circle cx="7" cy="7" r="2.4"/><path d="M7 .8v2.2M7 11v2.2M.8 7h2.2M11 7h2.2M2.6 2.6l1.6 1.6M9.8 9.8l1.6 1.6M2.6 11.4l1.6-1.6M9.8 4.2l1.6-1.6"/></g>`,
  agent: (x, y, c) => `<g transform="translate(${f(x)},${f(y)})" fill="${c}" stroke="none"><path d="M6 0l1.4 4.1L11.5 5.5 7.4 6.9 6 11 4.6 6.9.5 5.5 4.6 4.1z"/><path d="M11.5 8.5l.7 1.8 1.8.7-1.8.7-.7 1.8-.7-1.8-1.8-.7 1.8-.7z"/></g>`,
  send: (x, y, c) => `<g transform="translate(${f(x)},${f(y + 2)})"><rect width="14" height="10" rx="1.5" fill="${c}"/><path d="M1 1.5l6 4.5 6-4.5" fill="none" stroke="${STYLE.taskFill}" stroke-width="1.3"/></g>`,
  receive: (x, y, c) => `<g transform="translate(${f(x)},${f(y + 2)})" fill="none" stroke="${c}" stroke-width="1.3"><rect width="14" height="10" rx="1.5"/><path d="M1 1.5l6 4.5 6-4.5"/></g>`,
  script: (x, y, c) => `<g transform="translate(${f(x)},${f(y)})" fill="none" stroke="${c}" stroke-width="1.3"><path d="M3 1h8.5v12H3z"/><path d="M5 4.5h4.5M5 7h4.5M5 9.5h3"/></g>`,
  call: (x, y, c) => `<g transform="translate(${f(x)},${f(y)})" fill="none" stroke="${c}" stroke-width="1.4"><rect x=".7" y=".7" width="12.6" height="12.6" rx="2"/><path d="M4 7h6M7 4v6"/></g>`,
  escalation: (x, y, c) => `<g transform="translate(${f(x)},${f(y)})" fill="none" stroke="${c}" stroke-width="1.6" stroke-linejoin="round"><path d="M7 1.5L12 12 7 8.6 2 12z"/></g>`,
};

function envelope(cx, cy, color, filled) {
  const x = cx - 7; const y = cy - 5;
  return filled
    ? `<rect x="${f(x)}" y="${f(y)}" width="14" height="10" rx="1.5" fill="${color}"/><path d="M${f(x + 1)} ${f(y + 1.5)}l6 4.5 6-4.5" fill="none" stroke="${STYLE.bg}" stroke-width="1.2"/>`
    : `<rect x="${f(x)}" y="${f(y)}" width="14" height="10" rx="1.5" fill="none" stroke="${color}" stroke-width="1.3"/><path d="M${f(x + 1)} ${f(y + 1.5)}l6 4.5 6-4.5" fill="none" stroke="${color}" stroke-width="1.2"/>`;
}

function clock(cx, cy, color) {
  return `<circle cx="${f(cx)}" cy="${f(cy)}" r="8.5" fill="none" stroke="${color}" stroke-width="1.4"/>`
    + [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map((i) => {
      const a = (i * Math.PI) / 6;
      return `<line x1="${f(cx + Math.sin(a) * 6.6)}" y1="${f(cy - Math.cos(a) * 6.6)}" x2="${f(cx + Math.sin(a) * 8)}" y2="${f(cy - Math.cos(a) * 8)}" stroke="${color}" stroke-width=".9"/>`;
    }).join('')
    + `<path d="M${f(cx)} ${f(cy - 5.5)}V${f(cy)}l3.6 2.4" fill="none" stroke="${color}" stroke-width="1.4" stroke-linecap="round"/>`;
}

// ---------- etykiety warunków ----------
function conditionLabel(flow, gateway, siblings) {
  const condEl = kid(flow, 'conditionExpression');
  const cond = condEl ? condEl.text.trim() : '';
  const isDefault = gateway && gateway.attrs.default === flow.attrs.id;
  const question = gateway && /\?\s*$/.test(gateway.attrs.name || '');
  if (question && siblings.length === 2 && siblings.some((s) => gateway.attrs.default === s.attrs.id)) {
    return isDefault ? 'nie' : 'tak';
  }
  if (isDefault) return 'w pozostałych';
  if (!cond || cond === 'true') return '';
  let m;
  const inclusive = gateway && gateway.name === 'inclusiveGateway';
  if (inclusive && (m = cond.match(/^vars\.([\w.]+) == true$/))) return m[1];
  if ((m = cond.match(/^vars\.\w+ == true$/))) return 'tak';
  if ((m = cond.match(/^vars\.\w+ == false$/))) return 'nie';
  if ((m = cond.match(/^vars\.([\w.]+) == '([^']+)'$/))) return inclusive ? `${m[1]}: ${m[2]}` : m[2];
  if ((m = cond.match(/^vars\.[\w.]+ in \[(.*)\]$/))) return m[1].replace(/'/g, '').replace(/\s*,\s*/g, ', ');
  const human = cond.replace(/vars\./g, '').replace(/==/g, '=').replace(/!=/g, '≠').replace(/>=/g, '≥')
    .replace(/<=/g, '≤').replace(/&&/g, 'i').replace(/\|\|/g, 'lub').replace(/'/g, '');
  return human.length > 34 ? `${human.slice(0, 33)}…` : human;
}

// ---------- rysowanie ----------
function render(file) {
  const xml = fs.readFileSync(file, 'utf8');
  const { defs, elements, messages, shapes, edges } = readModel(xml);
  const out = [];
  const processes = kids(defs, 'process');
  const collaboration = kid(defs, 'collaboration');
  const participants = collaboration ? kids(collaboration, 'participant') : [];
  const messageFlows = collaboration ? kids(collaboration, 'messageFlow') : [];

  // granice rysunku
  let maxX = 0; let maxY = 0;
  for (const s of shapes.values()) { maxX = Math.max(maxX, s.x + s.w); maxY = Math.max(maxY, s.y + s.h); }
  for (const pts of edges.values()) for (const [x, y] of pts) { maxX = Math.max(maxX, x); maxY = Math.max(maxY, y); }
  const width = Math.ceil(maxX + 20);

  // kontenery: ciała podprocesów (panele)
  const flowNodes = [];
  const sequenceFlows = [];
  const lanes = [];
  const panels = [];
  const collect = (container, depth, owner) => {
    for (const c of container.children) {
      if (TASKS.has(c.name) || EVENTS.has(c.name) || GATEWAYS.has(c.name)) {
        flowNodes.push({ el: c, owner, depth });
        if (c.name === 'subProcess') {
          const panel = { sub: c, nodes: [], lanes: [] };
          panels.push(panel);
          collect(c, depth + 1, panel);
        }
      } else if (c.name === 'sequenceFlow') sequenceFlows.push({ el: c, owner });
      else if (c.name === 'laneSet' || c.name === 'childLaneSet') {
        const walkLanes = (set, level) => {
          for (const lane of kids(set, 'lane')) {
            lanes.push({ el: lane, owner, level });
            const child = kid(lane, 'childLaneSet');
            if (child) walkLanes(child, level + 1);
          }
        };
        walkLanes(c, 0);
      }
    }
  };
  for (const p of processes) collect(p, 0, null);
  for (const n of flowNodes) if (n.owner) n.owner.nodes.push(n);
  for (const l of lanes) if (l.owner) l.owner.lanes.push(l);

  // ramki paneli i pasy pomocnicze uczestników zewnętrznych
  const nodeOwner = new Map(flowNodes.map((n) => [n.el.attrs.id, n.owner]));
  const participantIds = new Set(participants.map((p) => p.attrs.id));
  for (const panel of panels) {
    const boxes = [...panel.nodes.map((n) => shapes.get(n.el.attrs.id)), ...panel.lanes.map((l) => shapes.get(l.el.attrs.id))].filter(Boolean);
    if (!boxes.length) continue;
    panel.ghosts = [];
    for (const mf of messageFlows) {
      const pts = edges.get(mf.attrs.id);
      if (!pts) continue;
      const nodeEnd = nodeOwner.get(mf.attrs.sourceRef) === panel ? 'source' : nodeOwner.get(mf.attrs.targetRef) === panel ? 'target' : null;
      if (!nodeEnd) continue;
      const partId = nodeEnd === 'source' ? mf.attrs.targetRef : mf.attrs.sourceRef;
      if (!participantIds.has(partId)) continue;
      const edgePt = nodeEnd === 'source' ? pts[pts.length - 1] : pts[0];
      const nodePt = nodeEnd === 'source' ? pts[0] : pts[pts.length - 1];
      const up = edgePt[1] < nodePt[1];
      const y = up ? edgePt[1] - 56 : edgePt[1];
      if (!panel.ghosts.some((g) => g.part === partId && Math.abs(g.y - y) < 1)) panel.ghosts.push({ part: partId, y, h: 56 });
    }
    const top = Math.min(...boxes.map((b) => b.y), ...panel.ghosts.map((g) => g.y)) - 40;
    const bottom = Math.max(...boxes.map((b) => b.y + b.h), ...panel.ghosts.map((g) => g.y + g.h)) + 16;
    panel.box = { x: 0, y: top, w: width, h: bottom - top };
    maxY = Math.max(maxY, bottom);
  }
  const height = Math.ceil(maxY + 20);

  out.push(`<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" font-family="${STYLE.font}" data-process="${esc(processes[0]?.attrs.id || '')}">`);
  out.push(`<title>${esc(processes[0]?.attrs.name || path.basename(file))}</title>`);
  out.push(`<defs><marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="${STYLE.flow}"/></marker>`
    + `<marker id="arrow-open" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="${STYLE.bg}" stroke="${STYLE.message}" stroke-width="1.2"/></marker>`
    + `<marker id="dot-open" viewBox="0 0 10 10" refX="5" refY="5" markerWidth="7" markerHeight="7"><circle cx="5" cy="5" r="3.5" fill="${STYLE.bg}" stroke="${STYLE.message}" stroke-width="1.2"/></marker>`
    + `<style>[data-id].is-active .bp-shape{stroke:${STYLE.agent};stroke-width:3}[data-id].is-done .bp-shape{opacity:.55}[data-id].is-active .bp-ring{stroke-width:3.5}</style></defs>`);
  out.push(`<rect data-role="background" width="${width}" height="${height}" fill="${STYLE.bg}"/>`);

  // pule i tory
  const verticalLabel = (text, x, y, h, size = 11) => {
    const cy = y + h / 2;
    return `<text x="${f(x)}" y="${f(cy)}" fill="${STYLE.laneText}" font-size="${size}" font-weight="600" text-anchor="middle" transform="rotate(-90 ${f(x)} ${f(cy)})">${esc(text)}</text>`;
  };
  for (const p of participants) {
    const s = shapes.get(p.attrs.id);
    if (!s) continue;
    const blackBox = !p.attrs.processRef;
    out.push(`<g data-id="${p.attrs.id}" data-kind="participant"><rect class="bp-shape" x="${f(s.x)}" y="${f(s.y)}" width="${f(s.w)}" height="${f(s.h)}" fill="${blackBox ? STYLE.band : 'none'}" stroke="${STYLE.frame}"/>`
      + `<line x1="${f(s.x + 30)}" y1="${f(s.y)}" x2="${f(s.x + 30)}" y2="${f(s.y + s.h)}" stroke="${STYLE.frame}"/>`
      + (blackBox ? textBlock([p.attrs.name], s.x + s.w / 2, s.y + s.h / 2 + 4, { color: STYLE.laneText, size: 12, weight: 600 }) : verticalLabel(p.attrs.name, s.x + 15, s.y, s.h, 12))
      + '</g>');
  }
  for (const l of lanes) {
    const s = shapes.get(l.el.attrs.id);
    if (!s) continue;
    out.push(`<g data-id="${l.el.attrs.id}" data-kind="lane"><rect x="${f(s.x)}" y="${f(s.y)}" width="${f(s.w)}" height="${f(s.h)}" fill="none" stroke="${STYLE.frame}"/>`
      + `<rect x="${f(s.x)}" y="${f(s.y)}" width="30" height="${f(s.h)}" fill="${STYLE.band}"/>`
      + verticalLabel(l.el.attrs.name || '', s.x + 15, s.y, s.h) + '</g>');
  }
  for (const panel of panels) {
    if (!panel.box) continue;
    const b = panel.box;
    const name = panel.sub.attrs.name || panel.sub.attrs.id;
    out.push(`<g data-body-of="${panel.sub.attrs.id}" data-kind="subprocess-body"><rect x="${f(b.x + 1)}" y="${f(b.y)}" width="${f(b.w - 2)}" height="${f(b.h)}" rx="14" fill="rgba(42,49,112,.10)" stroke="${STYLE.taskStroke}" stroke-dasharray="6 5"/>`
      + `<text x="${f(b.x + 16)}" y="${f(b.y + 24)}" fill="${STYLE.text}" font-size="13" font-weight="700">${esc(`Podproces: ${name}`)}</text></g>`);
    for (const g of panel.ghosts) {
      const part = participants.find((p) => p.attrs.id === g.part);
      out.push(`<g data-ghost-of="${g.part}" data-kind="participant-ghost"><rect x="0" y="${f(g.y)}" width="${width}" height="${g.h}" fill="${STYLE.band}" stroke="${STYLE.frame}" stroke-dasharray="4 4"/>`
        + textBlock([`${part?.attrs.name || g.part} (ten sam uczestnik)`], width / 2, g.y + g.h / 2 + 4, { color: STYLE.laneText, size: 11, weight: 600 }) + '</g>');
    }
  }

  // przepływy sekwencji
  const outgoing = new Map();
  for (const sf of sequenceFlows) {
    const list = outgoing.get(sf.el.attrs.sourceRef) || [];
    list.push(sf.el);
    outgoing.set(sf.el.attrs.sourceRef, list);
  }
  const attachedSides = new Map();
  const markSide = (id, pt) => {
    const s = shapes.get(id);
    if (!s) return;
    const sides = attachedSides.get(id) || new Set();
    if (Math.abs(pt[1] - (s.y + s.h)) < 2) sides.add('bottom');
    else if (Math.abs(pt[1] - s.y) < 2) sides.add('top');
    else if (Math.abs(pt[0] - s.x) < 2) sides.add('left');
    else if (Math.abs(pt[0] - (s.x + s.w)) < 2) sides.add('right');
    attachedSides.set(id, sides);
  };
  const labels = [];
  for (const sf of sequenceFlows) {
    const el = sf.el;
    const pts = edges.get(el.attrs.id);
    if (!pts) continue;
    markSide(el.attrs.sourceRef, pts[0]);
    markSide(el.attrs.targetRef, pts[pts.length - 1]);
    const source = elements.get(el.attrs.sourceRef);
    const d = `M${pts.map(([x, y]) => `${f(x)} ${f(y)}`).join('L')}`;
    let extra = '';
    const isDefault = source && source.attrs.default === el.attrs.id;
    if (isDefault) {
      const [a, b] = pts;
      const len = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
      const ux = (b[0] - a[0]) / len; const uy = (b[1] - a[1]) / len;
      const mx = a[0] + ux * 10; const my = a[1] + uy * 10;
      extra = `<line x1="${f(mx - uy * 5 - ux * 3)}" y1="${f(my + ux * 5 - uy * 3)}" x2="${f(mx + uy * 5 + ux * 3)}" y2="${f(my - ux * 5 + uy * 3)}" stroke="${STYLE.flow}" stroke-width="1.5"/>`;
    }
    out.push(`<g data-id="${el.attrs.id}" data-kind="sequenceFlow" data-source="${el.attrs.sourceRef}" data-target="${el.attrs.targetRef}"><path class="bp-shape" d="${d}" fill="none" stroke="${STYLE.flow}" stroke-width="1.5" stroke-linejoin="round" marker-end="url(#arrow)"/>${extra}</g>`);
    const label = source && GATEWAYS.has(source.name) ? conditionLabel(el, source, outgoing.get(el.attrs.sourceRef) || []) : '';
    if (label) {
      // pionowy początek wspólny dla kilku gałęzi: etykieta przy zakręcie
      let [a, b] = pts;
      if (Math.abs(a[0] - b[0]) < 1 && pts.length > 2) { a = pts[1]; b = pts[2]; }
      const horizontal = Math.abs(a[1] - b[1]) < 1;
      const w = label.length * 5.6 + 10;
      let lx; let ly;
      const room = Math.abs(b[0] - a[0]);
      if (horizontal && room < w + 24 && pts[0] !== a) { lx = a[0] - w - 6; ly = a[1] - 19; }
      else if (horizontal) { lx = a[0] + 8 + (b[0] < a[0] ? -w - 16 : 0); ly = a[1] - 19; }
      else { lx = a[0] + 7; ly = b[1] > a[1] ? a[1] + 8 : a[1] - 24; }
      labels.push(`<g data-label-of="${el.attrs.id}"><rect x="${f(lx)}" y="${f(ly)}" width="${f(w)}" height="16" rx="8" fill="${STYLE.bg}" stroke="${STYLE.frame}"/><text x="${f(lx + w / 2)}" y="${f(ly + 11.5)}" fill="${STYLE.muted}" font-size="10" font-weight="600" text-anchor="middle">${esc(label)}</text></g>`);
    }
  }
  // przepływy wiadomości
  for (const mf of messageFlows) {
    const pts = edges.get(mf.attrs.id);
    if (!pts) continue;
    const d = `M${pts.map(([x, y]) => `${f(x)} ${f(y)}`).join('L')}`;
    markSide(mf.attrs.sourceRef, pts[0]);
    markSide(mf.attrs.targetRef, pts[pts.length - 1]);
    out.push(`<g data-id="${mf.attrs.id}" data-kind="messageFlow" data-source="${mf.attrs.sourceRef}" data-target="${mf.attrs.targetRef}"><path class="bp-shape" d="${d}" fill="none" stroke="${STYLE.message}" stroke-opacity=".75" stroke-width="1.3" stroke-dasharray="6 4" marker-start="url(#dot-open)" marker-end="url(#arrow-open)"/></g>`);
  }

  // węzły
  for (const { el } of flowNodes) {
    const s = shapes.get(el.attrs.id);
    if (!s) continue;
    const id = el.attrs.id;
    const name = el.attrs.name || '';
    if (TASKS.has(el.name)) out.push(drawTask(el, s, name));
    else if (GATEWAYS.has(el.name)) out.push(drawGateway(el, s, name, attachedSides.get(id)));
    else out.push(drawEvent(el, s, name, attachedSides.get(id), messages, shapes.get(el.attrs.attachedToRef)));
  }
  out.push(...labels);
  out.push('</svg>');
  return out.join('\n') + '\n';
}

function drawTask(el, s, name) {
  let kind = el.name.replace('Task', '');
  if (el.name === 'serviceTask') kind = serviceKind(el);
  if (el.name === 'callActivity') kind = 'call';
  const escalation = /^Eskalacja/.test(name);
  const stroke = escalation ? STYLE.escalation : kind === 'agent' ? STYLE.agent : STYLE.taskStroke;
  const attrs = [`data-id="${el.attrs.id}"`, `data-kind="${el.name}"`];
  if (kind === 'agent') attrs.push(`data-agent="${esc(extOf(el).find((c) => c.name === 'service').attrs.agentId)}"`);
  if (kind === 'unbound') attrs.push('data-unbound="true"');
  if (el.attrs.messageRef) attrs.push(`data-message-ref="${esc(el.attrs.messageRef)}"`);
  const parts = [`<g ${attrs.join(' ')}><title>${esc(name)}</title>`];
  const dash = kind === 'unbound' ? ' stroke-dasharray="5 4"' : '';
  const sw = kind === 'call' ? 3 : escalation || kind === 'agent' ? 1.6 : 1.2;
  parts.push(`<rect class="bp-shape" x="${f(s.x)}" y="${f(s.y)}" width="${f(s.w)}" height="${f(s.h)}" rx="10" fill="${STYLE.taskFill}" stroke="${stroke}" stroke-width="${sw}"${dash}/>`);
  const iconColor = kind === 'agent' ? STYLE.agent : escalation ? STYLE.escalation : STYLE.muted;
  const iconName = escalation ? 'escalation' : kind === 'unbound' ? 'service' : kind === 'sub' ? null : kind;
  if (ICON[iconName]) parts.push(ICON[iconName](s.x + 8, s.y + 7, iconColor));
  const lines = wrap(name, s.w - 30, STYLE.charW);
  const size = lines.length > 3 ? 11 : 12;
  const shown = lines.length > 4 ? [...lines.slice(0, 3), `${lines[3]}…`] : lines;
  const lineH = size + 3;
  const textTop = s.y + s.h / 2 - ((shown.length - 1) * lineH) / 2 + 4 + 3;
  parts.push(textBlock(shown, s.x + s.w / 2 + 5, textTop, { size }));
  // znaczniki: podproces, pętla, wielokrotne wykonanie
  const bottom = s.y + s.h - 5;
  const markers = [];
  if (el.name === 'subProcess') markers.push('plus');
  if (kid(el, 'standardLoopCharacteristics')) markers.push('loop');
  const mi = kid(el, 'multiInstanceLoopCharacteristics');
  if (mi) markers.push(mi.attrs.isSequential === 'true' ? 'seq' : 'par');
  let mx = s.x + s.w / 2 - (markers.length * 16) / 2;
  for (const m of markers) {
    const c = STYLE.muted;
    if (m === 'plus') parts.push(`<rect x="${f(mx + 1)}" y="${f(bottom - 12)}" width="12" height="12" rx="2" fill="none" stroke="${c}" stroke-width="1.2"/><path d="M${f(mx + 4)} ${f(bottom - 6)}h6M${f(mx + 7)} ${f(bottom - 9)}v6" stroke="${c}" stroke-width="1.2"/>`);
    if (m === 'loop') parts.push(`<path d="M${f(mx + 11)} ${f(bottom - 3)}a5 5 0 1 1 1.5-4" fill="none" stroke="${c}" stroke-width="1.3"/><path d="M${f(mx + 9)} ${f(bottom - 9)}l3.5 2 .5-4" fill="none" stroke="${c}" stroke-width="1.2"/>`);
    if (m === 'par') parts.push(`<path d="M${f(mx + 3)} ${f(bottom - 11)}v10M${f(mx + 7)} ${f(bottom - 11)}v10M${f(mx + 11)} ${f(bottom - 11)}v10" stroke="${c}" stroke-width="1.6"/>`);
    if (m === 'seq') parts.push(`<path d="M${f(mx + 2)} ${f(bottom - 10)}h10M${f(mx + 2)} ${f(bottom - 6)}h10M${f(mx + 2)} ${f(bottom - 2)}h10" stroke="${c}" stroke-width="1.6"/>`);
    mx += 16;
  }
  parts.push('</g>');
  return parts.join('');
}

function drawGateway(el, s, name, sides = new Set()) {
  const cx = s.x + s.w / 2; const cy = s.y + s.h / 2;
  const parts = [`<g data-id="${el.attrs.id}" data-kind="${el.name}"><title>${esc(name || el.name)}</title>`];
  parts.push(`<path class="bp-shape" d="M${f(cx)} ${f(s.y)}L${f(s.x + s.w)} ${f(cy)}L${f(cx)} ${f(s.y + s.h)}L${f(s.x)} ${f(cy)}z" fill="${STYLE.taskFill}" stroke="${STYLE.laneText}" stroke-width="1.4" stroke-linejoin="round"/>`);
  const c = STYLE.text;
  if (el.name === 'exclusiveGateway') parts.push(`<path d="M${f(cx - 6)} ${f(cy - 6)}l12 12M${f(cx + 6)} ${f(cy - 6)}l-12 12" stroke="${c}" stroke-width="2.4" stroke-linecap="round"/>`);
  if (el.name === 'parallelGateway') parts.push(`<path d="M${f(cx)} ${f(cy - 9)}v18M${f(cx - 9)} ${f(cy)}h18" stroke="${c}" stroke-width="2.6" stroke-linecap="round"/>`);
  if (el.name === 'inclusiveGateway') parts.push(`<circle cx="${f(cx)}" cy="${f(cy)}" r="8" fill="none" stroke="${c}" stroke-width="2.4"/>`);
  if (el.name === 'eventBasedGateway') {
    const pent = [0, 1, 2, 3, 4].map((i) => { const a = -Math.PI / 2 + (i * 2 * Math.PI) / 5; return `${f(cx + Math.cos(a) * 5.5)} ${f(cy + Math.sin(a) * 5.5)}`; }).join('L');
    parts.push(`<circle cx="${f(cx)}" cy="${f(cy)}" r="11" fill="none" stroke="${c}" stroke-width="1.1"/><circle cx="${f(cx)}" cy="${f(cy)}" r="8.5" fill="none" stroke="${c}" stroke-width="1.1"/><path d="M${pent}z" fill="none" stroke="${c}" stroke-width="1.2"/>`);
  }
  if (name) parts.push(outerLabel(name, s, sides, 'gateway'));
  parts.push('</g>');
  return parts.join('');
}

function outerLabel(name, s, sides, kind) {
  const lines = wrap(name, 120, 6);
  const cx = s.x + s.w / 2;
  const lineH = 14;
  const h = lines.length * lineH;
  const opts = { size: 11, color: STYLE.text, weight: 600, lineH };
  const prefer = kind === 'gateway' ? ['top', 'bottom', 'left'] : ['bottom', 'top', 'left'];
  const side = prefer.find((p) => !sides.has(p)) || 'left';
  if (side === 'top') return textBlock(lines, cx, s.y - 8 - h + lineH - 3, opts);
  if (side === 'bottom') return textBlock(lines, cx, s.y + s.h + 15, opts);
  return textBlock(lines, s.x - 6, s.y - h + lineH - 6, { ...opts, anchor: 'end' });
}

function timerInfo(el) {
  const def = kid(el, 'timerEventDefinition');
  if (!def) return {};
  const dur = kid(def, 'timeDuration');
  const date = kid(def, 'timeDate');
  const ext = kid(def, 'extensionElements');
  const working = ext && ext.children.find((c) => c.name === 'workingDuration');
  if (working) return { 'data-working-seconds': working.attrs.seconds };
  if (dur) return { 'data-duration': dur.text.trim() };
  if (date) return { 'data-date': date.text.trim() };
  return {};
}

function drawEvent(el, s, name, sides = new Set(), messages, host) {
  const cx = s.x + s.w / 2; const cy = s.y + s.h / 2; const r = s.w / 2;
  const def = eventDef(el);
  const boundary = el.name === 'boundaryEvent';
  const interrupting = !boundary || el.attrs.cancelActivity !== 'false';
  const attrs = [`data-id="${el.attrs.id}"`, `data-kind="${el.name}"`, `data-event="${def}"`];
  if (boundary) attrs.push(`data-attached-to="${el.attrs.attachedToRef}"`, `data-interrupting="${interrupting}"`);
  for (const [k, v] of Object.entries(timerInfo(el))) attrs.push(`${k}="${esc(v)}"`);
  const msgDef = kid(el, 'messageEventDefinition');
  if (msgDef && messages.has(msgDef.attrs.messageRef)) attrs.push(`data-message="${esc(messages.get(msgDef.attrs.messageRef))}"`);
  const parts = [`<g ${attrs.join(' ')}><title>${esc(name || el.name)}</title>`];
  const dash = interrupting ? '' : ' stroke-dasharray="4 3"';
  let color = STYLE.flow;
  if (el.name === 'startEvent') color = STYLE.start;
  else if (el.name === 'endEvent') color = STYLE.end;
  else if (def === 'timer') color = STYLE.timer;
  else if (def === 'message') color = STYLE.message;
  else if (def === 'escalation') color = STYLE.escalation;
  else if (def === 'error') color = STYLE.end;
  else if (def === 'link') color = STYLE.link;
  if (el.name === 'endEvent') {
    parts.push(`<circle class="bp-shape bp-ring" cx="${f(cx)}" cy="${f(cy)}" r="${f(r - 1.5)}" fill="${STYLE.taskFill}" stroke="${color}" stroke-width="3.5"/>`);
  } else if (el.name === 'startEvent') {
    parts.push(`<circle class="bp-shape bp-ring" cx="${f(cx)}" cy="${f(cy)}" r="${f(r - 1)}" fill="${STYLE.taskFill}" stroke="${color}" stroke-width="2"/>`);
  } else {
    parts.push(`<circle class="bp-shape bp-ring" cx="${f(cx)}" cy="${f(cy)}" r="${f(r - 1)}" fill="${STYLE.taskFill}" stroke="${color}" stroke-width="1.5"${dash}/><circle cx="${f(cx)}" cy="${f(cy)}" r="${f(r - 4.5)}" fill="none" stroke="${color}" stroke-width="1.2"${dash}/>`);
  }
  const throwing = el.name === 'intermediateThrowEvent' || el.name === 'endEvent';
  if (def === 'timer') parts.push(clock(cx, cy, color));
  if (def === 'message') parts.push(envelope(cx, cy, el.name === 'startEvent' ? STYLE.message : color, throwing));
  if (def === 'error') parts.push(`<path d="M${f(cx - 6)} ${f(cy + 6)}l3-9 3.5 5 4-8-2.5 10-3.5-5z" fill="${throwing ? color : 'none'}" stroke="${color}" stroke-width="1.3" stroke-linejoin="round"/>`);
  if (def === 'terminate') parts.push(`<circle cx="${f(cx)}" cy="${f(cy)}" r="${f(r - 8)}" fill="${color}"/>`);
  if (def === 'link') parts.push(`<path d="M${f(cx - 7)} ${f(cy - 3)}h7v-4l7 7-7 7v-4h-7z" fill="${throwing ? color : 'none'}" stroke="${color}" stroke-width="1.2" stroke-linejoin="round"/>`);
  if (name) {
    if (boundary) {
      const lines = wrap(name, 84, 6);
      const onTop = host && cy < host.y + host.h / 2;
      const ly = onTop ? s.y - 4 - (lines.length - 1) * 13 : s.y + s.h + 10;
      parts.push(textBlock(lines, s.x + s.w + 2, ly, { size: 10.5, color: STYLE.muted, weight: 600, anchor: 'start', lineH: 13 }));
    } else parts.push(outerLabel(name, s, sides, 'event'));
  }
  parts.push('</g>');
  return parts.join('');
}

// ---------- uruchomienie ----------
const targets = process.argv.slice(2).length
  ? process.argv.slice(2).map((n) => path.join(DIR, n.endsWith('.bpmn') ? n : `${n}.bpmn`))
  : fs.readdirSync(DIR).filter((n) => n.endsWith('.bpmn')).map((n) => path.join(DIR, n));
for (const file of targets) {
  const svg = render(file);
  const outFile = file.replace(/\.bpmn$/, '.svg');
  fs.writeFileSync(outFile, svg);
  console.log(`${path.basename(outFile)}: ${svg.length} B`);
}
