// ============ File: tf-relation-graph.test.js - Check graph navigation, spatial picking and stable incremental layout ============

import test from 'node:test';
import assert from 'node:assert/strict';
import { GraphModel, rememberLayout } from './relation-graph/model.js';
import { GraphLayout } from './relation-graph/layout.js';

test('masked parallel links, BFS depth, picking and shortest paths use the same subgraph', () => {
  const nodes = ['a', 'b', 'c', 'd'].map((id, i) => ({ id, x: i * 120, y: 0 }));
  const edges = [
    ['a', 'b', 'wiki-link', 0.1],
    ['b', 'a', 'wiki-link', 0.8],
    ['b', 'c', 'wiki-link', 0.7],
    ['a', 'c', 'bridge', 1],
    ['c', 'd', 'wiki-link', 0.9],
  ].map(([sourceId, targetId, edgeType, weight], i) => ({ id: String(i), sourceId, targetId, edgeType, weight }));
  const g = new GraphModel(nodes, edges, 4, 'manual');
  const filter = { centerId: 'a', depth: 2, minWeight: 0.5, edgeTypes: ['wiki-link'] };
  g.filter(filter);
  assert.deepEqual(g.shortestPath('a', 'c'), { nodes: [0, 1, 2], edges: [1, 2] });
  assert.equal(g.shortestPath('a', 'd'), null);
  assert.equal(g.pickNode(360, 0, 1), -1);
  assert.equal(g.pickEdge(60, 2, 1), 1);
  assert.equal(g.pickEdge(300, 2, 1), -1);
  g.positions[2] = -420;
  g.updateGrid();
  assert.equal(g.pickNode(-420, 6, 0.5), 1);
  assert.equal(g.pickNode(120, 0, 0.5), -1);
  g.filter({ ...filter, minWeight: 0.85 });
  assert.equal(g.nodeCount, 1);
  assert.equal(g.edgeCount, 0);
  assert.equal(g.shortestPath('a', 'c'), null);
});

test('Barnes-Hut separates coincident bodies and reopens only unplaced nodes within the same scope', () => {
  const nodes = Array.from({ length: 64 }, (_, i) => ({ id: String(i), stableKey: 'key' + i }));
  const g = new GraphModel(nodes, [], 64, 'force_directed');
  g.positions.fill(0);
  g.pinned[0] = 1;
  const first = new GraphLayout(g);
  first.step();
  assert.equal(first.tree.mass[0], nodes.length);
  while (first.step()) assert.ok(first.tick < 200);
  assert.ok(g.positions.every(Number.isFinite));
  assert.deepEqual(Array.from(g.positions.slice(0, 2)), [0, 0]);
  assert.ok(Math.hypot(g.positions[2], g.positions[3]) > 1);
  g.warm.fill(0);
  rememberLayout('one', g);
  const updated = [
    { id: '0', stableKey: 'key1' },
    { id: '1', stableKey: 'new' },
    { id: '2', stableKey: 'key0' },
  ];
  const same = new GraphModel(updated, [], 3, 'force_directed', null, 'one');
  const other = new GraphModel(updated, [], 3, 'force_directed', null, 'two');
  assert.deepEqual([...same.pinned], [0, 0, 1]);
  assert.deepEqual([...same.warm], [0, 1, 0]);
  assert.deepEqual([...other.pinned], [0, 0, 0]);
  assert.deepEqual([...other.warm], [1, 1, 1]);
  const next = new GraphLayout(same);
  next.step();
  assert.deepEqual(same.positions.slice(0, 2), g.positions.slice(2, 4));
  assert.deepEqual(same.positions.slice(4), g.positions.slice(0, 2));
});
