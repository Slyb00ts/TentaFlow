// =============================================================================
// File: components/org-chart/layout.js
// Description: Where every card and line of the structure's chart goes. Two
//   pictures of one structure: `units` (a card per unit with its people as
//   rows) and `people` (a card per position along the reporting line). Below
//   the top level children hang under their parent on a rail, and the top level
//   itself breaks into rows when that fills the screen better.
//
//   A card has three levels of detail: 2 everybody, 1 the head and the team as
//   faces, 0 the name and the numbers. The chart picks the level from the zoom,
//   so a company of 300 people stays readable on one screen.
//
//   Card heights are the geometry of css/org-structure-chart.css: change both
//   together. No DOM apart from the canvas that measures the names.
// =============================================================================

const UNIT_WIDTH = 232;
const POSITION_WIDTH = 216;
const POSITION_HEIGHT = 54;
/** Rows a unit card shows before "and N more". */
export const ROW_LIMIT = 7;

const GAP_X = 28;
const GAP_Y = 26;
const INDENT = 22;
/** The size of a unit's name, and how much the letters grow when the chart is zoomed out. */
export const NAME_SIZE = 13;
export const MAX_LETTERS = 1.3;
// What the stripe, the paddings and the border of a card leave for the name.
const NAME_WIDTH = UNIT_WIDTH - 28;

let pen = null;
const widths = new Map();

const FAMILY = 'Manrope';

/** Resolves when the letters of the names are there; what was measured before is the width of other letters. */
export const nameFontLoaded = () => document.fonts.load(`800 ${NAME_SIZE}px ${FAMILY}`, 'aą');

/** The width of a text in letters of 1 px. */
export function textWidth(text, weight) {
  const key = `${weight} ${text}`;
  if (widths.has(key)) return widths.get(key);
  pen ??= document.createElement('canvas').getContext('2d');
  pen.font = `${weight} 100px ${FAMILY}, Arial, sans-serif`;
  const width = pen.measureText(text).width / 100;
  if (document.fonts.check(`${weight} 100px ${FAMILY}`, text)) widths.set(key, width);
  return width;
}

/** The text, or as much of it as `width` px have room for in letters of `size` px. */
export function fitText(text, width, size, weight) {
  const fits = (part) => textWidth(part, weight) * size <= width;
  if (fits(text)) return text;
  let cut = text;
  while (cut && !fits(`${cut}…`)) cut = cut.slice(0, -1);
  return `${cut.trimEnd()}…`;
}

/** The name of a unit as the one or two lines it takes in letters of `size` px. */
export function nameLines(name, size) {
  const fits = (text) => textWidth(text, 800) * size <= NAME_WIDTH;
  if (fits(name)) return [name];
  const words = name.split(' ');
  let first = words.shift();
  while (words.length && fits(`${first} ${words[0]}`)) first += ` ${words.shift()}`;
  return [first, words.join(' ')].filter(Boolean).map((line) => fitText(line, NAME_WIDTH, size, 800));
}

/** A name that takes two lines once its letters have grown `letters` times has the room for them at every zoom. */
export const headHeight = (unit, letters = MAX_LETTERS) => (nameLines(unit.name, NAME_SIZE * letters).length > 1 ? 66 : 50);

const PALETTE = ['#818cf8', '#60a5fa', '#34d399', '#fbbf24', '#a78bfa', '#f472b6', '#38bdf8', '#fb7185'];

/** The colors a unit can be given. */
export const UNIT_COLORS = PALETTE;

/**
 * The color of every unit: its own, otherwise its parent's; branches right under the top without one take
 * the next color of the palette, so neighbours differ before anybody chose anything.
 */
export function unitColors(structure) {
  const out = new Map();
  const walk = (id, inherited) => {
    if (out.has(id)) return;
    const unit = structure.unit(id);
    const own = /^#[0-9a-f]{6}$/i.test(unit.color ?? '') ? unit.color : inherited;
    out.set(id, own);
    unit.childIds.forEach((child) => walk(child, own));
  };
  structure.rootUnits.forEach((root, i) => {
    const unit = structure.unit(root);
    const own = unit.color || PALETTE[i % PALETTE.length];
    out.set(root, own);
    unit.childIds.forEach((child, j) => walk(child, PALETTE[(i + j + 1) % PALETTE.length]));
  });
  return out;
}

