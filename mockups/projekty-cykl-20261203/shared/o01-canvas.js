// ===== File: o01-canvas.js - O01 structure canvas: layout, cards, lines, pan and zoom, minimap, drag and drop, inline names, keyboard, presentation =====
// Two pictures of one structure: 'jednostki' (a card per unit with its people as rows) and 'osoby' (a card per position along the
// reporting line). Below the top level children hang under their parent on a rail, and the top level itself breaks into rows when
// that fills the screen better. A card has three levels of detail (C.level): 2 everybody, 1 the head and the team as faces,
// 0 the name and the numbers. The level follows the zoom unless the user fixed one, so a company of 300 stays readable.
(function () {
  'use strict';
  const PJ = window.PJ, O = window.ORG, esc = PJ.esc, icon = PJ.icon;
  const W = 232, GAPX = 28, GAPY = 26, INDENT = 22, PW = 216, PH = 54;
  const C = window.O1C = { nodes: [], byId: {}, edges: [], box: { w: 0, h: 0 }, view: { x: 40, y: 30, z: 1 }, host: null, level: 2, rows: 1 };
  let U = null, stage, world, svg, mini, live = new Map(), drag = null, pan = null;

  // ----- Layout -----
  // rows of a unit card, in the order they are drawn
  C.rowsOf = function (S, u) {
    const all = O.posOf(S, u.id), rows = [];
    if (u.head && S.pos[u.head]) rows.push({ p: S.pos[u.head], tag: 'head' });
    u.deputies.forEach(d => { if (S.pos[d]) rows.push({ p: S.pos[d], tag: 'deputy' }); });
    all.filter(p => p.id !== u.head && u.deputies.indexOf(p.id) < 0).forEach(p => rows.push({ p, tag: p.staff ? 'staff' : '' }));
    return rows;
  };
  const LIMIT = 7;
  // a long name takes two lines once the letters grow
  const headH = u => u.name.length > 21 ? 66 : 50;
  // a card opened by hand, holding the text field or a search hit shows everybody at any zoom
  const levelOf = id => U.peek[id] || (U.inline && (U.inline.unit === id || U.inline.k === 'unit' && U.inline.id === id || U.inline.k === 'pos' && (U.S().pos[U.inline.id] || {}).unit === id)) ? 2 : C.level;
  function unitH(S, u) {
    const rows = C.rowsOf(S, u), top = headH(u), headRow = rows.length && rows[0].tag === 'head' ? 44 : 0, lv = levelOf(u.id);
    if (lv === 0) return 72;
    if (lv === 1) return top + (headRow || 34) + (rows.length > (headRow ? 1 : 0) ? 32 : 0) + 6;
    let rest = rows.length - (headRow ? 1 : 0), more = 0;
    if (rest > LIMIT && !U.expanded[u.id]) { more = 1; rest = LIMIT - 1; } else if (rest > LIMIT) more = 1;
    return top + (headRow || 34) + rest * 28 + more * 26 + (U.edit ? 32 : 0) + 8;
  }
  function build(S) {
    const nodes = [], units = U.mode === 'jednostki', horiz = U.opts.horiz;
    const allKids = units ? id => O.kids(S, id).map(u => u.id) : id => O.reportsOf(S, id).map(p => p.id);
    // people view, zoomed out: only those who lead somebody (1), then only those who lead leaders (0)
    const leads = {}, lead = id => leads[id] !== undefined ? leads[id] : (leads[id] = 0, leads[id] = allKids(id).reduce((m, k) => Math.max(m, lead(k) + 1), 0));
    const kidsOf = units || C.level === 2 ? allKids : id => U.peek[id] ? allKids(id) : allKids(id).filter(k => U.peek[k] || lead(k) >= (C.level === 1 ? 1 : 2));
    const focus = U.focus && S.units[U.focus];
    const roots = focus ? units ? [focus.id] : focus.head ? [focus.head] : O.posOf(S, focus.id).map(p => p.id) : units ? O.kids(S, null).map(u => u.id) : O.vals(S.pos).filter(p => !O.managerPos(S, p.id)).sort((a, b) => a.order - b.order).map(p => p.id);
    const sizeOf = id => units ? [W, unitH(S, S.units[id])] : [PW, PH];
    const edges = [];
    function make(id, depth, seen) {
      const sz = sizeOf(id), n = { id, k: units ? 'unit' : 'pos', w: sz[0], h: sz[1], depth, kids: [], x: 0, y: 0 };
      const ks = seen.indexOf(id) >= 0 ? [] : kidsOf(id);
      n.total = ks.length; n.closed = ks.length > 0 && !!U.collapsed[id]; n.hidden = units || C.level === 2 ? 0 : allKids(id).filter(k => ks.indexOf(k) < 0).reduce((m, k) => m + 1 + O.below(S, k).length, 0);
      if (!n.closed) n.kids = ks.map(k => make(k, depth + 1, seen.concat(id)));
      return n;
    }
    // hang: children one under another on a rail; columns: children side by side
    function place(n, x, y) {
      n.x = x; n.y = y; nodes.push(n);
      if (!n.kids.length) return { r: x + n.w, b: y + n.h };
      if (horiz) {
        let cy = y, r = 0;
        n.kids.forEach(k => { const e = place(k, x + n.w + 56, cy); cy = e.b + 18; r = Math.max(r, e.r); });
        const first = n.kids[0], last = n.kids[n.kids.length - 1], mid = (first.y + last.y + Math.min(last.h, 90)) / 2 - n.h / 2;
        if (n.kids.length > 1 && mid > y && n.h < cy - y) n.y = mid;
        n.kids.forEach(k => edges.push([n, k, 'h']));
        return { r, b: Math.max(cy - 18, n.y + n.h) };
      }
      if (n.depth >= 1) {
        let cy = y + n.h + GAPY, r = x + n.w;
        n.kids.forEach(k => { const e = place(k, x + INDENT, cy); cy = e.b + 16; r = Math.max(r, e.r); edges.push([n, k, 'rail']); });
        return { r, b: cy - 16 };
      }
      // columns in C.rows rows of a similar width, in the same order
      let b = y + n.h, top = y + n.h + 52, r = x, i = 0;
      const ext = n.kids.map(k => measure(k)), all = ext.reduce((a, e) => a + e.w + GAPX, 0), rows = Math.min(C.rows, n.kids.length), first = [];
      for (let row = 0, used = 0; i < n.kids.length; row++) {
        let cx = x, start = i; const until = all * (row + 1) / rows;
        while (i < n.kids.length && (i === start || row === rows - 1 || used + ext[i].w / 2 <= until)) { const e = place(n.kids[i], cx, top); used += ext[i].w + GAPX; cx = e.r + GAPX; b = Math.max(b, e.b); if (!row) first.push(n.kids[i]); edges.push([n, n.kids[i], 'col', top, x - 16]); i++; }
        r = Math.max(r, cx - GAPX); top = b + 58;
      }
      const l = first[0], z = first[first.length - 1];
      n.x = Math.max(x, (l.x + z.x + z.w) / 2 - n.w / 2);
      return { r: Math.max(r, n.x + n.w), b };
    }
    function measure(n) { const keep = [nodes.length, edges.length], e = place(n, 0, 0); nodes.length = keep[0]; edges.length = keep[1]; return { w: e.r, h: e.b }; }
    let x = 0, y = 0, w = 0, h = 0;
    roots.forEach(r => { const e = place(make(r, 0, []), x, y); if (horiz) y = e.b + 40; else x = e.r + 60; w = Math.max(w, e.r); h = Math.max(h, e.b); });
    C.nodes = nodes; C.edges = edges; C.box = { w, h }; C.byId = {};
    nodes.forEach(n => { C.byId[n.id] = n; });
  }
  function pathOf(e) {
    const a = e[0], b = e[1], R = 8;
    if (e[2] === 'rail') { const x = a.x + 11, y = b.y + 25; return `M${x} ${a.y + a.h}V${y - R}Q${x} ${y} ${x + R} ${y}H${b.x}`; }
    if (e[2] === 'h') { const x1 = a.x + a.w, y1 = a.y + 25, x2 = b.x, y2 = b.y + 25, m = x1 + 28, s = y2 > y1 ? 1 : -1; return Math.abs(y1 - y2) < 2 ? `M${x1} ${y1}H${x2}` : `M${x1} ${y1}H${m - R}Q${m} ${y1} ${m} ${y1 + s * R}V${y2 - s * R}Q${m} ${y2} ${m + R} ${y2}H${x2}`; }
    const x1 = a.x + a.w / 2, y1 = a.y + a.h, x2 = b.x + b.w / 2, m = y1 + 26, s = x2 > x1 ? 1 : -1;
    // a further row: along the first bus to the left edge, down beside the cards, along the bus of that row
    if (e[3] > y1 + 53) { const L = e[4], m2 = e[3] - 26; return `M${x1} ${y1}V${m - R}Q${x1} ${m} ${x1 - R} ${m}H${L + R}Q${L} ${m} ${L} ${m + R}V${m2 - R}Q${L} ${m2} ${L + R} ${m2}H${x2 - R}Q${x2} ${m2} ${x2} ${m2 + R}V${b.y}`; }
    return Math.abs(x1 - x2) < 2 ? `M${x1} ${y1}V${b.y}` : `M${x1} ${y1}V${m - R}Q${x1} ${m} ${x1 + s * R} ${m}H${x2 - s * R}Q${x2} ${m} ${x2} ${m + R}V${b.y}`;
  }

  // ----- Cards -----
  const colorVar = c => 'var(--av-' + (c || 1) + ')';
  C.av = function (id, size) {
    const p = O.person(id), s = size ? ' is-' + size : '';
    if (!p) return `<span class="pj-av is-none${s}">${icon('user')}</span>`;
    const ph = O.M.photos[id];
    return `<span class="pj-av ${p.av ? 'av-' + p.av : 'o1-ext'}${s}"${ph ? ` style="background-image:url(${ph})"` : ''}>${ph ? '' : esc(p.initials)}</span>`;
  };
  const isSel = (k, id) => U.sel && U.sel.k === k && U.sel.id === id;
  function flags(S, p) {
    const h = O.holder(S, p.id), a = O.asgOf(S, p.id)[0]; let out = '';
    if (a && a.type === 'po') out += '<i class="o1-tag is-po" data-tip="Pełni obowiązki">p.o.</i>';
    if (a && a.type === 'kontraktor') out += '<i class="o1-tag" data-tip="Osoba zewnętrzna">zewn.</i>';
    if (h && O.isAway(h, U.day)) out += `<i class="o1-tag is-away" data-tip="Nieobecność${O.fmt(U.day) === O.fmt(O.TODAY) ? ' dzisiaj' : ' tego dnia'}">nieob.</i>`;
    if (h && h === PJ.D.me) out += '<i class="o1-tag is-me">Ty</i>';
    return out;
  }
  const chg = id => U.changed[id] ? ' is-changed' : '';
  function rowHtml(S, r) {
    const p = r.p, h = O.holder(S, p.id), main = r.tag === 'head';
    if (U.inline && U.inline.k === 'pos' && U.inline.id === p.id) return `<div class="o1-row${main ? ' is-head' : ''} is-inline"><input class="input o1-inline" data-inline value="${esc(p.title)}" aria-label="Nazwa stanowiska"></div>`;
    return `<div class="o1-row${main ? ' is-head' : ''}${h ? '' : ' is-vac'}${isSel('pos', p.id) ? ' is-sel' : ''}${U.multi[p.id] ? ' is-multi' : ''}${U.hit[p.id] ? ' is-hit' : ''}${chg(p.id)}" data-node="pos:${p.id}" data-drop="pos:${p.id}"${U.edit ? ` data-drag="pos:${p.id}"` : ''} role="treeitem" aria-label="${esc(p.title + ', ' + O.pname(h))}">` +
      `${C.av(h, main ? 'lg' : 'sm')}<span class="o1-who"><b>${h ? esc(O.pname(h)) : 'wakat'}</b><small>${esc(p.title)}</small></span>` +
      `<span class="o1-flags">${flags(S, p)}${r.tag === 'deputy' ? '<i class="o1-tag" data-tip="Zastępuje kierownika pod jego nieobecność">zastępca</i>' : r.tag === 'staff' ? '<i class="o1-tag" data-tip="Stanowisko sztabowe, poza linią">sztab</i>' : ''}</span>` +
      (U.edit ? `<button class="o1-dots" type="button" data-a="rowmenu" data-v="${p.id}" aria-label="Akcje: ${esc(p.title)}">${icon('more')}</button>` : '') + '</div>';
  }
  const inlineNew = ph => `<div class="o1-row is-inline"><input class="input o1-inline" data-inline data-newpos placeholder="${ph}" aria-label="${ph}" autocomplete="off" role="combobox" aria-expanded="false"></div>`;
  function unitHtml(S, n) {
    const u = S.units[n.id], lv = levelOf(u.id), t = S.types[u.type] || { name: '', icon: 'users' }, rows = C.rowsOf(S, u), cnt = O.peopleIn(S, u.id, true).length, vac = O.vacIn(S, u.id, false).length;
    const hasHead = rows.length && rows[0].tag === 'head'; let rest = hasHead ? rows.slice(1) : rows.slice(), more = '';
    if (lv === 0) {
      const all = O.vacIn(S, u.id, true).length, full = O.unitPath(S, u.id).map(x => x.name).join(' / ');
      return `<div class="o1-mini-card" data-node="unit:${u.id}"${U.edit ? ` data-drag="unit:${u.id}"` : ''} data-tip="${esc(full)}"><b class="o1-name">${esc(u.short || u.name)}</b><span class="o1-cnt">${icon('users')}${cnt}${all ? `<em>${all} wak.</em>` : ''}</span></div>`;
    }
    let body = '';
    if (hasHead) body += rowHtml(S, rows[0]);
    else if (U.inline && U.inline.k === 'newpos' && U.inline.head && U.inline.unit === u.id) body += inlineNew('Kierownik: osoba');
    else body += U.edit ? `<button class="o1-nohead" type="button" data-a="addhead" data-v="${u.id}">${icon('crown')}${rows.length ? 'Wskaż kierownika' : 'Dodaj kierownika'}</button>` : `<div class="o1-nohead is-info">${icon('alert')}brak kierownika</div>`;
    if (lv === 1) body += rest.length ? `<div class="o1-strip">${rest.slice(0, 7).map(r => `<span data-node="pos:${r.p.id}" data-drop="pos:${r.p.id}"${U.edit ? ` data-drag="pos:${r.p.id}"` : ''} data-tip="${esc(O.pname(O.holder(S, r.p.id)) + ' · ' + r.p.title)}">${C.av(O.holder(S, r.p.id))}</span>`).join('')}${rest.length > 7 ? `<em>+${rest.length - 7}</em>` : ''}<button class="o1-peek" type="button" data-a="peek" data-v="${u.id}" aria-label="Pokaż wszystkie osoby: ${esc(u.name)}" data-tip="Pokaż wszystkie osoby">${icon('chevron-d')}</button></div>` : '';
    else {
      if (rest.length > LIMIT) { more = U.expanded[u.id] ? `<button class="o1-more" type="button" data-a="lessrows" data-v="${u.id}">Pokaż mniej</button>` : `<button class="o1-more" type="button" data-a="morerows" data-v="${u.id}">i jeszcze ${rest.length - LIMIT + 1}</button>`; if (!U.expanded[u.id]) rest = rest.slice(0, LIMIT - 1); }
      body += rest.map(r => rowHtml(S, r)).join('') + more;
      if (U.edit) body += U.inline && U.inline.k === 'newpos' && !U.inline.head && U.inline.unit === u.id ? inlineNew('Stanowisko: osoba')
        : `<button class="o1-add" type="button" data-a="inlinepos" data-v="${u.id}">${icon('plus')}stanowisko</button>`;
    }
    const name = U.inline && U.inline.k === 'unit' && U.inline.id === u.id ? `<input class="input o1-inline" data-inline value="${esc(u.name)}" aria-label="Nazwa jednostki">` : `<b class="o1-name"${u.name.length > 40 ? ` data-tip="${esc(u.name)}"` : ''}>${esc(u.name)}</b>`;
    return `<div class="o1-head${headH(u) > 50 ? ' is-long' : ''}" data-node="unit:${u.id}"${U.edit ? ` data-drag="unit:${u.id}"` : ''}><span class="o1-kind">${icon(t.icon)}${esc(t.name)}<span class="o1-cnt" data-tip="Osoby w jednostce i niżej${vac ? ', wakaty: ' + vac : ''}">${icon('users')}${cnt}${vac ? `<em>${vac} wak.</em>` : ''}</span></span>${name}` +
      (U.edit ? `<button class="o1-dots" type="button" data-a="unitmenu" data-v="${u.id}" aria-label="Akcje: ${esc(u.name)}">${icon('more')}</button>` : '') + `</div>${body}`;
  }
  function posHtml(S, n) {
    const p = S.pos[n.id], h = O.holder(S, p.id), u = S.units[p.unit];
    const inl = U.inline && U.inline.k === 'pos' && U.inline.id === p.id;
    return `<div class="o1-pcard" data-node="pos:${p.id}"${U.edit ? ` data-drag="pos:${p.id}"` : ''}>${C.av(h, 'lg')}<span class="o1-who"><b>${h ? esc(O.pname(h)) : 'wakat'}</b>${inl ? `<input class="input o1-inline" data-inline value="${esc(p.title)}">` : `<small>${esc(p.title)}</small>`}</span><span class="o1-flags">${flags(S, p)}${p.staff ? '<i class="o1-tag">sztab</i>' : u && u.deputies.indexOf(p.id) >= 0 ? '<i class="o1-tag">zastępca</i>' : ''}</span>` +
      (U.edit ? `<button class="o1-dots" type="button" data-a="rowmenu" data-v="${p.id}" aria-label="Akcje: ${esc(p.title)}">${icon('more')}</button>` : '') + '</div>';
  }
  function cardExtras(S, n) {
    let h = '';
    if (n.hidden) h += `<button class="o1-fold is-hid" type="button" data-a="peek" data-v="${n.id}" data-tip="Pokaż podwładnych">+${n.hidden}</button>`;
    else if (n.total) h += `<button class="o1-fold" type="button" data-a="fold" data-v="${n.id}" aria-expanded="${!n.closed}" data-tip="${n.closed ? 'Rozwiń' : 'Zwiń'}">${n.closed ? '+' + (n.k === 'unit' ? O.subtree(S, n.id).length - 1 : O.below(S, n.id).length) : icon('minus')}</button>`;
    if (U.edit && n.k === 'unit' && (levelOf(n.id) || PJ.isPhone())) h += `<button class="o1-plus is-b" type="button" data-a="addchild" data-v="${n.id}" data-tip="Dodaj jednostkę pod spodem" data-kbd="Tab" aria-label="Dodaj jednostkę pod: ${esc(S.units[n.id].name)}">${icon('plus')}</button>` + (S.units[n.id].parent ? `<button class="o1-plus is-r" type="button" data-a="addsibling" data-v="${n.id}" data-tip="Dodaj jednostkę obok" aria-label="Dodaj jednostkę obok: ${esc(S.units[n.id].name)}">${icon('plus')}</button>` : '');
    if (U.edit && n.k === 'pos' && !S.pos[n.id].staff) h += `<button class="o1-plus is-b" type="button" data-a="addreport" data-v="${n.id}" data-tip="Dodaj podwładnego" aria-label="Dodaj podwładnego">${icon('plus')}</button>`;
    return h;
  }

  // ----- Render: cards are kept by id, so a moved card slides to its new place -----
  C.render = function () {
    if (!stage || !stage.isConnected) return;
    const S = U.S();
    build(S);
    const seen = {};
    C.nodes.forEach(n => {
      const key = n.k + ':' + n.id; seen[key] = 1;
      let e = live.get(key);
      if (!e) { e = document.createElement('div'); live.set(key, e); world.appendChild(e); e.classList.add('is-in'); }
      const u = n.k === 'unit' ? S.units[n.id] : S.units[S.pos[n.id].unit];
      const vac = n.k === 'pos' && !O.holder(S, n.id);
      e.className = 'o1-card is-' + n.k + ' is-l' + (n.k === 'unit' ? levelOf(n.id) : 2) + (U.multi[n.id] ? ' is-multi' : '') + (isSel(n.k, n.id) ? ' is-sel' : '') + (U.hit[n.id] ? ' is-hit' : '') + (vac ? ' is-vac' : '') + (n.depth === 0 ? ' is-root' : '') + (U.edit ? ' is-edit' : '') + chg(n.id) + (U.path && U.path.length ? (U.path.indexOf(n.id) >= 0 ? ' is-path' : ' is-dim') : '');
      e.style.cssText = `width:${n.w}px;height:${n.h}px;transform:translate(${n.x}px,${n.y}px);--c:${colorVar(u && u.color)}`;
      e.setAttribute('data-drop', key);
      const html = (n.k === 'unit' ? unitHtml(S, n) : posHtml(S, n)) + cardExtras(S, n);
      if (e._h !== html) { e.innerHTML = html; e._h = html; }
    });
    live.forEach((e, k) => { if (!seen[k]) { e.remove(); live.delete(k); } });
    const inPath = id => U.path && U.path.indexOf(id) >= 0;
    let p = C.edges.map(e => `<path d="${pathOf(e)}" class="${inPath(e[0].id) && inPath(e[1].id) ? 'on' : ''}"/>`).join('');
    if (U.opts.func) p += funcPaths(S);
    svg.innerHTML = p; svg.setAttribute('width', C.box.w + 40); svg.setAttribute('height', C.box.h + 40);
    applyView(); renderMini();
    const inp = world.querySelector('[data-inline]');
    if (inp && document.activeElement !== inp) { inp.focus({ preventScroll: true }); inp.select(); }
    if (!inp || !inp.matches('[data-newpos]')) closeSug();
    const empty = C.host.querySelector('.o1-empty'); if (empty) empty.hidden = C.nodes.length > 0;
  };
  function anchorOf(S, pid) {
    if (U.mode === 'osoby') { const n = C.byId[pid]; return n ? [n.x + n.w, n.y + n.h / 2] : null; }
    const n = C.byId[S.pos[pid].unit], e = n && live.get('unit:' + n.id), r = e && e.querySelector(`[data-node="pos:${pid}"]`);
    return n && r ? [n.x + n.w, n.y + r.offsetTop + r.offsetHeight / 2] : n ? [n.x + n.w, n.y + 25] : null;
  }
  function funcPaths(S) {
    return O.vals(S.pos).map(p => p.functional.map(t => { if (!S.pos[t]) return ''; const a = anchorOf(S, p.id), b = anchorOf(S, t); if (!a || !b) return ''; const m = Math.max(a[0], b[0]) + 16; return `<path class="fn" d="M${a[0]} ${a[1]}C${m} ${a[1]} ${m} ${b[1]} ${b[0]} ${b[1]}"/>`; }).join('')).join('');
  }

  // ----- Pan, zoom, minimap -----
  // the level the zoom calls for; it goes up only while zooming in and down only while zooming out, so it does not flicker at the edge
  // FOOT: the strip of the zoom buttons at the bottom
  const FOOT = 34, STEP = [.42, .7], auto = () => U.opts.detail === undefined || U.opts.detail === 'auto', byZoom = z => z >= STEP[1] ? 2 : z >= STEP[0] ? 1 : 0;
  function applyView() {
    const v = C.view;
    world.style.transform = `translate(${v.x}px,${v.y}px) scale(${v.z})`;
    stage.style.setProperty('--gx', v.x + 'px'); stage.style.setProperty('--gy', v.y + 'px'); stage.style.setProperty('--gz', 22 * v.z + 'px');
    // zoomed out, letters grow inside their cards, so the whole company stays readable
    stage.style.setProperty('--k', Math.min(1.3, Math.max(1, .94 / v.z)).toFixed(3));
    // buttons for a finger keep their size at any zoom
    stage.style.setProperty('--iz', Math.min(3.2, 1 / v.z).toFixed(3));
    stage.classList.toggle('is-far', v.z < .78); stage.classList.toggle('is-tiny', v.z < .45);
    const z = C.host.querySelector('[data-zoom]'); if (z) z.textContent = Math.round(v.z * 100) + '%';
    miniFrame();
  }
  C.zoom = function (f, cx, cy) {
    const r = stage.getBoundingClientRect(), v = C.view, z = Math.max(Math.min(.2, v.z), Math.min(1.8, v.z * f));
    if (cx === undefined) { cx = r.width / 2; cy = r.height / 2; }
    const lv = !auto() || drag && drag.on ? C.level : f > 1 ? Math.max(C.level, byZoom(z)) : Math.min(C.level, byZoom(z));
    if (lv === C.level) { v.x = cx - (cx - v.x) * z / v.z; v.y = cy - (cy - v.y) * z / v.z; v.z = z; applyView(); return; }
    // cards change their size with the level: the one under the pointer keeps its place
    const wx = (cx - v.x) / v.z, wy = (cy - v.y) / v.z, far = n => Math.hypot(Math.max(n.x - wx, 0, wx - n.x - n.w), Math.max(n.y - wy, 0, wy - n.y - n.h)), a = C.nodes.slice().sort((p, q) => far(p) - far(q))[0];
    if (lv < C.level) U.peek = {};
    C.level = lv; v.z = z; build(U.S());
    let n = a && C.byId[a.id]; if (a && !n) { const S = U.S(); let m = a.id, g = 0; while (m && !n && g++ < 30) { m = O.managerPos(S, m); n = C.byId[m]; } }
    if (n) { v.x = cx - (n.x + Math.min(Math.max(wx - a.x, 0), n.w)) * z; v.y = cy - (n.y + Math.min(Math.max(wy - a.y, 0), n.h)) * z; }
    C.render();
  };
  // the most detailed picture that is still readable, in as many rows as fill the area best
  C.compose = function (w, h, o) {
    o = o || {}; const S = U.S(), pad = (o.pad || 28) * 2, need = o.edit ? [0, .45, .6] : [0, .5, .66], levels = auto() && !o.level ? [2, 1, 0] : [o.level || (auto() ? 2 : +U.opts.detail)]; let best = null;
    for (const lv of levels) {
      best = null; C.level = lv;
      for (let rows = 1; rows <= (U.opts.horiz ? 1 : 5); rows++) { C.rows = rows; build(S); const z = Math.min((w - pad) / C.box.w, (h - pad - (o.level ? 0 : FOOT)) / C.box.h); if (!best || z > best.z * 1.06) best = { z, rows, level: lv }; }
      if (best.z >= need[lv]) break;
    }
    C.level = best.level; C.rows = best.rows; build(S); return best;
  };
  C.setLevel = function () { U.peek = {}; C.level = auto() ? byZoom(C.view.z) : +U.opts.detail; C.fit(null, { smooth: true }); };
  const frame = () => PJ.seen(stage);
  C.fit = function (ids, o) {
    o = o || {};
    if (!stage || !O.vals(U.S().units).length) return;
    const r = frame(), pad = o.pad || 28, box = l => [Math.min(...l.map(n => n.x)), Math.min(...l.map(n => n.y)), Math.max(...l.map(n => n.x + n.w)), Math.max(...l.map(n => n.y + n.h))];
    let b, z; const scale = () => Math.min((r.width - pad * 2) / (b[2] - b[0]), (r.height - pad * 2 - FOOT) / (b[3] - b[1]));
    if (!ids) { U.peek = {}; C.compose(r.width, r.height, { pad, edit: U.edit }); if (!C.nodes.length) return; b = box(C.nodes); z = scale(); }
    else for (const lv of auto() ? [2, 1, 0] : [C.level]) { C.level = lv; build(U.S()); const l = C.nodes.filter(n => ids.indexOf(n.id) >= 0); if (!l.length) { if (lv) continue; return; } b = box(l); z = scale(); if (z >= STEP[1] || !lv) break; }
    z = Math.min(o.max || 1.05, z);
    C.view = { z, x: (r.width - (b[2] - b[0]) * z) / 2 - b[0] * z, y: Math.max(pad, (r.height - FOOT - (b[3] - b[1]) * z) / 2) - b[1] * z };
    if (o.smooth) { world.classList.add('is-anim'); setTimeout(() => world.classList.remove('is-anim'), 340); }
    C.render();
  };
  // near: bring the card so close that it can be read
  C.reveal = function (id, near) {
    if (near && C.view.z < .6) { C.view.z = .85; if (auto()) C.level = 2; C.render(); }
    const n = C.byId[id]; if (!n) return;
    // the shortest move that shows the card, so what the user was looking at stays on the screen
    const r = frame(), v = C.view, M = 40, x = v.x + n.x * v.z, y = v.y + n.y * v.z, w = n.w * v.z, h = Math.min(n.h * v.z, r.height - M * 2);
    const dx = x < M ? M - x : x + w > r.width - M ? r.width - M - x - w : 0, dy = y < M ? M - y : y + h > r.height - M ? r.height - M - y - h : 0;
    if (!dx && !dy) return;
    v.x += dx; v.y += dy; world.classList.add('is-anim'); setTimeout(() => world.classList.remove('is-anim'), 340); applyView();
  };
  function renderMini() {
    if (!mini) return;
    const S = U.S(), k = Math.min(168 / (C.box.w || 1), 104 / (C.box.h || 1)); C.mk = k;
    mini.innerHTML = `<svg width="${C.box.w * k}" height="${C.box.h * k}">` + C.nodes.map(n => `<rect x="${n.x * k}" y="${n.y * k}" width="${n.w * k}" height="${Math.max(2, n.h * k)}" rx="1" style="fill:${colorVar((n.k === 'unit' ? S.units[n.id] : S.units[S.pos[n.id].unit] || {}).color)}"/>`).join('') + '<rect class="fr" rx="2"/></svg>';
    miniFrame();
  }
  function miniFrame() {
    const f = mini && mini.querySelector('.fr'); if (!f) return;
    const r = stage.getBoundingClientRect(), v = C.view, k = C.mk;
    // a map of what is on the screen anyway only covers the cards
    mini.hidden = !U.opts.mini || !C.nodes.length || v.x >= -1 && v.y >= -1 && v.x + C.box.w * v.z <= r.width + 1 && v.y + C.box.h * v.z <= r.height + 1;
    f.setAttribute('x', -v.x / v.z * k); f.setAttribute('y', -v.y / v.z * k); f.setAttribute('width', r.width / v.z * k); f.setAttribute('height', r.height / v.z * k);
  }

  // ----- Drag and drop -----
  // what a drop would do: {ok, text, label, run} - the same function answers while dragging and on release
  C.verdict = function (S, src, dst) {
    if (!dst) return null;
    const [sk, sid] = src, [dk, did] = dst;
    const bad = text => ({ ok: false, text });
    if (sk === 'unit') {
      const to = dk === 'unit' ? did : S.pos[did].unit, why = O.cantMoveUnit(S, sid, to);
      if (why) return bad(why);
      const n = O.peopleIn(S, sid, true).length;
      return { ok: true, text: `Pod: ${S.units[to].name}`, label: `${S.units[sid].name} pod: ${S.units[to].name} (${n} ${PJ.plural(n, 'osoba', 'osoby', 'osób')})`, run: s => { s.units[sid].parent = to; s.units[sid].order = O.uid('n').slice(2) * 1; } };
    }
    if (sk === 'person') {
      if (dk === 'pos') {
        const h = O.holder(S, did);
        if (h === sid) return bad('Ta osoba już tu jest');
        if (h) return { ok: true, text: `Zamiast: ${O.pname(h)}`, ask: ['replace', did, sid] };
        return { ok: true, text: `Obejmie: ${S.pos[did].title}`, label: `${O.pname(sid)}: ${S.pos[did].title}`, run: s => O.assign(s, did, sid) };
      }
      return { ok: true, text: `Nowe stanowisko w: ${S.units[did].name}`, ask: ['newpos', did, sid] };
    }
    if (sk === 'many') {
      const ids = sid.split(','), to = dk === 'unit' ? did : S.pos[did].unit, go = ids.filter(x => S.pos[x].unit !== to), t = `${go.length} ${PJ.plural(go.length, 'stanowisko', 'stanowiska', 'stanowisk')}`;
      return go.length ? { ok: true, text: `${t} do: ${S.units[to].name}`, label: `${t} do: ${S.units[to].name}`, run: s => go.forEach(x => O.movePos(s, x, to)) } : bad('Już są w tej jednostce');
    }
    // a position
    const p = S.pos[sid];
    if (dk === 'unit') {
      if (p.unit === did) return bad('Już jest w tej jednostce');
      return { ok: true, text: `Do: ${S.units[did].name}`, label: `${O.posLabel(S, sid)} do: ${S.units[did].name}`, run: s => O.movePos(s, sid, did) };
    }
    if (U.mode === 'jednostki') {
      if (sid === did) return bad('To ta sama osoba');
      if (S.pos[did].unit === p.unit) return { ok: true, text: `Przed: ${O.holder(S, did) ? O.pname(O.holder(S, did)) : S.pos[did].title}`, label: 'Zmieniona kolejność', run: s => { const l = O.posOf(s, p.unit).filter(x => x.id !== sid); l.splice(l.findIndex(x => x.id === did), 0, s.pos[sid]); l.forEach((x, i) => { x.order = i + 1; }); } };
      return { ok: true, text: `Do: ${S.units[S.pos[did].unit].name}`, label: `${O.posLabel(S, sid)} do: ${S.units[S.pos[did].unit].name}`, run: s => O.movePos(s, sid, S.pos[did].unit) };
    }
    const why = O.cantReport(S, sid, did);
    if (why) return bad(why);
    const n = O.below(S, sid).length;
    return { ok: true, text: `Przełożony: ${O.posLabel(S, did)}`, label: `Nowy przełożony: ${O.posLabel(S, did)}${n ? `, zmiana obejmuje też ${n} ${PJ.plural(n, 'podwładnego', 'podwładnych', 'podwładnych')}` : ''}`, run: s => { O.setManager(s, sid, did); } };
  };
  C.startDrag = function (e, src, html) {
    drag = { src, x: e.clientX, y: e.clientY, on: false, html, dst: null };
  };
  function dragMove(e) {
    if (!drag.on) {
      if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < 5) return;
      if (PJ.isPhone()) { PJ.toggleSide(false); PJ.toggleCtx(false); }
      drag.on = true; drag.ghost = document.createElement('div'); drag.ghost.className = 'o1-ghost'; drag.ghost.innerHTML = drag.html + '<span class="o1-ghost-t"></span>';
      document.body.appendChild(drag.ghost); stage.classList.add('is-dragging'); PJ.closeMenu();
    }
    drag.ghost.style.transform = `translate(${e.clientX + 12}px,${e.clientY + 10}px)`;
    drag.ghost.style.display = 'none';
    const under = document.elementFromPoint(e.clientX, e.clientY); drag.ghost.style.display = '';
    const t = under && stage.contains(under) && under.closest('[data-drop]'), key = t ? t.getAttribute('data-drop') : null;
    if (key !== drag.key) {
      world.querySelectorAll('.is-over,.is-bad').forEach(x => x.classList.remove('is-over', 'is-bad'));
      drag.key = key; drag.v = key ? C.verdict(U.S(), drag.src, key.split(/:(.+)/)) : null;
      if (t && drag.v) t.classList.add(drag.v.ok ? 'is-over' : 'is-bad');
      const l = drag.ghost.querySelector('.o1-ghost-t'); l.textContent = drag.v ? drag.v.text : 'Upuść na jednostkę albo osobę'; drag.ghost.setAttribute('data-ok', drag.v ? drag.v.ok : '');
    }
    // near an edge the canvas follows the card
    const r = stage.getBoundingClientRect(), m = 44, dx = e.clientX < r.left + m ? 12 : e.clientX > r.right - m ? -12 : 0, dy = e.clientY < r.top + m ? 12 : e.clientY > r.bottom - m ? -12 : 0;
    if ((dx || dy) && stage.contains(under)) { C.view.x += dx; C.view.y += dy; applyView(); }
  }
  function dragEnd(cancel) {
    const d = drag; drag = null;
    if (!d.on) return false;
    d.ghost.remove(); stage.classList.remove('is-dragging'); world.querySelectorAll('.is-over,.is-bad').forEach(x => x.classList.remove('is-over', 'is-bad'));
    if (cancel || !d.v) return true;
    if (!d.v.ok) { PJ.toast(d.v.text, { tone: 'warn' }); return true; }
    if (d.v.ask) U.ask(d.v.ask); else U.change(d.v.label, d.v.run, d.src[0] === 'person' || d.src[0] === 'many' ? null : { k: d.src[0], id: d.src[1] });
    return true;
  }

  // ----- Mount -----
  // exports work from every view, also before the chart was drawn
  C.use = ui => { U = ui; };
  C.mount = function (host, ui) {
    U = ui; C.host = host; live = new Map();
    host.innerHTML = `<div class="o1-stage" tabindex="0" role="tree" aria-label="Schemat struktury. Strzałki: przejście, Enter: szczegóły">
      <div class="o1-world"><svg class="o1-lines" aria-hidden="true"></svg></div></div>
      <div class="o1-zoom" role="group" aria-label="Powiększenie"><button class="pj-icon-btn" type="button" data-a="zoomout" aria-label="Pomniejsz" data-tip="Pomniejsz" data-kbd="-">${icon('minus')}</button><button class="o1-zoomv" type="button" data-a="zoom100" data-zoom data-tip="Powrót do 100%">100%</button><button class="pj-icon-btn" type="button" data-a="zoomin" aria-label="Powiększ" data-tip="Powiększ" data-kbd="+">${icon('plus')}</button><i></i><button class="pj-icon-btn" type="button" data-a="fit" aria-label="Pokaż całość" data-tip="Pokaż całość" data-kbd="0">${icon('focus')}</button><button class="pj-icon-btn" type="button" data-a="mini" aria-label="Mapa" data-tip="Mapa: widoczna, gdy schemat nie mieści się na ekranie">${icon('layout-columns')}</button></div>
      <div class="o1-mini" data-mini></div>`;
    stage = host.querySelector('.o1-stage'); world = host.querySelector('.o1-world'); svg = host.querySelector('svg.o1-lines'); mini = host.querySelector('[data-mini]');
    stage.addEventListener('wheel', e => {
      e.preventDefault(); const r = stage.getBoundingClientRect();
      if (e.ctrlKey || e.metaKey) C.zoom(Math.exp(-e.deltaY * (e.deltaMode ? .05 : .0045)), e.clientX - r.left, e.clientY - r.top);
      else { C.view.x -= e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX; C.view.y -= e.shiftKey && !e.deltaX ? 0 : e.deltaY; applyView(); }
    }, { passive: false });
    const pick = (e, d) => { let src = d.getAttribute('data-drag').split(/:(.+)/); const S = U.S(), m = Object.keys(U.multi); if (src[0] === 'pos' && U.multi[src[1]] && m.length > 1) src = ['many', m.join(',')]; C.startDrag(e, src, src[0] === 'many' ? `<b>${icon('users')}Zaznaczone: ${m.length}</b>` : src[0] === 'unit' ? `<b>${icon('sitemap')}${esc(S.units[src[1]].name)}</b>` : `<b>${C.av(O.holder(S, src[1]), 'sm')}${esc(O.posLabel(S, src[1]))}</b>`); };
    // cards fill the screen of a phone, so one finger always moves the chart; a finger held on a card picks it up, and lifted in place it opens the menu
    PJ.touch(stage, {
      begin: () => { pan = null; if (drag) dragEnd(true); C.moved = true; },
      pinch: (f, x, y, dx, dy) => { C.view.x += dx; C.view.y += dy; C.zoom(f, x, y); },
      hold: e => {
        const n = e.target.closest('[data-node]'); if (!n || !n.isConnected || e.target.closest('input')) return; const [k, id] = n.getAttribute('data-node').split(/:(.+)/), d = U.edit && e.target.closest('[data-drag]'), at = { x: e.clientX, y: e.clientY };
        pan = null; C.moved = true; stage.focus({ preventScroll: true });
        const menu = () => { U.select({ k, id }, { quiet: true }); U.cardMenu({ getBoundingClientRect: () => new DOMRect(at.x, at.y, 0, 0) }, k, id); };
        if (d) { pick(e, d); drag.menu = menu; n.classList.add('is-held'); } else menu();
      }
    });
    stage.addEventListener('pointerdown', e => {
      if (e.button !== 0 || !e.isPrimary || e.target.closest('input,button,a')) return;
      const d = U.edit && e.pointerType !== 'touch' && e.target.closest('[data-drag]');
      if (d) pick(e, d); else { pan = { x: e.clientX - C.view.x, y: e.clientY - C.view.y, sx: e.clientX, sy: e.clientY }; }
    });
    const open = (k, id) => { if (U.edit) { U.inline = { k, id }; C.render(); } else if (k === 'unit') U.act('branch', id); else C.fit([id], { smooth: true, max: 1.2 }); };
    let tap = {};
    stage.addEventListener('click', e => {
      if (C.moved) { C.moved = false; return; }
      if (e.target.closest('[data-a],input')) return;
      const n = e.target.closest('[data-node]') || e.target.closest('.o1-card');
      stage.focus({ preventScroll: true });
      if (!n) { U.multi = {}; U.select(null); return; }
      const [k, id] = (n.getAttribute('data-node') || n.getAttribute('data-drop')).split(/:(.+)/);
      // not every phone sends a double click; the panel waits for it, because it moves the card from under the finger
      if (e.pointerType === 'touch' && !Object.keys(U.multi).length) {
        clearTimeout(tap.t); if (tap.id === id && e.timeStamp - tap.at < 320) { tap = {}; open(k, id); return; }
        U.select({ k, id }, { quiet: true }); tap = { id, at: e.timeStamp, t: setTimeout(() => { if (U.sel && U.sel.id === id && !U.inline) U.select({ k, id }); }, 330) }; return;
      }
      if (U.edit && k === 'pos' && (e.ctrlKey || e.metaKey || e.shiftKey || e.pointerType === 'touch' && Object.keys(U.multi).length)) { if (!Object.keys(U.multi).length && U.sel && U.sel.k === 'pos') U.multi[U.sel.id] = 1; if (U.multi[id]) delete U.multi[id]; else U.multi[id] = 1; U.sel = null; U.refresh(); return; }
      if (Object.keys(U.multi).length) { U.multi = {}; U.sel = { k, id }; U.refresh(); return; }
      U.select({ k, id });
    });
    stage.addEventListener('dblclick', e => {
      const n = e.target.closest('[data-node]'); if (!n || e.pointerType === 'touch' || e.target.closest('button,input')) return;
      open(...n.getAttribute('data-node').split(/:(.+)/));
    });
    stage.addEventListener('contextmenu', e => { const n = e.target.closest('[data-node]'); if (!n) return; e.preventDefault(); const [k, id] = n.getAttribute('data-node').split(/:(.+)/); U.select({ k, id }); U.cardMenu({ getBoundingClientRect: () => new DOMRect(e.clientX, e.clientY, 0, 0) }, k, id); });
    stage.addEventListener('keydown', onKey);
    world.addEventListener('keydown', e => { if (e.target.matches('[data-inline]')) inlineKey(e); });
    world.addEventListener('focusout', e => { if (e.target.matches('[data-inline]') && U.inline) { closeSug(); const v = e.target.value; if (blocked(v) && !C.parsePos(v.trim()).title) { U.inline = null; C.render(); PJ.toast('Nie dodano stanowiska: brakowało nazwy.', { tone: 'warn' }); return; } commitInline(v, false); } });
    world.addEventListener('input', e => { if (e.target.matches('[data-newpos]')) drawSug(e.target); });
    mini.addEventListener('pointerdown', e => { const go = ev => { const s = mini.querySelector('svg').getBoundingClientRect(), r = stage.getBoundingClientRect(); C.view.x = r.width / 2 - (ev.clientX - s.left) / C.mk * C.view.z; C.view.y = r.height / 2 - (ev.clientY - s.top) / C.mk * C.view.z; applyView(); }; go(e); const up = () => { removeEventListener('pointermove', go); removeEventListener('pointerup', up); }; addEventListener('pointermove', go); addEventListener('pointerup', up); });
    if (window.ResizeObserver) new ResizeObserver(miniFrame).observe(stage);
    C.render();
  };
  addEventListener('pointermove', e => {
    if (drag) { dragMove(e); return; }
    if (!pan) return;
    if (!pan.on && Math.hypot(e.clientX - pan.sx, e.clientY - pan.sy) < 4) return;
    pan.on = true; stage.classList.add('is-panning'); C.view.x = e.clientX - pan.x; C.view.y = e.clientY - pan.y; applyView();
  });
  const lift = (e, cancel) => { if (drag) { const d = drag; if (dragEnd(cancel)) C.moved = true; else if (d.menu && !cancel) d.menu(); } if (pan) { if (pan.on) C.moved = true; pan = null; } if (stage) { stage.classList.remove('is-panning'); world.querySelectorAll('.is-held').forEach(x => x.classList.remove('is-held')); } setTimeout(() => { C.moved = false; }, e.pointerType === 'touch' ? 60 : 0); };
  addEventListener('pointerup', e => lift(e, false)); addEventListener('pointercancel', e => lift(e, true));
  addEventListener('keydown', e => { if (drag && drag.on && e.key === 'Escape') { e.stopPropagation(); dragEnd(true); } }, true);

  // ----- Inline names -----
  // Typing "Tester: ew" lists the accounts that match. Nobody is taken by a guess: with several matches one has to be picked.
  let sug = null;
  function closeSug() { if (sug) { sug.el.remove(); sug = null; } }
  function drawSug(input) {
    const p = C.parsePos(input.value), at = sug ? sug.at : -1, same = sug && sug.who === p.who; closeSug(); input.classList.remove('is-err'); if (!p.who || p.exact) return;
    const S = U.S(), l = p.list.slice(0, 6); sug = { who: p.who, list: l, at: same ? at : l.length === 1 ? 0 : -1, input };
    sug.el = PJ.el(`<div class="o1-results o1-sug" role="listbox">${l.map((x, i) => { const n = O.load(S, x.id), m = O.mainPos(S, x.id); return `<button type="button" role="option" aria-selected="${i === sug.at}" data-sug="${i}">${C.av(x.id)}<span class="o1-who"><b>${esc(x.name)}</b><small>${m ? esc(S.pos[m].title) + ', ma już ' + O.share(n) : 'bez stanowiska'}</small></span></button>`; }).join('')}<div class="o1-hint">${l.length ? (p.list.length > 6 ? `i jeszcze ${p.list.length - 6}, wpisz więcej liter` : l.length > 1 ? 'Wybierz osobę strzałkami albo kliknij' : 'Enter wybiera tę osobę') : `Nie ma konta „${esc(p.who)}”. Enter doda wakat.`}</div></div>`);
    PJ.place(sug.el, input, { gap: 4 });
    sug.el.addEventListener('mousedown', e => { e.preventDefault(); const b = e.target.closest('[data-sug]'); if (b) take(+b.dataset.sug); });
  }
  function take(i) { const x = sug.list[i], p = C.parsePos(sug.input.value); if (!p.title) { sug.input.classList.add('is-err'); PJ.toast('Wpisz nazwę stanowiska przed dwukropkiem.', { tone: 'warn' }); return; } closeSug(); commitInline(p.title + ': ' + x.name, true, x.id); }
  function inlineKey(e) {
    e.stopPropagation();
    if (sug && sug.list.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) { e.preventDefault(); sug.at = Math.max(0, Math.min(sug.list.length - 1, sug.at + (e.key === 'ArrowDown' ? 1 : -1))); sug.el.querySelectorAll('[data-sug]').forEach((b, i) => b.setAttribute('aria-selected', i === sug.at)); return; }
    if (e.key === 'Escape') { closeSug(); U.inline = null; C.render(); stage.focus({ preventScroll: true }); }
    else if (e.key === 'Enter' || e.key === 'Tab') {
      e.preventDefault(); if (sug && sug.at >= 0) { take(sug.at); return; }
      const stop = blocked(e.target.value); if (stop) { e.target.classList.add('is-err'); PJ.toast(stop, { tone: 'warn' }); return; }
      commitInline(e.target.value, e.key === 'Enter'); if (!U.inline) stage.focus({ preventScroll: true });
    }
  }
  // why the text cannot become a position yet
  function blocked(value) {
    const i = U.inline, v = value.trim(); if (!i || i.k !== 'newpos' || !v) return null; const p = C.parsePos(v);
    return !p.title ? 'Wpisz nazwę stanowiska przed dwukropkiem.' : !p.person && p.list.length > 1 ? `Pasuje kilka osób. Wybierz jedną z listy.` : null;
  }
  // people whose name has a word starting with every typed word
  C.matches = function (who) { const w = PJ.fold(who.trim()).split(/\s+/).filter(Boolean); if (!w.length) return []; return PJ.D.people.filter(p => !O.gone(p.id, O.TODAY)).concat(O.M.ext.map(x => O.person(x.id))).filter(p => { const n = PJ.fold(p.name).split(/[\s-]+/); return w.every(x => n.some(y => y.indexOf(x) === 0)); }).sort((a, b) => a.name.localeCompare(b.name, 'pl')); };
  // "Tester: Ewa Wiśniewska" adds the position and puts the person on it, when the text points at exactly one account
  C.parsePos = function (text) {
    const i = text.indexOf(':'), title = (i < 0 ? text : text.slice(0, i)).trim(), who = i < 0 ? '' : text.slice(i + 1).trim(), list = C.matches(who), exact = list.filter(p => PJ.fold(p.name) === PJ.fold(who)), one = exact.length === 1 ? exact[0] : list.length === 1 ? list[0] : null;
    return { title, who, list, exact: exact.length === 1, person: one ? one.id : null };
  };
  C.roleFor = function (S, title) { const f = PJ.fold(title), l = O.vals(S.roles).filter(r => r.active); const h = l.filter(r => f.indexOf(PJ.fold(r.name.split(' ')[0]).slice(0, 6)) >= 0)[0]; return h ? h.id : 'specjalista'; };
  function commitInline(value, again, person) {
    const i = U.inline, v = value.trim(); U.inline = null;
    if (!i) return;
    const S = U.S();
    if (i.k === 'unit') { if (v && v !== S.units[i.id].name) U.change('Nazwa: ' + v, s => { s.units[i.id].name = v; }); else C.render(); return; }
    if (i.k === 'pos') { if (v && v !== S.pos[i.id].title) U.change('Nazwa: ' + v, s => { s.pos[i.id].title = v; }); else C.render(); return; }
    if (!v) { C.render(); return; }
    const p = C.parsePos(v), id = O.uid('p'); if (person) p.person = person;
    U.change('Nowe stanowisko: ' + p.title, s => {
      s.pos[id] = { id, unit: i.unit, title: p.title, role: C.roleFor(s, p.title), staff: false, reports: null, functional: [], order: O.uid('n').slice(2) * 1 };
      if (i.head) s.units[i.unit].head = id;
      if (p.person) O.assign(s, id, p.person);
    });
    if (p.who && !p.person) PJ.toast(p.list.length ? `Do „${p.who}” pasuje kilka osób. Stanowisko dodane jako wakat.` : `Nie ma konta „${p.who}”. Stanowisko dodane jako wakat.`, { tone: 'warn', action: { label: 'Wskaż osobę', run: () => U.ask(['replace', id, null]) } });
    if (again) { U.inline = { k: 'newpos', unit: i.unit }; C.render(); }
  }

  // ----- Keyboard: arrows walk the picture, the rest edits -----
  function onKey(e) {
    if (e.target !== stage) return;
    const mod = e.ctrlKey || e.metaKey;
    if (mod || e.altKey) return;
    if (e.key === 'Escape' && (Object.keys(U.multi).length || U.focus)) { e.preventDefault(); if (Object.keys(U.multi).length) { U.multi = {}; U.refresh(); } else U.act('branch', ''); return; }
    const S = U.S(), sel = U.sel, cur = sel && (C.byId[sel.id] ? sel.id : sel.k === 'pos' && S.pos[sel.id] ? S.pos[sel.id].unit : null), n = cur && C.byId[cur];
    const go = id => { if (id) { U.select({ k: C.byId[id].k, id }); C.reveal(id); } };
    const par = id => { const x = C.edges.filter(z => z[1].id === id)[0]; return x ? x[0].id : null; };
    const sib = d => { const p = par(cur), l = p ? C.byId[p].kids : C.nodes.filter(x => x.depth === 0), i = l.findIndex(x => x.id === cur); return l[i + d] ? l[i + d].id : null; };
    const K = { '+': () => C.zoom(1.2), '=': () => C.zoom(1.2), '-': () => C.zoom(1 / 1.2), '0': () => C.fit(null, { smooth: true }) };
    if (K[e.key]) { e.preventDefault(); K[e.key](); return; }
    if (/^Arrow/.test(e.key)) {
      e.preventDefault();
      if (!n) { go(C.nodes[0] && C.nodes[0].id); return; }
      const deep = n.depth >= 1 && !U.opts.horiz;
      if (e.key === 'ArrowUp') go(deep ? sib(-1) || par(cur) : par(cur)); else if (e.key === 'ArrowDown') go(n.kids[0] ? n.kids[0].id : deep ? sib(1) : null);
      else if (e.key === 'ArrowLeft') go(sib(-1) || par(cur)); else go(sib(1)); return;
    }
    if (e.key === 'Enter' && n && !U.edit) { PJ.toggleCtx(true); return; }
    if (e.key === ' ' && n && n.total) { e.preventDefault(); U.act('fold', cur); return; }
    if (!U.edit || !sel) return;
    if (e.key === 'F2') { e.preventDefault(); U.inline = { k: sel.k, id: sel.id }; C.render(); }
    else if (e.key === 'Enter' && n) { e.preventDefault(); if (n.k === 'unit') U.act('inlinepos', cur); else U.act('addreport', cur); }
    else if (e.key === 'Tab' && n && n.k === 'unit' && !e.shiftKey) { e.preventDefault(); U.act('addchild', cur); }
    else if (e.key === 'Delete' || e.key === 'Backspace') { e.preventDefault(); U.act(sel.k === 'unit' ? 'delunit' : 'delpos', sel.id); }
  }

  // ----- The picture as a file: a plain SVG without the page styles -----
  C.svgOf = function (S, o) {
    o = o || {};
    const keep = { mode: U.mode, collapsed: U.collapsed, edit: U.edit, expanded: U.expanded, peek: U.peek, focus: U.focus, inline: U.inline, horiz: U.opts.horiz }, sFn = U.S, view = { level: C.level, rows: C.rows };
    U.mode = o.mode || U.mode; U.collapsed = {}; U.edit = false; U.focus = null; U.peek = {}; U.inline = null; U.opts.horiz = !!o.horiz; U.expanded = {}; O.vals(S.units).forEach(u => { U.expanded[u.id] = 1; }); U.S = () => S;
    C.compose(1600, 1130, { level: 2 }); // the proportions of a landscape page
    const nodes = C.nodes, edges = C.edges, box = C.box;
    const AV = ['#6a7196', '#818cf8', '#60a5fa', '#34d399', '#fbbf24', '#a78bfa', '#f472b6', '#38bdf8', '#fb7185'], light = o.theme !== 'dark';
    const T = light ? { bg: '#ffffff', card: '#ffffff', line: '#c3c8dc', text: '#141833', sub: '#5b6285', head: '#f3f4fb' } : { bg: '#050818', card: '#141836', line: '#2f3668', text: '#e8ebf5', sub: '#a0a8c8', head: '#111535' };
    const cut = (t, n) => esc(t.length > n ? t.slice(0, n - 1) + '…' : t);
    const row = (x, y, w, p, big) => { const h = O.holder(S, p.id), pr = O.person(h), r = big ? 14 : 9, name = o.names === false ? p.title : O.pname(h); return `<circle cx="${x + 12 + r}" cy="${y + (big ? 20 : 14)}" r="${r}" fill="${pr ? AV[pr.av] : 'none'}" fill-opacity=".22" stroke="${pr ? AV[pr.av] : T.sub}"${pr ? '' : ' stroke-dasharray="3 2"'}/>` + (pr && o.names !== false ? `<text x="${x + 12 + r}" y="${y + (big ? 24 : 17)}" font-size="${big ? 10 : 7}" text-anchor="middle" fill="${T.text}" font-weight="700">${esc(pr.initials)}</text>` : '') + `<text x="${x + 20 + r * 2}" y="${y + (big ? 18 : 18)}" font-size="${big ? 12.5 : 11}" font-weight="${big ? 700 : 600}" fill="${T.text}">${cut(name, big ? 24 : o.names === false ? 28 : 18)}</text>` + (big && o.names !== false ? `<text x="${x + 20 + r * 2}" y="${y + 32}" font-size="10" fill="${T.sub}">${cut(p.title, 30)}</text>` : o.names === false ? '' : `<text x="${x + w - 10}" y="${y + 18}" text-anchor="end" font-size="8.5" fill="${T.sub}">${cut(p.title, 16)}</text>`); };
    let g = edges.map(e => `<path d="${pathOf(e)}" fill="none" stroke="${T.line}" stroke-width="1.5"/>`).join('');
    nodes.forEach(n => {
      const u = n.k === 'unit' ? S.units[n.id] : S.units[S.pos[n.id].unit], c = AV[(u && u.color) || 1];
      g += `<rect x="${n.x}" y="${n.y}" width="${n.w}" height="${n.h}" rx="10" fill="${T.card}" stroke="${T.line}"/><rect x="${n.x}" y="${n.y + 8}" width="4" height="${n.h - 16}" rx="2" fill="${c}"/>`;
      if (n.k === 'pos') { g += row(n.x, n.y + 7, n.w, S.pos[n.id], true); return; }
      const cnt = O.peopleIn(S, u.id, true).length;
      g += `<text x="${n.x + 14}" y="${n.y + 18}" font-size="9" fill="${T.sub}">${esc((S.types[u.type] || {}).name || '')}</text><text x="${n.x + n.w - 10}" y="${n.y + 18}" text-anchor="end" font-size="9" fill="${T.sub}">${cnt} ${PJ.plural(cnt, 'osoba', 'osoby', 'osób')}</text><text x="${n.x + 14}" y="${n.y + 36}" font-size="13" font-weight="800" fill="${T.text}">${cut(u.name, 30)}</text>`;
      let y = n.y + headH(u) - 2; C.rowsOf(S, u).forEach(r => { const big = r.tag === 'head'; g += row(n.x, y, n.w, r.p, big); y += big ? 44 : 28; });
    });
    const foot = `${PJ.D.org.name} · stan na ${O.fmt(o.day || O.TODAY)}`;
    const out = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-24 -24 ${box.w + 48} ${box.h + 78}" width="${box.w + 48}" height="${box.h + 78}" font-family="Manrope, Arial, sans-serif"><rect x="-24" y="-24" width="${box.w + 48}" height="${box.h + 78}" fill="${T.bg}"/>${g}<text x="0" y="${box.h + 36}" font-size="11" fill="${T.sub}">${esc(foot)}</text></svg>`;
    U.mode = keep.mode; U.collapsed = keep.collapsed; U.edit = keep.edit; U.expanded = keep.expanded; U.peek = keep.peek; U.focus = keep.focus; U.inline = keep.inline; C.level = view.level; C.rows = view.rows; U.opts.horiz = keep.horiz; U.S = sFn;
    if (stage && stage.isConnected) C.render();
    return out;
  };
  C.focusStage = () => stage && stage.focus({ preventScroll: true });
  C.inlineNew = (k, o) => { U.inline = Object.assign({ k }, o); C.render(); };
})();
