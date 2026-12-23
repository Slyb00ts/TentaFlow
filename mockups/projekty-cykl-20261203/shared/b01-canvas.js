// ===== File: b01-canvas.js - B01 process diagram: lanes, steps, arrows routed around the steps, drag, connect, zoom (window.B1C) =====
(function () {
  'use strict';
  const PJ = window.PJ, B = window.BPM, esc = PJ.esc, icon = PJ.icon, C = window.B1C = { view: { x: 20, y: 20, z: 1 } }, B1T = window.B1T;
  const LANE = 34, GRID = 10; let U, host, stage, world, svg, laneBox, width = 0;
  C.use = u => { U = u; };
  const p = () => U.P(), size = n => kit().size(n), cx = n => n.x + size(n)[0] / 2, cy = n => n.y + size(n)[1] / 2;
  const height = q => kit().lanes ? q.lanes.reduce((s, l) => s + l.h, 0) : Math.max(200, ...B.nodes(q).map(n => n.y + size(n)[1] + 40)), snap = v => Math.round(v / GRID) * GRID;
  C.laneAt = y => { let t = 0; for (const l of p().lanes) { t += l.h; if (y < t) return l; } return p().lanes[p().lanes.length - 1]; };
  C.size = n => size(n);
  C.bounds = () => ({ w: width, h: height(p()) });

  C.mount = function (el) {
    host = el;
    el.innerHTML = `<div class="b1-stage" tabindex="0" role="application" aria-label="Diagram procesu"><div class="b1-world"><div data-lanes></div><svg class="b1-lines" aria-hidden="true"><defs><marker id="b1-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 1 L9 5 L0 9z"/></marker></defs><g></g></svg><div data-nodes></div></div></div>` +
      `<div class="b1-zoom"><button class="pj-icon-btn is-sm" type="button" data-a="zoomout" aria-label="Pomniejsz">${icon('minus')}</button><button class="btn btn-ghost btn-sm" type="button" data-a="zoom100" data-zoom data-tip="Skala 100%"></button><button class="pj-icon-btn is-sm" type="button" data-a="zoomin" aria-label="Powiększ">${icon('plus')}</button><i></i><button class="pj-icon-btn is-sm" type="button" data-a="fit" aria-label="Pokaż całość" data-tip="Pokaż całość">${icon('maximize')}</button><button class="pj-icon-btn is-sm" type="button" data-a="mini" aria-label="Mapa" aria-pressed="false" data-tip="Mapa całego diagramu">${icon('layout-columns')}</button></div><div class="b1-mini" hidden aria-hidden="true"><svg></svg></div>`;
    stage = el.querySelector('.b1-stage'); world = el.querySelector('.b1-world'); svg = el.querySelector('.b1-lines g'); laneBox = el.querySelector('[data-lanes]');
    bind(); C.render();
  };

  // ----- Arrows and names: B1T works out where they go; the same places are used on the screen and in the saved picture -----
  // A kit says what a kind of diagram looks like: size(n), ports(e), html(n), caption(n), label(e), back() and lanes. U.kit is the flow
  // editor's; without it these are the steps of a process.
  let lay = { routes: {}, caps: {}, labels: {} }, sig = '';
  const kit = () => U.kit || KIT, STEP = n => B.CARDS.indexOf(n.type) >= 0;
  function sides(n, into, other) {
    const [w, h] = size(n), mx = cx(n), my = cy(n), P = (x, y, d, c) => ({ x, y, d, c });
    if (n.type === 'bound') return n.side === 't' ? [P(mx, n.y, 't', 0)] : [P(mx, n.y + h, 'b', 0)];
    const main = into ? 'l' : 'r', o = [], far = B.isGate(n) ? 260 : 24, off = STEP(n) ? [16, 28, 0] : B.isGate(n) ? [9, 9, 9] : [8, 8, 2], k = d => d === main ? 0 : 16;
    [[0, 0], [off[0], far], [-off[0], far]].forEach(([v, c]) => { const q = v ? off[2] : 0; o.push(P(n.x + w - q, my + v, 'r', k('r') + c), P(n.x + q, my + v, 'l', k('l') + c)); });
    [[0, 0], [off[1], far], [-off[1], far]].forEach(([v, c]) => { const q = v ? off[2] : 0; o.push(P(mx + v, n.y + q, 't', k('t') + c), P(mx + v, n.y + h - q, 'b', k('b') + c)); });
    // straight opposite the middle of the other step, where a side is long enough
    if (STEP(n) && other) { const X = cx(other), Y = cy(other); if (Math.abs(X - mx) > 1 && X > n.x + 16 && X < n.x + w - 16) o.push(P(X, n.y, 't', k('t') + 14), P(X, n.y + h, 'b', k('b') + 14)); if (Math.abs(Y - my) > 1 && Y > n.y + 12 && Y < n.y + h - 12) o.push(P(n.x + w, Y, 'r', k('r') + 14), P(n.x, Y, 'l', k('l') + 14)); }
    return o;
  }
  const KIT = {
    size: n => B.SIZE[n.type], lanes: true, ports: e => ({ a: sides(p().nodes[e.from], false, p().nodes[e.to]), z: sides(p().nodes[e.to], true, p().nodes[e.from]) }),
    caption: n => STEP(n) || !n.name ? null : { text: n.name, max: n.type === 'bound' ? 92 : 104 },
    label: e => { const q = p(), g = q.nodes[e.from]; return e.name || (e.def && (g.type === 'xor' || g.type === 'or') && B.outE(q, g.id).length > 1 ? 'w innym razie' : ''); },
    html: stepHtml, room: 70
  };
  const boxes = () => B.nodes(p()).map(n => ({ id: n.id, x: n.x, y: n.y, w: size(n)[0], h: size(n)[1], host: n.type === 'bound' ? n.host : undefined, slide: !U.kit && STEP(n) }));
  function routeAll(only) {
    const q = p(), k = kit(), bs = boxes(), es = B.edges(q).filter(e => q.nodes[e.from] && q.nodes[e.to]).map(e => Object.assign({ id: e.id, from: e.from, to: e.to, label: k.label(e) }, k.ports(e)));
    const caps = B.nodes(q).map(n => { const c = k.caption && k.caption(n); if (!c) return null; const l = B1T.wrap(c.text, c.max); return { id: n.id, lines: l, w: Math.max(...l.map(t => B1T.width(t))), h: l.length * 13 }; }).filter(Boolean);
    const now = JSON.stringify([bs, es, caps, q.lanes.map(l => l.h), B1T.ready]); if (now === sig) return; sig = only ? '' : now;
    let y = 0; const lines = k.lanes ? q.lanes.map(l => { y += l.h; return y; }) : [], keep = {}; if (only) es.forEach(e => { const mine = id => id === only || (q.nodes[id].type === 'bound' && q.nodes[id].host === only); if (!mine(e.from) && !mine(e.to) && lay.routes[e.id]) keep[e.id] = lay.routes[e.id]; });
    lay = B1T.layout({ marks: k.marks ? k.marks() : [], boxes: bs, edges: es, caps, lines: lines.slice(0, -1), x0: k.lanes ? LANE + 4 : -4000, x1: Math.max(...bs.map(o => o.x + o.w)) + 60, y1: k.lanes ? y - 5 : Math.max(...bs.map(o => o.y + o.h)) + 60, keep, quick: !!only });
    lay.lines = {}; caps.forEach(c => { lay.lines[c.id] = c.lines; });
  }
  C.layout = () => ({ lay, boxes: boxes() });
  document.fonts && document.fonts.ready.then(() => { B1T.ready = true; if (U && stage) C.render(); });

  // ----- Drawing -----
  const plusHtml = n => U.edit && !U.run && !B.noOut(n) && U.sel && U.sel.id === n.id ? `<button class="b1-plus" type="button" data-a="addafter" data-v="${n.id}" aria-label="Dodaj następny krok" data-tip="Kliknij: następny krok. Przeciągnij: połącz">${icon('plus')}</button>` : '';
  C.plusHtml = plusHtml;
  function capHtml(n) { const c = lay.caps[n.id]; return c ? `<b class="b1-cap is-${c.al}" style="left:${c.x - n.x}px;top:${c.y - n.y}px;width:${c.w}px">${lay.lines[n.id].map(esc).join('<br>')}</b>` : ''; }
  function stepHtml(n, sel) {
    const st = U.state(n), kind = B.kindOf(n), [w, h] = size(n), cls = `b1-node is-${n.type}${STEP(n) ? ' is-card' : ''}${B.isGate(n) ? ' is-gate' : ''}${n.type === 'end' && n.kind ? ' is-hard' : ''}${n.type === 'throw' || n.type === 'goto' ? ' is-out' : ''}${n.type === 'bound' && !n.stop ? ' is-soft' : ''}${sel ? ' is-sel' : ''}${st.cls ? ' ' + st.cls : ''}`, at = `data-node="${n.id}" style="transform:translate(${n.x}px,${n.y}px);width:${w}px;height:${h}px"`;
    const low = STEP(n) && B.nodes(p()).some(o => o.type === 'bound' && o.host === n.id && o.side === 't') ? ' is-low' : '', flag = st.bad ? `<i class="b1-flag${st.bad === 'warn' ? ' is-warn' : ''}${low}">${icon('alert')}</i>` : st.token ? `<i class="b1-token${low}">${st.token}</i>` : '', plus = plusHtml(n), a = n.adv || {}, rep = a.rep ? `<i class="b1-rep" data-tip="Powtarza się">${icon('refresh')}</i>` : '';
    if (STEP(n)) return `<div class="${cls}" ${at} role="button" aria-label="${esc(kind[0] + ': ' + n.name)}"><span class="b1-ico">${icon(st.icon || kind[1])}</span><b>${esc(n.name || kind[0])}</b><span class="b1-sub">${rep}${/^</.test(st.sub || '<') ? st.sub || '' : `<span>${st.sub}</span>`}</span>${flag}${plus}</div>`;
    return `<div class="${cls}" ${at} role="button" aria-label="${esc(kind[0] + ': ' + n.name)}"><span class="b1-shape"></span>${icon(st.icon || kind[1])}${capHtml(n)}${flag}${plus}</div>`;
  }
  function draw() {
    const q = p(), k = kit(); width = Math.max(560, ...B.nodes(q).map(n => n.x + size(n)[0] + (k.room || 70)), ...Object.keys(lay.caps).map(i => lay.caps[i].x + lay.caps[i].w + 20)); let y = 0;
    laneBox.innerHTML = !k.lanes ? k.back ? k.back() : '' : q.lanes.map(l => { const s = `<div class="b1-lane" data-lane="${l.id}" style="top:${y}px;height:${l.h}px;width:${width}px"><button class="b1-lname" type="button" data-a="lanemenu" data-v="${l.id}"${U.edit ? '' : ' disabled'} aria-label="Tor: ${esc(l.name)}"><span style="max-width:${l.h - 10}px">${esc(l.name)}</span></button>${U.edit ? `<i class="b1-lsize" data-lsize="${l.id}"></i>` : ''}</div>`; y += l.h; return s; }).join('');
    // an event sits over the edge of its step, so it is drawn after it
    world.querySelector('[data-nodes]').innerHTML = B.nodes(q).sort((a, b) => (a.type === 'bound') - (b.type === 'bound')).map(n => k.html(n, !!U.sel && U.sel.id === n.id)).join(''); lines();
  }
  // the arrowhead stops before the ring of a port
  const short = (pts, by) => { const n = pts.length - 1, a = pts[n - 1], b = pts[n]; return pts.slice(0, n).concat([[b[0] - Math.sign(b[0] - a[0]) * by, b[1] - Math.sign(b[1] - a[1]) * by]]); };
  function lines() {
    const q = p(), k = kit();
    stage.classList.toggle('is-run', !!U.run); svg.innerHTML = B.edges(q).filter(e => lay.routes[e.id]).map(e => { const d = B1T.path(k.gap && k.gap(e) ? short(lay.routes[e.id], k.gap(e)) : lay.routes[e.id]), l = lay.labels[e.id]; return `<g class="b1-edge${k.cls ? ' ' + k.cls(e) : ''}${U.sel && U.sel.id === e.id ? ' is-sel' : ''}${U.lit && U.lit[e.id] ? ' is-lit' : ''}" data-edge="${e.id}"><path class="hit" d="${d}"/><path class="line" d="${d}" marker-end="url(#b1-arrow)"/><path class="flow" d="${d}"/>${l ? `<text x="${l.x}" y="${l.y + 10.5}">${esc(k.label(e))}</text>` : ''}</g>`; }).join('');
  }
  // the plus stands outside the step, at the corner where it covers least; its size on the screen does not depend on the zoom
  function plusAt() {
    const b = world.querySelector('.b1-plus'); if (!b) return; const n = p().nodes[U.sel.id], [w, h] = size(n), s = 24 * (PJ.isPhone() ? 1.5 / C.view.z : Math.min(3.2, Math.max(1, .8 / C.view.z))), all = boxes().filter(o => o.id !== n.id).concat(Object.keys(lay.caps).map(i => lay.caps[i]), Object.keys(lay.labels).map(i => lay.labels[i])), sg = [].concat(...Object.keys(lay.routes).map(i => B1T.segs(lay.routes[i], i))); let best = null;
    [[w + 3, h + 3], [w + 3, -s - 3], [-s - 3, h + 3], [-s - 3, -s - 3], [w + 5, h / 2 - s / 2], [w / 2 - s / 2, h + 5], [w / 2 - s / 2, -s - 5]].forEach(([x, y], i) => { const q = { x: n.x + x, y: n.y + y, w: s, h: s }, c = i + all.reduce((t, o) => t + (B1T.meets(q, o, 1) ? 100 : 0), 0) + sg.reduce((t, g) => t + (B1T.meets(q, B1T.boxOf(g), 1) ? 40 : 0), 0) + (q.y < 0 ? 60 : 0); if (!best || c < best.c) best = { x, y, c }; });
    b.style.left = best.x + 'px'; b.style.top = best.y + 'px'; b.style.width = b.style.height = s + 'px';
  }
  C.render = function (o) { if (!stage || !stage.isConnected) return; routeAll(); draw(); apply(); };
  function apply() { const v = C.view; stage.style.setProperty('--iz', Math.min(3.2, 1 / v.z).toFixed(3)); world.style.setProperty('--lx', Math.max(0, -v.x / v.z - 1.5) + 'px'); world.style.transform = `translate(${v.x}px,${v.y}px) scale(${v.z})`; stage.style.backgroundSize = `${20 * v.z}px ${20 * v.z}px`; stage.style.backgroundPosition = `${v.x}px ${v.y}px`; const b = host.querySelector('[data-zoom]'); if (b) b.textContent = Math.round(v.z * 100) + '%'; plusAt(); mini(); }
  // a small map, only while a part of the drawing is out of sight; a click moves the view there
  function mini() {
    const m = host.querySelector('.b1-mini'), r = PJ.seen(stage), v = C.view, b = C.bounds(), all = v.x >= -4 && v.y >= -4 && v.x + b.w * v.z <= r.width + 4 && v.y + b.h * v.z <= r.height + 4; const t = host.querySelector('[data-a="mini"]'); t.disabled = all; t.setAttribute('aria-pressed', !!C.map && !all); m.hidden = all || !C.map || PJ.isPhone(); if (m.hidden) return;
    const k = Math.min(176 / b.w, 96 / b.h), g = m.firstChild; g.setAttribute('width', b.w * k); g.setAttribute('height', b.h * k); g.setAttribute('viewBox', `0 0 ${b.w} ${b.h}`);
    g.innerHTML = boxes().map(o => `<rect class="s" x="${o.x}" y="${o.y}" width="${o.w}" height="${o.h}" rx="8"/>`).join('') + `<rect class="v" x="${-v.x / v.z}" y="${-v.y / v.z}" width="${r.width / v.z}" height="${r.height / v.z}" stroke-width="${1.5 / k}"/>`;
    g.onpointerdown = e => { const go = q => { const c = g.getBoundingClientRect(); v.x = r.width / 2 - (q.clientX - c.left) / k * v.z; v.y = r.height / 2 - (q.clientY - c.top) / k * v.z; apply(); }, off = () => { removeEventListener('pointermove', go); removeEventListener('pointerup', off); }; e.preventDefault(); go(e); addEventListener('pointermove', go); addEventListener('pointerup', off); };
  }
  const frame = () => PJ.seen(stage);
  const smooth = () => { world.classList.add('is-anim'); setTimeout(() => world.classList.remove('is-anim'), 320); };
  C.toggleMap = () => { C.map = !C.map; mini(); };
  C.fit = function (o) { if (!stage || !stage.isConnected) return; const r = frame(), b = C.bounds(), z = Math.max(.3, Math.min(1.15, (r.width - 32) / b.w, (r.height - 74) / b.h)); C.view = { z, x: Math.max(16, (r.width - b.w * z) / 2), y: Math.max(16, (r.height - 48 - b.h * z) / 2) }; if (o && o.smooth) smooth(); apply(); };
  // where a drawing opens: whole when it can still be read, otherwise from its beginning
  C.home = function () { C.fit(); const min = PJ.isPhone() ? .6 : .7, top = PJ.isPhone() ? .85 : .8; if (C.view.z >= min) return; const r = frame(), b = C.bounds(), z = Math.max(min, Math.min(top, (r.height - 74) / b.h)), first = B.nodes(p()).slice().sort((a, c) => (c.type === 'start' || c.type === 'trigger') - (a.type === 'start' || a.type === 'trigger') || a.x - c.x)[0], room = r.height - 48 - b.h * z; C.view = { z, x: 8, y: room > 24 ? room / 2 : Math.max(room - 12, Math.min(12, (r.height - 48) / 2 - cy(first) * z)) }; apply(); };
  C.zoom = function (f, at) { const r = frame(), v = C.view, z = Math.max(.3, Math.min(2, v.z * f)), a = at || [r.width / 2, r.height / 2]; v.x = a[0] - (a[0] - v.x) * z / v.z; v.y = a[1] - (a[1] - v.y) * z / v.z; v.z = z; apply(); };
  // the shortest move that shows the step
  C.reveal = function (id) { const n = p().nodes[id]; if (!n || !stage) return; const r = frame(), v = C.view, M = 46, [w, h] = size(n).map(s => s * v.z), x = v.x + n.x * v.z, y = v.y + n.y * v.z, dx = x < M ? M - x : x + w > r.width - M ? r.width - M - x - w : 0, dy = y < M ? M - y : y + h > r.height - M ? r.height - M - y - h : 0; if (dx || dy) { v.x += dx; v.y += dy; smooth(); apply(); }
    // The zoom bar and the minimap lie over the corners, so a step brought into view must also clear them.
    const base = stage.getBoundingClientRect(), left = v.x + n.x * v.z, end = v.y + n.y * v.z + h, up = Math.max(0, ...['.b1-zoom', '.b1-mini'].map(q => host.querySelector(q)).filter(el => el && !el.hidden).map(el => el.getBoundingClientRect()).filter(b => left < b.right - base.left + 12 && left + w > b.left - base.left - 12).map(b => end - (b.top - base.top - 40)));
    if (up) { v.y -= up; smooth(); apply(); } };
  C.point = e => { const r = stage.getBoundingClientRect(), v = C.view; return [(e.clientX - r.left - v.x) / v.z, (e.clientY - r.top - v.y) / v.z]; };
  C.inside = e => { const r = stage.getBoundingClientRect(); return e.clientX > r.left && e.clientX < r.right && e.clientY > r.top && e.clientY < r.bottom; };
  C.place = (type, x, y) => { const s = typeof type === 'string' ? B.SIZE[type] : type; if (!kit().lanes) return { x: snap(x - s[0] / 2), y: Math.max(6, snap(y - s[1] / 2)) }; return { x: Math.max(LANE + 10, snap(x - s[0] / 2)), y: Math.max(6, Math.min(height(p()) - s[1] - 6, snap(y - s[1] / 2))) }; };

  // ----- Mouse -----
  // selecting a step draws the diagram again, so the browser never sees two clicks on one element: a double click is counted here
  let tap = {}, drop = null, held = null;
  function bind() {
    // one finger moves the diagram, or the step that is already selected; held on any step it picks the step up, lifted in place it opens the menu
    PJ.touch(stage, { begin: () => { if (drop) drop(); }, pinch: (f, x, y, dx, dy) => { C.view.x += dx; C.view.y += dy; C.zoom(f, [x, y]); }, hold: e => { if (held && !e.target.closest('input')) held(); } });
    stage.addEventListener('wheel', e => { e.preventDefault(); const r = stage.getBoundingClientRect(); if (e.ctrlKey || e.metaKey) C.zoom(Math.exp(-e.deltaY * .01), [e.clientX - r.left, e.clientY - r.top]); else { C.view.x -= e.deltaX; C.view.y -= e.deltaY; apply(); } }, { passive: false });
    stage.addEventListener('contextmenu', e => { const n = e.target.closest('[data-node]'), g = e.target.closest('[data-edge]'); if (!n && !g) return; e.preventDefault(); if (n) { U.select({ k: 'node', id: n.dataset.node }); U.nodeMenu(world.querySelector(`[data-node="${n.dataset.node}"]`), n.dataset.node); } else U.select({ k: 'edge', id: g.dataset.edge }); });
    stage.addEventListener('pointerdown', e => {
      if (e.button || !e.isPrimary || e.target.closest('input')) return; const plus = e.target.closest('.b1-plus'), nd = e.target.closest('[data-node]'), ed = e.target.closest('[data-edge]'), ls = e.target.closest('[data-lsize]'); if (e.target.closest('.b1-lname')) return;
      stage.focus({ preventScroll: true }); const x0 = e.clientX, y0 = e.clientY, v0 = Object.assign({}, C.view); let moved = false, act = null;
      const id0 = nd && nd.dataset.node, finger = e.pointerType === 'touch'; let menu = false;
      const pin = U.edit && !U.run && e.target.closest('[data-out]'); if (plus) act = connect(plus.dataset.v); else if (pin) act = connect(id0, pin.dataset.out); else if (ls) act = resize(ls.dataset.lsize); else if (nd && U.edit && (!finger || U.sel && U.sel.id === id0)) act = drag(id0);
      held = () => { if (moved || plus || ls || !nd || U.run || p().nodes[id0].type === 'bound') return; menu = true; if (U.edit) act = drag(id0); nd.classList.add('is-held'); };
      const mv = ev => { if (!moved && Math.hypot(ev.clientX - x0, ev.clientY - y0) < 4) return; if (!moved) { moved = true; stage.classList.add(act ? 'is-acting' : 'is-panning'); } if (act) act.move(ev, (ev.clientX - x0) / C.view.z, (ev.clientY - y0) / C.view.z); else { C.view.x = v0.x + ev.clientX - x0; C.view.y = v0.y + ev.clientY - y0; apply(); } };
      const off = () => { removeEventListener('pointermove', mv); removeEventListener('pointerup', up); removeEventListener('pointercancel', drop); stage.classList.remove('is-acting', 'is-panning'); if (nd) nd.classList.remove('is-held'); held = drop = null; };
      drop = () => { off(); if (moved && act) { act.stop(); C.render(); } };
      const up = ev => { off();
        if (menu && !moved) { U.select({ k: 'node', id: id0 }, { quiet: true }); U.nodeMenu(world.querySelector(`[data-node="${id0}"]`), id0); return; }
        if (moved && act) { act.end(ev); const eat = s => { s.stopPropagation(); s.preventDefault(); }; addEventListener('click', eat, { capture: true, once: true }); setTimeout(() => removeEventListener('click', eat, true), 0); return; }
        if (moved || plus || ls) return; if (nd) { const id = nd.dataset.node, two = tap.id === id && ev.timeStamp - tap.at < (finger ? 320 : 450), s = { k: 'node', id }; clearTimeout(tap.t);
          // the panel waits for a second tap, because it moves the step from under the finger
          tap = { id, at: ev.timeStamp, t: finger && U.edit && !U.run && !two ? setTimeout(() => { if (U.sel && U.sel.id === id && !stage.querySelector('.b1-name')) U.select(s); }, 330) : 0 }; U.select(s, { quiet: !!tap.t || finger && two }); if (two && p().nodes[id].type === 'sub') { tap = {}; U.into(id); } else if (two && U.edit) { tap = {}; C.rename(id); } } else if (ed) U.select({ k: 'edge', id: ed.dataset.edge }); else U.select(null); };
      addEventListener('pointermove', mv); addEventListener('pointerup', up); addEventListener('pointercancel', drop);
    });
  }
  // the step under a point or beside it, for an event that is put on its edge
  const nearest = (x, y) => B.nodes(p()).filter(n => STEP(n) && x > n.x - 24 && x < n.x + size(n)[0] + 24 && y > n.y - 24 && y < n.y + size(n)[1] + 24)[0] || null; C.nearest = nearest;
  function drag(id) {
    const n = p().nodes[id], x0 = n.x, y0 = n.y, H = height(p()); let lx = n.x, ly = n.y;
    // an event on the edge follows its step; dragged by itself it changes sides or moves to another step
    if (n.type === 'bound') return { move: (e, dx, dy) => { n.x = x0 + dx; n.y = y0 + dy; world.querySelector(`[data-node="${id}"]`).style.transform = `translate(${n.x}px,${n.y}px)`; }, stop: () => B.stick(p()), end: () => { const h = nearest(n.x + 13, n.y + 13), t = h && n.y + 13 < cy(h) ? 't' : 'b'; B.stick(p()); if (!h || (h.id === n.host && t === (n.side || 'b'))) { C.render(); return; } U.change('Przeniesione: ' + n.name, q => { q.nodes[id].host = h.id; q.nodes[id].side = t; }, null, { quiet: true }); } };
    return { move: (e, dx, dy) => { n.x = kit().lanes ? Math.max(LANE + 10, snap(x0 + dx)) : snap(x0 + dx); n.y = Math.max(6, Math.min(kit().lanes ? H - size(n)[1] - 6 : 1e6, snap(y0 + dy))); if (n.x === lx && n.y === ly) return; lx = n.x; ly = n.y; B.stick(p()); routeAll(id); draw(); }, stop: () => { n.x = x0; n.y = y0; B.stick(p()); }, end: () => { const x = n.x, y = n.y; n.x = x0; n.y = y0; B.stick(p()); if (x === x0 && y === y0) { C.render(); return; } U.change('Przesunięty krok: ' + (n.name || B.KINDS[n.type][0]), q => { q.nodes[id].x = x; q.nodes[id].y = y; }, null, { quiet: true }); } };
  }
  function resize(id) { const l = p().lanes.filter(x => x.id === id)[0], i = p().lanes.indexOf(l), h0 = l.h, top = p().lanes.slice(0, i).reduce((s, x) => s + x.h, 0), low = Math.max(70, ...B.nodes(p()).filter(n => cy(n) >= top && cy(n) < top + h0).map(n => n.y + size(n)[1] - top + 8)), below = B.nodes(p()).filter(n => cy(n) >= top + h0).map(n => [n.id, n.y]); let h = h0; const put = (q, d) => below.forEach(b => { q.nodes[b[0]].y = b[1] + d; }) || B.stick(q);
    return { move: (e, dx, dy) => { h = Math.max(low, snap(h0 + dy)); l.h = h; put(p(), h - h0); C.render(); }, stop: () => { l.h = h0; put(p(), 0); }, end: () => { l.h = h0; put(p(), 0); if (h !== h0) U.change('Wysokość toru: ' + l.name, q => { q.lanes[i].h = h; put(q, h - h0); }, null, { quiet: true }); else C.render(); } }; }
  function connect(id, out) {
    const a = p().nodes[id], A = out ? kit().outAt(a, out) : [a.x + size(a)[0], cy(a)], ln = document.createElementNS('http://www.w3.org/2000/svg', 'path'); ln.setAttribute('class', 'b1-new'); svg.parentNode.appendChild(ln); let over = null;
    const hit = e => { const el = document.elementFromPoint(e.clientX, e.clientY), n = el && el.closest('[data-node]'); return n && n.dataset.node !== id && !B.noIn(p().nodes[n.dataset.node]) ? n : null; }; let into = '';
    return { move: e => { const q = C.point(e), n = hit(e), i = document.elementFromPoint(e.clientX, e.clientY); into = i && i.closest('[data-in]') ? i.closest('[data-in]').dataset.in : ''; ln.setAttribute('d', `M${A[0]} ${A[1]}L${q[0]} ${q[1]}`); if (over && over !== n) over.classList.remove('is-over'); over = n; if (n) n.classList.add('is-over'); }, stop: () => ln.remove(), end: e => { ln.remove(); const n = hit(e); if (n) U.connect(id, n.dataset.node, out, into); else if (C.inside(e)) { const q = C.point(e); U.addMenu({ x: e.clientX, y: e.clientY }, id, q, out); } } };
  }
  C.rename = function (id) {
    const n = p().nodes[id], el = world.querySelector(`[data-node="${id}"]`); if (!el) return; const i = document.createElement('input'); i.className = 'input b1-name'; i.value = n.name; i.setAttribute('aria-label', 'Nazwa kroku'); el.appendChild(i); i.focus(); i.select(); let done = false;
    const end = ok => { if (done) return; done = true; const v = i.value.trim(); i.remove(); if (ok && v && v !== n.name) U.change('Nazwa kroku: ' + v, q => { q.nodes[id].name = v; }, null, { quiet: true }); };
    i.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') end(true); if (e.key === 'Escape') end(false); }); i.addEventListener('blur', () => end(true)); i.addEventListener('pointerdown', e => e.stopPropagation());
  };

  // ----- A picture of the diagram for a file -----
  C.svg = function () {
    const q = p(), b = C.bounds(), css = getComputedStyle(document.documentElement), v = n => css.getPropertyValue(n).trim(), T = (x, y, t, o) => `<text x="${x}" y="${y}" fill="${(o && o.c) || v('--text')}" font-size="${(o && o.s) || 11}" font-weight="600" text-anchor="${(o && o.a) || 'middle'}">${esc(t)}</text>`; let y = 0;
    const wrap = (t, n) => { const l = ['']; t.split(' ').forEach(x => { if ((l[l.length - 1] + ' ' + x).trim().length > n) l.push(x); else l[l.length - 1] = (l[l.length - 1] + ' ' + x).trim(); }); return l; };
    const lanes = q.lanes.map(l => { const s = `<rect x="0" y="${y}" width="${b.w}" height="${l.h}" fill="none" stroke="${v('--border-hover')}"/><g transform="translate(20 ${y + l.h / 2}) rotate(-90)">${T(0, 0, l.name, { c: v('--text-2') })}</g>`; y += l.h; return s; }).join('');
    const ns = B.nodes(q).sort((a2, b2) => (a2.type === 'bound') - (b2.type === 'bound')).map(n => { const [w, h] = size(n); if (kit().card || STEP(n)) return `<rect x="${n.x}" y="${n.y}" width="${w}" height="${h}" rx="9" fill="${v('--bg-card')}" stroke="${v('--accent-1')}"/>` + wrap(n.name || (kit().card ? window.B1FD.types[n.type].name : ''), 20).map((t, i, a) => T(cx(n), cy(n) + 4 + (i - (a.length - 1) / 2) * 13, t)).join('');
      const c = lay.caps[n.id], sh = B.isGate(n) ? `<path d="M${cx(n)} ${n.y}L${n.x + w} ${cy(n)}L${cx(n)} ${n.y + h}L${n.x} ${cy(n)}z" fill="${v('--bg-card')}" stroke="${v('--warning')}"/>` : `<circle cx="${cx(n)}" cy="${cy(n)}" r="${w / 2}" fill="${v('--bg-card')}" stroke="${v(n.type === 'end' ? '--danger' : n.type === 'start' ? '--success' : '--text-3')}"/>`; return sh + (c ? lay.lines[n.id].map((t, i) => T(c.al === 'l' ? c.x : c.al === 'r' ? c.x + c.w : c.x + c.w / 2, c.y + 10 + i * 13, t, { a: c.al === 'l' ? 'start' : c.al === 'r' ? 'end' : 'middle' })).join('') : ''); }).join('');
    const es = B.edges(q).filter(e => lay.routes[e.id]).map(e => { const l = lay.labels[e.id]; return `<path d="${B1T.path(lay.routes[e.id])}" fill="none" stroke="${v('--text-3')}" stroke-width="1.4" marker-end="url(#a)"/>` + (l ? T(l.x, l.y + 10.5, kit().label(e), { a: 'start', c: v('--text-2') }) : ''); }).join('');
    return `<svg xmlns="http://www.w3.org/2000/svg" width="${b.w}" height="${b.h}" viewBox="0 0 ${b.w} ${b.h}" font-family="Manrope, sans-serif"><defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 1 L9 5 L0 9z" fill="${v('--text-3')}"/></marker></defs><rect width="100%" height="100%" fill="${v('--bg')}"/>${lanes}${es}${ns}</svg>`;
  };
})();