/** How detailed a unit's card is: one opened by hand or holding the text field shows everybody at any zoom. */
export function levelOf(structure, options, unitId) {
  const i = options.inline;
  const held = i && (i.unitId === unitId || (i.kind === 'unit' && i.id === unitId) || (i.kind === 'position' && structure.position(i.id)?.unitId === unitId));
  return options.peek.has(unitId) || held ? 2 : options.level;
}

function unitHeight(structure, options, unitId) {
  const rows = structure.rows(unitId);
  const top = headHeight(structure.unit(unitId), options.letters);
  const hasHead = rows[0]?.tag === 'head';
  const headRow = hasHead ? 44 : 34;
  const level = levelOf(structure, options, unitId);
  if (level === 0) return 72;
  let rest = rows.length - (hasHead ? 1 : 0);
  if (level === 1) return top + headRow + (rest > 0 ? 32 : 0) + 6;
  let more = 0;
  if (rest > ROW_LIMIT) {
    more = 26;
    if (!options.expanded.has(unitId)) rest = ROW_LIMIT - 1;
  }
  return top + headRow + rest * 28 + more + (options.edit ? 32 : 0) + 8;
}

/**
 * @param {import("/js/modules/org-structure/structure.js").Structure} structure
 * @param {object} options `mode` ('units' | 'people'), `horizontal`, `level` (0-2), `rows` (of the top level),
 *   `edit`, `focus` (unit id or null), `inline` (or null) and the id sets `collapsed`, `expanded`, `peek`
 * @returns {{ nodes: object[], byId: Map<string, object>, edges: object[], width: number, height: number }}
 */
export function layoutChart(structure, options) {
  const units = options.mode === 'units';
  const allKids = units ? (id) => structure.unit(id).childIds : (id) => structure.position(id).reportIds;

  // People, zoomed out: only those who lead somebody (1), then only those who lead leaders (0).
  const depthBelow = new Map();
  const leads = (id) => {
    if (depthBelow.has(id)) return depthBelow.get(id);
    depthBelow.set(id, 0);
    const deepest = allKids(id).reduce((n, kid) => Math.max(n, leads(kid) + 1), 0);
    depthBelow.set(id, deepest);
    return deepest;
  };
  const kidsOf = units || options.level === 2
    ? allKids
    : (id) => (options.peek.has(id)
      ? allKids(id)
      : allKids(id).filter((kid) => options.peek.has(kid) || leads(kid) >= (options.level === 1 ? 1 : 2)));

  const focus = options.focus ? structure.unit(options.focus) : null;
  let roots;
  if (focus && units) roots = [focus.id];
  else if (focus) roots = focus.headId ? [focus.headId] : focus.positionIds;
  else roots = units ? structure.rootUnits : structure.rootPositions;

  let nodes = [];
  let edges = [];
  const drawn = new Set();

  function make(id, depth) {
    drawn.add(id);
    const kids = kidsOf(id).filter((kid) => !drawn.has(kid));
    kids.forEach((kid) => drawn.add(kid));
    const node = {
      id, kind: units ? 'unit' : 'position', depth, x: 0, y: 0, kids: [],
      w: units ? UNIT_WIDTH : POSITION_WIDTH,
      h: units ? unitHeight(structure, options, id) : POSITION_HEIGHT,
      total: kids.length,
      closed: kids.length > 0 && options.collapsed.has(id),
      hidden: 0,
    };
    if (!units && options.level !== 2) {
      node.hidden = allKids(id).filter((kid) => !kids.includes(kid)).reduce((n, kid) => n + 1 + structure.below(kid).length, 0);
    }
    if (!node.closed) node.kids = kids.map((kid) => make(kid, depth + 1));
    return node;
  }

  function measure(node) {
    const keep = [nodes, edges];
    nodes = [];
    edges = [];
    const end = place(node, 0, 0);
    [nodes, edges] = keep;
    return end.right;
  }

  function place(node, x, y) {
    node.x = x;
    node.y = y;
    nodes.push(node);
    if (!node.kids.length) return { right: x + node.w, bottom: y + node.h };
    if (options.horizontal) {
      let cy = y;
      let right = 0;
      for (const kid of node.kids) {
        const end = place(kid, x + node.w + 56, cy);
        cy = end.bottom + 18;
        right = Math.max(right, end.right);
        edges.push({ from: node, to: kid, shape: 'side' });
      }
      const first = node.kids[0];
      const last = node.kids[node.kids.length - 1];
      const middle = (first.y + last.y + Math.min(last.h, 90)) / 2 - node.h / 2;
      if (node.kids.length > 1 && middle > y && node.h < cy - y) node.y = middle;
      return { right, bottom: Math.max(cy - 18, node.y + node.h) };
    }
    if (node.depth >= 1) {
      let cy = y + node.h + GAP_Y;
      let right = x + node.w;
      for (const kid of node.kids) {
        const end = place(kid, x + INDENT, cy);
        cy = end.bottom + 16;
        right = Math.max(right, end.right);
        edges.push({ from: node, to: kid, shape: 'rail' });
      }
      return { right, bottom: cy - 16 };
    }
    return placeColumns(node, x, y);
  }

  // The children of the top in `options.rows` rows of a similar width, in their order.
  function placeColumns(node, x, y) {
    const widths = node.kids.map(measure);
    const all = widths.reduce((sum, w) => sum + w + GAP_X, 0);
    const rows = Math.min(options.rows, node.kids.length);
    const first = [];
    let bottom = y + node.h;
    let top = y + node.h + 52;
    let right = x;
    let i = 0;
    for (let row = 0, used = 0; i < node.kids.length; row += 1) {
      let cx = x;
      const start = i;
      const until = (all * (row + 1)) / rows;
      while (i < node.kids.length && (i === start || row === rows - 1 || used + widths[i] / 2 <= until)) {
        const end = place(node.kids[i], cx, top);
        used += widths[i] + GAP_X;
        cx = end.right + GAP_X;
        bottom = Math.max(bottom, end.bottom);
        if (!row) first.push(node.kids[i]);
        edges.push({ from: node, to: node.kids[i], shape: 'column', top, left: x - 16 });
        i += 1;
      }
      right = Math.max(right, cx - GAP_X);
      top = bottom + 58;
    }
    const last = first[first.length - 1];
    node.x = Math.max(x, (first[0].x + last.x + last.w) / 2 - node.w / 2);
    return { right: Math.max(right, node.x + node.w), bottom };
  }

  let x = 0;
  let y = 0;
  let width = 0;
  let height = 0;
  for (const root of roots) {
    if (drawn.has(root)) continue;
    const end = place(make(root, 0), x, y);
    if (options.horizontal) y = end.bottom + 40;
    else x = end.right + 60;
    width = Math.max(width, end.right);
    height = Math.max(height, end.bottom);
  }
  return { nodes, edges, width, height, byId: new Map(nodes.map((n) => [n.id, n])) };
}

