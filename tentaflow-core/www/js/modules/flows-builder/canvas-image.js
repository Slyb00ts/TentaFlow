// ===== File: flows-builder/canvas-image.js - the diagram as an SVG picture that opens anywhere: no stylesheet, no sprite =====

import { escapeHtml } from '/js/utils.js';
import { isGateway, isProcessCard } from './cards.js';
import { LABEL_HEIGHT, routePath, wrapText } from './route.js';

const FRAME = 16;
const LINES_INSIDE = 3;

/** Draws what `canvas` shows, in the colors of the theme it is seen in. */
export function diagramSvg(canvas) {
  const css = getComputedStyle(document.documentElement);
  const color = (name) => css.getPropertyValue(name).trim();
  const [ink, soft, line, card, back] = ['--tf-text', '--tf-text-2', '--tf-text-3', '--tf-bg-card', '--tf-bg'].map(color);
  const text = (x, y, value, { fill = ink, anchor = 'middle' } = {}) => `<text x="${x}" y="${y}" fill="${fill}" font-size="11" font-weight="600" text-anchor="${anchor}">${escapeHtml(value)}</text>`;
  const { routes, labels, labelText, caps, capLines, lanes, pools, loops } = canvas._layout;
  const boxOf = (area) => ({ x: area.x, y: area.y, w: area.width ?? area.w, h: area.height ?? area.h });
  const area = (entry, name, extra = '') => {
    const { x, y, w, h } = boxOf(entry);
    return `<rect x="${x}" y="${y}" width="${w}" height="${h}" fill="none" stroke="${line}"${extra}/>${name ? `<g transform="translate(${x + 20} ${y + h / 2}) rotate(-90)">${text(0, 0, name, { fill: soft })}</g>` : ''}`;
  };
  const back2 = [...pools.map((pool) => area(pool, lanes.length ? '' : pool.participant.name ?? '')), ...lanes.map((lane) => area(lane, lane.lane.name ?? '')),
    ...loops.map((loop) => area(loop, '', ' rx="12" stroke-dasharray="6 4"'))];
  const arrows = canvas.edges.filter((edge) => routes[edge.id]).map((edge) => {
    const label = labels[edge.id];
    return `<path d="${routePath(routes[edge.id])}" fill="none" stroke="${line}" stroke-width="1.4" marker-end="url(#a)"/>${label ? text(label.x, label.y + 10.5, labelText.get(edge.id), { fill: soft, anchor: 'start' }) : ''}`;
  });
  const steps = canvas.stepBoxes().map(({ id, x, y, w, h }) => {
    const node = canvas.node(id);
    const [cx, cy] = [x + w / 2, y + h / 2];
    if (canvas.mode !== 'bpmn' || isProcessCard(node.type)) {
      const lines = wrapText(canvas.nameOf(node), w - 16).slice(0, LINES_INSIDE);
      return `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="9" fill="${card}" stroke="${line}"/>${lines.map((value, index) => text(cx, cy + 4 + (index - (lines.length - 1) / 2) * LABEL_HEIGHT, value)).join('')}`;
    }
    const shape = isGateway(node.type) ? `<path d="M${cx} ${y}L${x + w} ${cy}L${cx} ${y + h}L${x} ${cy}z" fill="${card}" stroke="${line}"/>` : `<circle cx="${cx}" cy="${cy}" r="${w / 2}" fill="${card}" stroke="${line}"/>`;
    const cap = caps[id];
    if (!cap) return shape;
    const [at, anchor] = cap.al === 'l' ? [cap.x, 'start'] : cap.al === 'r' ? [cap.x + cap.w, 'end'] : [cap.x + cap.w / 2, 'middle'];
    return shape + capLines.get(id).map((value, index) => text(at, cap.y + 10 + index * LABEL_HEIGHT, value, { anchor })).join('');
  });
  const { x, y, w, h } = canvas.bounds() ?? { x: 0, y: 0, w: 1, h: 1 };
  const [left, top, width, height] = [x - FRAME, y - FRAME, w + 2 * FRAME, h + 2 * FRAME];
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="${left} ${top} ${width} ${height}" font-family="Manrope, sans-serif"><defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 1L9 5L0 9z" fill="${line}"/></marker></defs><rect x="${left}" y="${top}" width="${width}" height="${height}" fill="${back}"/>${back2.join('')}${arrows.join('')}${steps.join('')}</svg>`;
}
