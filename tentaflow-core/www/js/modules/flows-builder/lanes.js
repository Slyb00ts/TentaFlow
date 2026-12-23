// ===== File: flows-builder/lanes.js - the lanes of a process: their places, their order, who stands in them =====
//
// A lane keeps its place in the stored units of the drawing (`diagram.modelingShapes`);
// here it is read and written in the editor's units. Nothing is drawn here.

export const LANE_NAME = 34;
export const LANE_MIN = 70;
const LANE_NEW = 130;
const PAD = 24;

// Lanes share their borders, so it is the borders that are rounded, never the sizes.
const drawnBox = ({ x, y, width, height }, scale) => {
  const [left, top] = [Math.round(x * scale), Math.round(y * scale)];
  return { x: left, y: top, width: Math.round((x + width) * scale) - left, height: Math.round((y + height) * scale) - top };
};
const storedBox = (box, scale, original) => {
  const border = (at, was) => (was !== undefined && Math.round(was * scale) === at ? was : Math.round(at / scale));
  const x = border(box.x, original?.x);
  const y = border(box.y, original?.y);
  return { x, y, width: border(box.x + box.width, original && original.x + original.width) - x,
    height: border(box.y + box.height, original && original.y + original.height) - y };
};

/** Every lane that has a place, outer lanes before the lanes inside them. */
export function laneRows(body, scale) {
  const shapes = new Map((body.diagram.modelingShapes || []).map((shape) => [shape.elementId, shape]));
  const rows = [];
  const visit = (sets, depth) => {
    for (const set of sets || []) for (const lane of set.lanes) {
      const shape = shapes.get(lane.id);
      if (shape) rows.push({ lane, set, depth, shape, leaf: !(lane.childLaneSets || []).some((child) => child.lanes.length), ...drawnBox(shape, scale) });
      visit(lane.childLaneSets, depth + 1);
    }
  };
  visit(body.modeling?.laneSets, 0);
  return rows;
}

/** The pools of a collaboration drawn around the lanes. */
export const poolRows = (collaboration, scale) => (collaboration?.participants || []).flatMap((participant) => {
  const shape = collaboration.diagram.modelingShapes.find((entry) => entry.elementId === participant.id);
  return shape ? [{ participant, shape, ...drawnBox(shape, scale) }] : [];
});

/** A pool holds everything that belongs to its process. */
export function growPool(row, inner, scale) {
  const x = Math.min(row.x, inner.x);
  const y = Math.min(row.y, inner.y);
  place(row, { x, y, width: Math.max(row.x + row.width, inner.x + inner.width) - x, height: Math.max(row.y + row.height, inner.y + inner.height) - y }, scale);
}

/** The innermost lane under a point. */
export function laneAt(rows, x, y) {
  return rows.filter((row) => x >= row.x && x < row.x + row.width && y >= row.y && y < row.y + row.height).at(-1) ?? null;
}

const centre = (node) => [node.x + node.width / 2, node.y + node.height / 2];
const place = (row, rect, scale) => Object.assign(row.shape, storedBox({ x: row.x, y: row.y, width: row.width, height: row.height, ...rect }, scale, row.shape));

/** Lanes list the steps that stand in them; a step in no lane keeps the lane its author gave it. */
export function syncLaneSteps(body, nodes, scale) {
  const rows = laneRows(body, scale);
  if (!rows.length) return;
  const known = new Set(nodes.map((node) => node.id));
  const home = new Map(nodes.map((node) => [node.id, laneAt(rows, ...centre(node))]).filter(([, row]) => row));
  // An outer lane holds the steps of the lanes inside it only when its author listed them there.
  const holds = (lane, id) => lane.id === home.get(id).lane.id
    || (lane.childLaneSets || []).some((set) => set.lanes.some((child) => holds(child, id)));
  for (const { lane } of rows) {
    const kept = lane.flowNodeRefs.filter((id) => known.has(id) && (!home.has(id) || holds(lane, id)));
    const listed = new Set(kept);
    for (const [id, row] of home) if (row.lane.id === lane.id && !listed.has(id)) kept.push(id);
    lane.flowNodeRefs = kept;
  }
}

/** Lanes are as wide as the drawing needs, and as low as the lowest step. */
export function growLanes(body, nodes, scale, room) {
  const rows = laneRows(body, scale);
  if (!rows.length) return;
  const inside = nodes.filter((node) => laneAt(rows, rows[0].x + 1, centre(node)[1]));
  const right = Math.max(...rows.map((row) => row.x + row.width), ...inside.map((node) => node.x + node.width + room));
  const widest = Math.max(...rows.map((row) => row.x + row.width));
  if (right > widest) for (const row of rows) if (row.x + row.width === widest) place(row, { width: right - row.x }, scale);
  for (const row of laneRows(body, scale).filter((entry) => entry.leaf).reverse()) {
    const low = Math.max(...nodes.filter((node) => laneAt(rows, ...centre(node))?.lane.id === row.lane.id).map((node) => node.y + node.height + 8), 0);
    if (low > row.y + row.height) resizeLane(body, nodes, scale, row.lane.id, low - row.y);
  }
}

const shift = (nodes, from, by) => { for (const node of nodes) if (centre(node)[1] >= from) node.y += by; };