/** The line of one edge as SVG path data. */
export function edgePath({ from, to, shape, top, left }) {
  const R = 8;
  if (shape === 'rail') {
    const x = from.x + 11;
    const y = to.y + 25;
    return `M${x} ${from.y + from.h}V${y - R}Q${x} ${y} ${x + R} ${y}H${to.x}`;
  }
  if (shape === 'side') {
    const x1 = from.x + from.w;
    const y1 = from.y + 25;
    const y2 = to.y + 25;
    const m = x1 + 28;
    const s = y2 > y1 ? 1 : -1;
    if (Math.abs(y1 - y2) < 2) return `M${x1} ${y1}H${to.x}`;
    return `M${x1} ${y1}H${m - R}Q${m} ${y1} ${m} ${y1 + s * R}V${y2 - s * R}Q${m} ${y2} ${m + R} ${y2}H${to.x}`;
  }
  const x1 = from.x + from.w / 2;
  const y1 = from.y + from.h;
  const x2 = to.x + to.w / 2;
  const m = y1 + 26;
  // A further row: along the first bus to the left edge, down beside the cards, along the bus of that row.
  if (top > y1 + 53) {
    const m2 = top - 26;
    return `M${x1} ${y1}V${m - R}Q${x1} ${m} ${x1 - R} ${m}H${left + R}Q${left} ${m} ${left} ${m + R}V${m2 - R}Q${left} ${m2} ${left + R} ${m2}H${x2 - R}Q${x2} ${m2} ${x2} ${m2 + R}V${to.y}`;
  }
  if (Math.abs(x1 - x2) < 2) return `M${x1} ${y1}V${to.y}`;
  const s = x2 > x1 ? 1 : -1;
  return `M${x1} ${y1}V${m - R}Q${x1} ${m} ${x1 + s * R} ${m}H${x2 - s * R}Q${x2} ${m} ${x2} ${m + R}V${to.y}`;
}
