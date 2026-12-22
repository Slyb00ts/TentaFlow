// ============ File: layout-worker.js - Schedule force iterations and recycle transferred position buffers ============

import { GraphLayout } from './layout.js';

let layout;
let reducedMotion = false;
let timer = 0;
let spare;

function run() {
  const started = performance.now();
  let active;
  do {
    active = layout.step();
  } while (active && performance.now() - started < (reducedMotion ? 30 : 6));

  // If the UI is still painting its previous update skip this frame. Only
  // the final state must reach it even when the previous buffer is in flight.
  if (!active || (!reducedMotion && spare)) {
    const positions = spare ?? new Float32Array(layout.positions.length);
    positions.set(layout.positions);
    self.postMessage({ positions, done: !active }, [positions.buffer]);
    spare = null;
  }
  timer = active ? setTimeout(run, reducedMotion ? 0 : Math.max(0, started + 16 - performance.now())) : 0;
}

self.onmessage = ({ data }) => {
  if (data.type === 'start') {
    layout = new GraphLayout(data);
    reducedMotion = data.reducedMotion;
    spare = new Float32Array(layout.positions.length);
    timer = setTimeout(run, 0);
  } else if (data.type === 'recycle') {
    spare = data.positions;
  } else if (data.type === 'pin') {
    const i = data.index;
    layout.positions.set([data.x, data.y], i * 2);
    layout.velocity.fill(0, i * 2, i * 2 + 2);
    layout.pinned[i] = Number(data.pinned);
    if (!data.pinned) {
      layout.active[i] = 1;
      layout.tick = 0;
      if (!timer) timer = setTimeout(run, 0);
    }
  }
};
