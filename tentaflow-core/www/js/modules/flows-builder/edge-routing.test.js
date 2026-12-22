// ============ File: edge-routing.test.js - no cable runs behind a foreign block or a loop label ============

import assert from 'node:assert/strict';
import test from 'node:test';

import { segmentHitsRect } from './label-layout.js';
import { routeCables } from './edge-routing.js';

const block = (id, left, top, height = 120) => ({ id, left, top, right: left + 280, bottom: top + height });
const out = (rect, port = 'full') => ({ node: rect.id, port, x: rect.right, y: rect.top + 52 });
const into = (rect) => ({ node: rect.id, port: 'in', x: rect.left, y: rect.top + 52 });

for (const gap of [80, 24]) {
  test(`cables go round blocks and labels standing ${gap} px apart`, () => {
    const step = 280 + gap;
    const row = [0, 1, 2, 3].map((i) => block(`row${i}`, i * step, 0));
    const below = block('below', 0, 120 + gap + 40);
    const label = { left: step - 14, top: -38, right: step + 440, bottom: -14 };
    const obstacles = [...row, below, label];
    const frames = [{ left: step - 28, top: -46, right: step * 2 + 308, bottom: 148 }];
    const cables = [
      { id: 'next', from: out(row[0]), to: into(row[1]) },
      { id: 'skip', from: out(row[0]), to: into(row[3]) },
      { id: 'loop', kind: 'loop_back', from: out(row[2]), to: into(row[1]) },
      { id: 'wrap', from: out(row[3]), to: into(below) },
    ];
    const routes = routeCables({ obstacles, frames, cables });

    assert.equal(routes.get('next').points, null, 'neighbours stay joined by a curve');
    for (const id of ['skip', 'loop', 'wrap']) {
      const { points } = routes.get(id);
      const { from, to } = cables.find((cable) => cable.id === id);
      assert.deepEqual([points[0].x, points[0].y, points.at(-1).x, points.at(-1).y], [from.x, from.y, to.x, to.y]);
      for (let i = 1; i < points.length; i += 1) {
        for (const rect of obstacles) {
          const inner = { left: rect.left + 1, top: rect.top + 1, right: rect.right - 1, bottom: rect.bottom - 1 };
          assert.ok(!segmentHitsRect(points[i - 1].x, points[i - 1].y, points[i].x, points[i].y, inner), `${id} runs behind ${rect.id ?? 'the label'}`);
        }
      }
    }
  });
}
