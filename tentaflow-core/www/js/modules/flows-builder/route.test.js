// ===== File: flows-builder/route.test.js - arrows between steps that stand close together =====
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { layoutDiagram } from './route.js';

const WIDTH = 168;

// Four blocks of a flow in one row, `gap` apart, each joined to the next one's entry higher up.
function row(gap) {
  const boxes = [160, 90, 90, 176].map((h, i) => ({ id: `n${i}`, x: i * (WIDTH + gap), y: 0, w: WIDTH, h }));
  const edges = [0, 1, 2].map((i) => ({ id: `e${i}`, from: `n${i}`, to: `n${i + 1}`, label: '',
    a: [{ x: boxes[i].x + WIDTH, y: 66, d: 'r' }], z: [{ x: boxes[i + 1].x, y: 29, d: 'l' }] }));
  // The drawing reaches past the blocks, so there is a way around them to be taken by mistake.
  const { routes } = layoutDiagram({ boxes, edges, x0: -60, y0: -60, x1: 4 * (WIDTH + gap) + 60, y1: 240 });
  return edges.map((edge) => ({ edge, points: routes[edge.id] }));
}

test('an arrow between two steps standing close together stays between them', () => {
  for (const gap of [62, 28, 26, 18, 8, 2, 0, -2]) {
    for (const { edge, points } of row(gap)) {
      const [from, to] = [edge.a[0], edge.z[0]];
      const [left, right] = [Math.min(from.x, to.x), Math.max(from.x, to.x)];
      assert.deepEqual(points[0], [from.x, from.y], `gap ${gap}`);
      assert.deepEqual(points.at(-1), [to.x, to.y], `gap ${gap}`);
      for (const [x, y] of points) assert.ok(x >= left && x <= right && y >= 29 && y <= 66, `gap ${gap}: ${JSON.stringify(points)}`);
    }
  }
});

test('an arrow into a step close by enters it from the front', () => {
  for (const gap of [26, 18, 8]) {
    for (const { edge, points } of row(gap)) {
      const [before, last] = points.slice(-2);
      assert.equal(before[1], last[1], `gap ${gap}`);
      assert.ok(before[0] < edge.z[0].x, `gap ${gap}`);
    }
  }
});

test('a step pushed against another keeps an arrow that can be drawn', () => {
  const box = (id, x) => ({ id, x, y: 0, w: WIDTH, h: 74 });
  for (const x of [WIDTH - 10, WIDTH, WIDTH + 1]) {
    const { routes } = layoutDiagram({ boxes: [box('a', 0), box('b', x)], x0: -200, y0: -200, x1: 600, y1: 400,
      edges: [{ id: 'e', from: 'a', to: 'b', a: [{ x: WIDTH, y: 30, d: 'r' }], z: [{ x, y: 30, d: 'l' }], label: '' }] });
    assert.ok(routes.e.length >= 2, `${x}: ${JSON.stringify(routes.e)}`);
    assert.deepEqual([routes.e[0], routes.e.at(-1)], [[WIDTH, 30], [x, 30]]);
  }
});
