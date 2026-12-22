// ============ File: view-client.js - Scoped knowledge data delivered directly to first-party views ============

const views = new Map();
let transport;
let codec;

function endView(view, frame) {
  views.delete(view.handle);
  view.batch = null;
  view.emit(frame);
}

function rejectView(view) {
  endView(view, { kind: 'error', code: 'invalid' });
  send(view.handle, false);
}

function receive(view, frame) {
  if (frame.kind === 'clear' || frame.kind === 'error') {
    endView(view, frame);
    return;
  }
  if (view.batch && (frame.start || frame.kind !== view.batch.kind)) {
    throw new Error('interrupted knowledge snapshot');
  }
  if (frame.kind === 'hits' || frame.kind === 'graph') {
    if (view.source && view.source !== frame.kind) throw new Error('changed knowledge view kind');
    view.source = frame.kind;
  }
  if (frame.kind !== 'graph' && frame.kind !== 'patch') {
    view.emit(frame);
    return;
  }
  // Apply the entire change at a frame boundary. In particular a graph page
  // may refer to a node in a later page of the same snapshot.
  if (frame.start) {
    view.batch = {
      kind: frame.kind, scope: frame.scope, centerId: frame.centerId, depth: frame.depth,
      nodes: [], edges: [], removeNodes: [], removeEdges: [],
    };
  }
  const batch = view.batch;
  if (!batch || batch.kind !== frame.kind) throw new Error('incomplete knowledge view');
  for (const node of frame.nodes) batch.nodes.push(node);
  const links = frame.links;
  for (let i = 0; i < links.ids.length; i++) {
    const edgeType = links.kinds[i];
    batch.edges.push({
      id: String(links.ids[i]), sourceId: String(links.sources[i]), targetId: String(links.targets[i]),
      edgeType, weight: links.weights[i] / 100, dashed: edgeType === 'similarity',
    });
  }
  for (const id of frame.removeNodes) batch.removeNodes.push(String(id));
  for (const id of frame.removeEdges) batch.removeEdges.push(String(id));
  if (batch.nodes.length > 50000 || batch.edges.length > 250000) throw new Error('graph limit');
  if (frame.done) {
    view.batch = null;
    view.emit(batch);
  }
}

function send(handle, open) {
  if (!transport?.isOpen()) return false;
  transport.send(codec.encodeKnowledgeSubscription(handle, open));
  return true;
}

export function startKnowledgeClient(wasm, client, makeTransport) {
  if (!transport) {
    codec = wasm;
    transport = makeTransport(wasm, 'KnowledgeEnvelope');
    transport.onLifecycle(() => {
      for (const view of [...views.values()]) endView(view, { kind: 'clear' });
    });
    transport.onFrame((bytes) => {
      let frame;
      try {
        frame = codec.decodeKnowledgeFrame(bytes);
      } catch {
        for (const view of [...views.values()]) rejectView(view);
        return;
      }
      const view = views.get(frame.handle);
      if (!view) return;
      try {
        receive(view, frame);
      } catch {
        rejectView(view);
      }
    });
  }
  transport.attach(client);
}

export function subscribeKnowledgeView(handle, emit) {
  if (typeof handle !== 'string' || !/^[0-9a-f]{32}$/.test(handle)) {
    throw new TypeError('invalid knowledge view handle');
  }
  const prior = views.get(handle);
  if (prior) endView(prior, { kind: 'clear' });
  const view = { handle, emit, source: null, batch: null };
  views.set(handle, view);
  // A keyed remount in a single turn should not start a second request.
  queueMicrotask(() => {
    if (views.get(handle) !== view) return;
    if (!send(handle, true)) endView(view, { kind: 'error', code: 'offline' });
  });
  return () => {
    if (views.get(handle) !== view) return;
    views.delete(handle);
    view.batch = null;
    queueMicrotask(() => {
      if (!views.has(handle)) send(handle, false);
    });
  };
}