/** Changes the height of a lane; everything below it moves with its lower border. */
export function resizeLane(body, nodes, scale, id, height) {
  const rows = laneRows(body, scale);
  const row = rows.find((entry) => entry.lane.id === id);
  if (!row) return;
  const border = row.y + row.height;
  const lowest = Math.max(0, ...nodes.filter((node) => { const y = centre(node)[1]; return y >= row.y && y < border; }).map((node) => node.y + node.height + 8 - row.y));
  const next = Math.max(LANE_MIN, lowest, Math.round(height));
  const by = next - row.height;
  if (!by) return;
  shift(nodes, border, by);
  for (const other of rows) {
    if (other.y >= border) place(other, { y: other.y + by }, scale);
    else if (other.y + other.height >= border) place(other, { height: other.height + by }, scale);
  }
}

/** Adds a lane under the others; the first one is drawn around everything there is. */
export function addLane(body, nodes, scale, { id, shapeId, setId, name }) {
  body.modeling ??= { laneSets: [], dataObjects: [], dataObjectReferences: [], textAnnotations: [], associations: [], dataStoreReferences: [] };
  body.modeling.laneSets ??= [];
  body.diagram.modelingShapes ??= [];
  const rows = laneRows(body, scale).filter((row) => row.depth === 0);
  let rect;
  if (rows.length) {
    const last = rows.reduce((low, row) => (row.y + row.height > low.y + low.height ? row : low));
    rect = { x: last.x, y: last.y + last.height, width: last.width, height: LANE_NEW };
    shift(nodes, rect.y, LANE_NEW);
  } else {
    const left = Math.min(...nodes.map((node) => node.x), 60);
    const top = Math.min(...nodes.map((node) => node.y), 60);
    const right = Math.max(...nodes.map((node) => node.x + node.width), 560);
    const low = Math.max(...nodes.map((node) => node.y + node.height), top + LANE_NEW - 2 * PAD);
    rect = { x: left - LANE_NAME - PAD, y: top - PAD, width: right - left + LANE_NAME + 2 * PAD + 40, height: low - top + 2 * PAD + 18 };
  }
  if (!body.modeling.laneSets.length) body.modeling.laneSets.push({ id: setId, lanes: [] });
  body.modeling.laneSets[0].lanes.push({ id, name, flowNodeRefs: [], childLaneSets: [] });
  body.diagram.modelingShapes.push({ diId: shapeId, elementId: id, ...storedBox(rect, scale) });
}

export function renameLane(body, scale, id, name) {
  const row = laneRows(body, scale).find((entry) => entry.lane.id === id);
  if (row) row.lane.name = name;
}

const siblings = (rows, row) => rows.filter((entry) => entry.set === row.set).sort((a, b) => a.y - b.y);

/** Whether the lane has a neighbour above (-1) or below (1) in its own set. */
export function laneNeighbour(body, scale, id, by) {
  const rows = laneRows(body, scale);
  const row = rows.find((entry) => entry.lane.id === id);
  const list = row ? siblings(rows, row) : [];
  return row ? list[list.indexOf(row) + by] ?? null : null;
}

/** Swaps the lane with the one above or below, together with everything that stands in them. */
export function moveLane(body, nodes, scale, id, by) {
  const rows = laneRows(body, scale);
  const row = rows.find((entry) => entry.lane.id === id);
  const other = laneNeighbour(body, scale, id, by);
  if (!row || !other) return;
  const [upper, lower] = by < 0 ? [rows.find((entry) => entry.lane.id === other.lane.id), row] : [row, rows.find((entry) => entry.lane.id === other.lane.id)];
  const within = (y, lane) => y >= lane.y && y < lane.y + lane.height;
  for (const node of nodes) {
    const y = centre(node)[1];
    if (within(y, upper)) node.y += lower.height;
    else if (within(y, lower)) node.y -= upper.height;
  }
  for (const entry of rows) {
    if (entry.depth < row.depth) continue;
    if (within(entry.y, upper)) place(entry, { y: entry.y + lower.height }, scale);
    else if (within(entry.y, lower)) place(entry, { y: entry.y - upper.height }, scale);
  }
  const { lanes } = row.set;
  const a = lanes.indexOf(upper.lane);
  const b = lanes.indexOf(lower.lane);
  [lanes[a], lanes[b]] = [lanes[b], lanes[a]];
}

/** Removes a lane; its steps stay where they are, in the neighbour that takes over its place. */
export function removeLane(body, scale, id) {
  const rows = laneRows(body, scale);
  const row = rows.find((entry) => entry.lane.id === id);
  if (!row) return;
  const above = laneNeighbour(body, scale, id, -1);
  const below = above ? null : laneNeighbour(body, scale, id, 1);
  const gone = new Set();
  const collect = (lane) => { gone.add(lane.id); for (const set of lane.childLaneSets || []) set.lanes.forEach(collect); };
  collect(row.lane);
  row.set.lanes = row.set.lanes.filter((lane) => lane.id !== id);
  body.modeling.laneSets = body.modeling.laneSets.filter((set) => set.lanes.length);
  body.diagram.modelingShapes = body.diagram.modelingShapes.filter((shape) => !gone.has(shape.elementId));
  const heir = above ?? below;
  if (!heir) return;
  const taken = laneRows(body, scale).filter((entry) => entry.lane.id === heir.lane.id
    || (entry.depth > heir.depth && entry.y + entry.height === heir.y + heir.height && entry.x >= heir.x));
  if (above) for (const entry of taken) place(entry, { height: entry.height + row.height }, scale);
  else for (const entry of taken.filter((candidate) => candidate.y === below.y)) place(entry, { y: row.y, height: entry.height + row.height }, scale);
}
