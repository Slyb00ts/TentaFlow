// =============================================================================
// File: components/org-chart/picture.js
// Description: The chart as a file: a plain SVG that needs no style sheet, so
//   it opens in a text editor, in slides and in a print window alike. The same
//   layout as on the screen, always with everybody on the cards.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { edgePath, fitText, headHeight, layoutChart, NAME_SIZE, nameLines, textWidth, UNIT_COLORS, unitColors } from '/js/components/org-chart/layout.js';
import { toneOf } from '/js/modules/org-structure/structure.js';
import { initials } from '/js/modules/org-structure/structure.js';

// The proportions of a landscape page: the top level breaks into as many rows as fill it best.
const PAGE = { width: 1600, height: 1130 };
const MARGIN = 24;
const FOOT = 30;
const MARKS = { added: '#22c55e', changed: '#60a5fa', error: '#ef4444' };

const THEMES = {
  light: { bg: '#ffffff', card: '#ffffff', line: '#c3c8dc', text: '#141833', sub: '#5b6285' },
  dark: { bg: '#050818', card: '#141836', line: '#2f3668', text: '#e8ebf5', sub: '#a0a8c8' },
};

// Nobody zooms a file, so its letters never grow.
const LETTERS = 1;

const cut = (text, width, size, weight) => escapeHtml(fitText(text, width, size, weight));

function layoutForPage(structure, mode) {
  const none = new Set();
  const options = {
    mode, horizontal: false, level: 2, edit: false, focus: null, inline: null, collapsed: none, peek: none, letters: LETTERS, expanded: new Set(structure.units.keys()),
  };
  let best = null;
  for (let rows = 1; rows <= 5; rows += 1) {
    const layout = layoutChart(structure, { ...options, rows });
    const scale = Math.min(PAGE.width / layout.width, PAGE.height / layout.height);
    if (!best || scale > best.scale * 1.06) best = { layout, scale };
  }
  return best.layout;
}

/**
 * @param {import("/js/modules/org-structure/structure.js").Structure} structure
 * @param {object} options `mode` ('units' | 'people'), `names` (false leaves only the positions), `theme`
 *   ('light' | 'dark'), `footer`, `marks` (a card id to 'added' | 'changed' | 'error'), and the words `vacancy` and `people(count)`
 * @returns {{ svg: string, width: number, height: number }}
 */
export function chartPicture(structure, { mode, names = true, theme = 'light', footer = '', marks = new Map(), vacancy, people }) {
  const layout = layoutForPage(structure, mode);
  const colors = unitColors(structure);
  const c = THEMES[theme];
  const text = (x, y, size, value, { fill = c.text, weight = 400, end = false, middle = false } = {}) => (
    `<text x="${x}" y="${y}" font-size="${size}" fill="${fill}" font-weight="${weight}"${end ? ' text-anchor="end"' : middle ? ' text-anchor="middle"' : ''}>${value}</text>`
  );

  const person = (x, y, width, positionId, big) => {
    const p = structure.position(positionId);
    const holder = structure.holder(positionId);
    const radius = big ? 14 : 9;
    const cx = x + 12 + radius;
    const tone = holder && !holder.key.startsWith('external:') ? UNIT_COLORS[toneOf(holder.name) - 1] : c.sub;
    let out = holder
      ? `<circle cx="${cx}" cy="${y + (big ? 20 : 14)}" r="${radius}" fill="${tone}" fill-opacity=".22" stroke="${tone}"/>`
      : `<circle cx="${cx}" cy="${y + (big ? 20 : 14)}" r="${radius}" fill="none" stroke="${c.sub}" stroke-dasharray="3 2"/>`;
    if (holder && names) out += text(cx, y + (big ? 24 : 17), big ? 10 : 7, escapeHtml(initials(holder.name)), { weight: 700, middle: true });
    const left = x + 20 + radius * 2;
    const room = x + width - 10 - left;
    const [size, weight] = big ? [12.5, 700] : [11, 600];
    if (!names) return out + text(left, y + (big ? 24 : 18), size, cut(p.name, room, size, weight), { weight });
    const name = holder?.name ?? vacancy;
    out += text(left, y + 18, size, cut(name, room, size, weight), { weight });
    return out + (big
      ? text(left, y + 32, 10, cut(p.name, room, 10, 400), { fill: c.sub })
      : text(x + width - 10, y + 18, 8.5, cut(p.name, room - textWidth(name, weight) * size - 10, 8.5, 400), { fill: c.sub, end: true }));
  };

  let out = layout.edges.map((edge) => `<path d="${edgePath(edge)}" fill="none" stroke="${c.line}" stroke-width="1.5"/>`).join('');
  for (const n of layout.nodes) {
    const unitId = n.kind === 'unit' ? n.id : structure.position(n.id).unitId;
    const unit = structure.unit(unitId);
    out += `<rect x="${n.x}" y="${n.y}" width="${n.w}" height="${n.h}" rx="10" fill="${c.card}" stroke="${c.line}"/>`
      + `<rect x="${n.x}" y="${n.y + 8}" width="4" height="${n.h - 16}" rx="2" fill="${colors.get(unitId)}"/>`;
    if (marks.has(n.id)) out += `<circle cx="${n.x + n.w}" cy="${n.y}" r="6" fill="${MARKS[marks.get(n.id)]}" stroke="${c.card}" stroke-width="2"/>`;
    if (n.kind === 'position') {
      out += person(n.x, n.y + 7, n.w, n.id, true);
      continue;
    }
    const name = nameLines(unit.name, NAME_SIZE);
    const middle = n.y + (headHeight(unit, LETTERS) + 22) / 2;
    out += text(n.x + 14, n.y + 18, 9, escapeHtml(structure.types.get(unit.typeId)?.name ?? ''), { fill: c.sub })
      + text(n.x + n.w - 10, n.y + 18, 9, escapeHtml(people(structure.peopleIn(unitId).size)), { fill: c.sub, end: true })
      + name.map((line, i) => text(n.x + 14, middle + (i - (name.length - 1) / 2) * 15, NAME_SIZE, escapeHtml(line), { weight: 800 })).join('');
    let y = n.y + headHeight(unit, LETTERS) - 2;
    for (const row of structure.rows(unitId)) {
      const big = row.tag === 'head';
      out += person(n.x, y, n.w, row.id, big);
      y += big ? 44 : 28;
    }
  }

  const width = layout.width + MARGIN * 2;
  const height = layout.height + MARGIN * 2 + (footer ? FOOT : 0);
  return {
    width,
    height,
    svg: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${-MARGIN} ${-MARGIN} ${width} ${height}" width="${width}" height="${height}" font-family="Manrope, Arial, sans-serif">`
      + `<rect x="${-MARGIN}" y="${-MARGIN}" width="${width}" height="${height}" fill="${c.bg}"/>${out}`
      + `${footer ? text(0, layout.height + 36, 11, escapeHtml(footer), { fill: c.sub }) : ''}</svg>`,
  };
}
