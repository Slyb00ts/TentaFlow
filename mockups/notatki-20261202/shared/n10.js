// ===== File: n10.js - N10 Telefon: four phone frames, each a shell of its own; sheets, drawn keyboard, scope chips, graph search and node sheet =====
//
// Classic script, no dependencies. Load after shared/notatki.js.
// Every .screen-frame[data-np-frame] gets a copy of <template id="np-app"> and its own controller from NT.initShell.
// The phone additions (np-*) are applied to all four shells alike, so each frame is the same app in a different state:
//   lista   list zone, scope chips, sections in a top sheet
//   edytor  a note with the toolbar docked above the drawn keyboard and the context sheet half open
//   graf    2D map (NT.miniGraph, scope "all") with search, filter sheet and a node sheet
//   paleta  the palette as a full-height sheet with results
// Nothing here runs on a timer.
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA, doc = document, tpl = doc.getElementById('np-app');
  if (!NT || !D || !tpl) return;
  var esc = NT.esc, icon = NT.icon, fold = NT.fold, plural = NT.plural;
  function $(sel, root) { return (root || doc).querySelector(sel); }
  function $$(sel, root) { return Array.prototype.slice.call((root || doc).querySelectorAll(sel)); }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  function isHand(n) { return n.id.charCodeAt(0) !== 103 && !n.trashed; }  // generated ids start with "g"

  // =============================================================================
  // Sheets: one helper for the top sheet, the context sheet and the two graph sheets
  // =============================================================================
  function sheetOf(S, name) { return $('[data-np-sheet="' + name + '"]', S.app); }
  function isOpen(el) { return !!el && el.getAttribute('data-open') === 'true'; }
  function paintSheet(S, el, open) {
    var host = el.parentNode, name = el.getAttribute('data-np-sheet');
    el.setAttribute('data-open', open ? 'true' : 'false');
    el.inert = !open;
    if (host.classList.contains('np-sheet-host')) host.toggleAttribute('data-open', $$(':scope > .np-sheet[data-open="true"]', host).length > 0);
    $$('[data-np-open="' + name + '"]', S.app).forEach(function (b) { b.setAttribute('aria-expanded', open ? 'true' : 'false'); });
  }
  function setSheet(S, name, open, snap) {
    var el = sheetOf(S, name);
    if (!el) return;
    // the context sheet follows the zone of the shell, so the shared toggles and Esc keep working
    if (name === 'ctx') { if (snap) el.setAttribute('data-snap', snap); if (open !== (S.root.getAttribute('data-zone') === 'ctx')) S.toggleCtx(open); return; }
    if (open) $$(':scope > .np-sheet[data-open="true"]', el.parentNode).forEach(function (o) { if (o !== el) paintSheet(S, o, false); });
    if (snap) el.setAttribute('data-snap', snap);
    paintSheet(S, el, open);
    if (S.np.onSheet) S.np.onSheet(name, open);
  }
  function peekOf(el) { return parseFloat(getComputedStyle(el).getPropertyValue('--np-peek')) || 300; }
  function bindGrab(S, grab) {
    var name = grab.getAttribute('data-np-grab'), el = sheetOf(S, name);
    function toggle() { setSheet(S, name, true, el.getAttribute('data-snap') === 'full' ? 'half' : 'full'); if (S.np.onSheet) S.np.onSheet(name, true); }
    grab.addEventListener('pointerdown', function (e) {
      if (e.button) return;
      var h = el.offsetHeight, half = h - peekOf(el), base = el.getAttribute('data-snap') === 'full' ? 0 : half, startY = e.clientY, y = base, moved = false;
      grab.setPointerCapture(e.pointerId);
      el.classList.add('is-dragging');
      function move(ev) {
        y = clamp(base + ev.clientY - startY, 0, h);
        if (Math.abs(ev.clientY - startY) > 4) moved = true;
        el.style.transform = 'translateY(' + y + 'px)';
      }
      function up() {
        grab.removeEventListener('pointermove', move); grab.removeEventListener('pointerup', up); grab.removeEventListener('pointercancel', up);
        el.classList.remove('is-dragging');
        el.style.transform = '';
        if (!moved) toggle();
        else if (y > half + (h - half) / 2) setSheet(S, name, false);
        else { setSheet(S, name, true, y < half / 2 ? 'full' : 'half'); if (S.np.onSheet) S.np.onSheet(name, true); }
      }
      grab.addEventListener('pointermove', move); grab.addEventListener('pointerup', up); grab.addEventListener('pointercancel', up);
    });
    grab.addEventListener('keydown', function (e) { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggle(); } });
  }

  // =============================================================================
  // Lista: scope chips and the scope button
  // =============================================================================
  function setupList(S) {
    var chips = $('[data-np="chips"]', S.root), nameEl = $('[data-np="scope-name"]', S.root), countEl = $('[data-np="scope-count"]', S.root);
    var items = [['view:all', 'Wszystkie'], ['view:pinned', 'Przypięte'], ['view:recent', 'Ostatnie']]
      .concat(D.folders.filter(function (f) { return !f.parent; }).map(function (f) { return ['folder:' + f.id, f.name]; }))
      .concat(D.tags.map(function (t) { return ['tag:' + t.id, t.id, 'tag']; }));
    function sync() {
      var main = S.listByName.main;
      if (!main || !chips) return;
      chips.innerHTML = items.map(function (it) {
        return '<button class="np-chip' + (it[0] === main.scope ? ' active' : '') + '" type="button" data-scope="' + it[0] + '"' + (it[2] ? ' data-kind="tag"' : '') + ' aria-pressed="' + (it[0] === main.scope) + '"><span>' +
          esc(it[1]) + (it[0] === 'view:recent' ? '' : '<i>' + D.fmtInt(D.count(it[0])) + '</i>') + '</span></button>';
      }).join('');
      nameEl.textContent = D.scopeLabel(main.scope);
      countEl.textContent = D.fmtInt(main.items.length);
      var on = $('.np-chip.active', chips);
      if (on) chips.scrollLeft = clamp(on.offsetLeft - chips.offsetLeft - 12, 0, chips.scrollWidth);
    }
    S.np.syncList = sync;
    sync();
  }

  // =============================================================================
  // Edytor: the drawn keyboard and what it replaces
  // =============================================================================
  var KEYS = ['qwertyuiop', 'asdfghjkl', 'zxcvbnm'];
  function setupKeyboard(S) {
    var kbd = $('[data-np="kbd"]', S.root);
    function row(html) { return '<div class="np-kbd-row">' + html + '</div>'; }
    function keys(s) { return s.split('').map(function (c) { return '<span class="np-key">' + c + '</span>'; }).join(''); }
    kbd.innerHTML = row(keys(KEYS[0])) + row(keys(KEYS[1])) +
      row('<span class="np-key is-mod">' + icon('chevron-u') + '</span><span class="np-key is-gap"></span>' + keys(KEYS[2]) + '<span class="np-key is-gap"></span><span class="np-key is-mod">' + icon('arrow-l') + '</span>') +
      row('<span class="np-key is-mod">123</span><span class="np-key is-mod">,</span><span class="np-key is-space">polski</span><span class="np-key is-mod">.</span><span class="np-key is-mod is-wide">' + icon('enter') + '</span>');
    S.np.setKbd = function (on) { S.app.setAttribute('data-np-kbd', on ? 'on' : 'off'); };
    S.np.setKbd(false);
    // a tap into the text brings the keyboard up, like the system would
    S.root.addEventListener('focusin', function (e) {
      var t = e.target;
      if (t.isContentEditable && t.closest('[data-nt="body"], [data-nt="title"]')) S.np.setKbd(true);
    });
  }

  // =============================================================================
  // Graf: search, kind filter, node sheet on top of NT.miniGraph
  // =============================================================================
  var KIND_NAME = { note: 'notatka', tag: 'tag', project: 'projekt', person: 'osoba' };
  function setupGraph(S) {
    var stage = $('[data-np="graph"]', S.root), host = $('[data-np="graph-host"]', stage), marks = $('[data-np="graph-marks"]', stage);
    var input = $('[data-np="graph-q"]', stage), clear = $('[data-np="graph-clear"]', stage), suggest = $('[data-np="graph-suggest"]', stage), badge = $('[data-np="filter-badge"]', stage);
    var body = $('[data-np="node-body"]', stage), ctl = null, sel = null, off = {}, kinds = ['note', 'tag', 'project'], tapped = false;
    function keyOf(n) { return n.kind + ':' + n.ref; }
    function nodes() { return ctl ? ctl.nodes() : []; }
    function find(key) { return nodes().filter(function (n) { return keyOf(n) === key; })[0] || null; }
    function ensure() {
      if (!stage.getClientRects().length) return false;
      if (!ctl) {
        // on a phone a tap shows the node sheet first; the note opens from the sheet
        ctl = NT.miniGraph(host, { shell: S, scope: 'all', kinds: kinds, onNode: function (n) { tapped = true; select(keyOf(n)); return false; } });
        ctl.setNote(null);
        ['note', 'tag', 'project'].forEach(function (k) { var el = $('[data-np-kcount="' + k + '"]', stage); if (el) el.textContent = nodes().filter(function (n) { return n.kind === k; }).length; });
        if (window.ResizeObserver) new ResizeObserver(paint).observe(host);
      }
      return true;
    }
    // The ring of the selected node is drawn over the canvas from the node positions the graph exposes.
    function paint() {
      var cur = sel && find(sel);
      marks.innerHTML = cur ? '<i class="np-ring" style="left:' + cur.px + 'px;top:' + cur.py + 'px"></i>' : '';
    }
    // the selected node keeps its neighbourhood lit, like a node under the pointer
    function light(n) { ctl.highlight(n ? (n.kind === 'note' ? n.ref : n.kind + ':' + n.ref) : null); }
    function refit() {
      // the map keeps clear of an open sheet, unless the sheet takes most of the zone anyway
      var open = $$('.np-sheet[data-open="true"]', stage)[0], cover = open ? (open.getAttribute('data-snap') === 'full' ? open.offsetHeight : peekOf(open)) : 0;
      stage.style.setProperty('--np-graph-bottom', cover && cover < stage.clientHeight * 0.6 ? (cover - 12) + 'px' : '0px');
      if (!ctl) return;
      ctl.redraw();
      var cur = sel && find(sel);
      light(cur);
      paint();
    }
    function neighbours(n) {
      var out = [];
      function add(kind, ref) { var k = kind + ':' + ref, x = find(k); if (x && !off[kind] && out.indexOf(x) < 0) out.push(x); }
      if (n.kind === 'note') {
        var note = D.note(n.ref);
        D.outgoing(n.ref).concat(D.incoming(n.ref)).forEach(function (id) { add('note', id); });
        if (note.project) add('project', note.project);
        note.tags.forEach(function (t) { add('tag', t); });
      } else {
        D.notes.forEach(function (x) { if (isHand(x) && (n.kind === 'tag' ? x.tags.indexOf(n.ref) >= 0 : x.project === n.ref)) add('note', x.id); });
      }
      return out;
    }
    function renderNode(n) {
      var near = neighbours(n), title, meta, text = '', action;
      if (n.kind === 'note') {
        var note = D.note(n.ref);
        title = note.title || 'Bez tytułu'; meta = D.folderPath(note.folder).join(' / ') + ' · ' + D.fmtDate(note.modified); text = note.excerpt;
        action = '<button class="btn btn-primary" type="button" data-np-act="open">' + icon('file-text') + 'Otwórz notatkę</button>';
      } else if (n.kind === 'tag') {
        title = '#' + n.ref; meta = 'tag · ' + D.fmtInt(D.count('tag:' + n.ref)) + ' notatek';
        action = '<button class="btn btn-primary" type="button" data-np-act="scope">' + icon('list') + 'Pokaż notatki z tagiem</button>';
      } else {
        var p = D.project(n.ref);
        title = p.code + ' · ' + p.name; meta = 'projekt · Twoja rola: ' + p.role;
        action = '<button class="btn btn-primary" type="button" data-np-act="scope">' + icon('list') + 'Pokaż notatki projektu</button>';
      }
      body.innerHTML = '<div class="np-node-head"><span class="nt-kdot" data-kind="' + n.kind + '"></span><div class="np-node-title"><b>' + esc(title) + '</b><span>' + esc(meta) + '</span></div>' +
        '<button class="nt-icon-btn" type="button" data-np-close="graph-node" aria-label="Zamknij szczegóły">' + icon('x') + '</button></div>' +
        (text ? '<p class="np-node-ex">' + esc(text) + '</p>' : '') + '<div class="np-node-acts">' + action + '</div>' +
        '<div class="np-node-links"><div class="nt-ctx-sec-title">' + icon('graph') + 'Połączenia<span class="n">' + near.length + '</span></div>' +
        (near.length ? near.map(function (x) {
          return '<button class="nt-linkrow" type="button" data-np-node="' + esc(keyOf(x)) + '"><i class="nt-kdot" data-kind="' + x.kind + '"></i><span>' + esc(x.label) + '</span><span class="m">' + KIND_NAME[x.kind] + '</span></button>';
        }).join('') : '<div class="nt-ctx-none" style="padding:4px 8px">Ten węzeł nie ma połączeń z widocznymi rodzajami.</div>') + '</div>';
      body.scrollTop = 0;
    }
    function select(key) {
      var n = find(key);
      if (!n) return;
      sel = key;
      renderNode(n);
      suggest.hidden = true;
      setSheet(S, 'graph-node', true, 'half');
    }
    // A finger is wider than a node: a tap that misses every node by less than 22 px still picks the nearest one,
    // and a tap on empty space puts the sheet away.
    host.addEventListener('click', function (e) {
      if (!ctl || e.target !== ctl.canvas) return;
      if (tapped) { tapped = false; return; }
      var r = ctl.canvas.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top, best = null, bd = 22;
      nodes().forEach(function (n) { var d = Math.hypot(n.px - x, n.py - y); if (d < bd) { bd = d; best = n; } });
      if (best) select(keyOf(best)); else setSheet(S, 'graph-node', false);
    });
    function matches(q) {
      var f = fold(q.trim());
      if (!f) return [];
      return nodes().filter(function (n) { return !off[n.kind] && fold(n.label).indexOf(f) >= 0; }).sort(function (a, b) { return b.deg - a.deg; }).slice(0, 5);
    }
    function renderSuggest() {
      var q = input.value, list = matches(q);
      clear.hidden = !q;
      suggest.hidden = !q.trim();
      suggest.innerHTML = list.length ? list.map(function (n) {
        return '<button type="button" role="option" data-np-node="' + esc(keyOf(n)) + '"><i class="nt-kdot" data-kind="' + n.kind + '"></i><span>' + esc(n.label) + '</span><span class="m">' + KIND_NAME[n.kind] + '</span></button>';
      }).join('') : '<div class="np-suggest-none">Brak węzłów pasujących do „' + esc(q.trim()) + '”.</div>';
    }
    input.addEventListener('input', renderSuggest);
    input.addEventListener('keydown', function (e) {
      if (e.key !== 'Enter') return;
      var first = matches(input.value)[0];
      if (first) { e.preventDefault(); input.value = first.label; clear.hidden = false; select(keyOf(first)); }
    });
    stage.addEventListener('click', function (e) {
      var t = e.target, el;
      if ((el = t.closest('[data-np-node]'))) {
        var key = el.getAttribute('data-np-node'), n = find(key);
        if (el.closest('.np-suggest') && n) { input.value = n.label; clear.hidden = false; }
        select(key);
      } else if (t.closest('[data-np="graph-clear"]')) { input.value = ''; renderSuggest(); input.focus(); }
      else if ((el = t.closest('[data-np-act]'))) {
        var cur = sel && find(sel);
        if (!cur) return;
        if (el.getAttribute('data-np-act') === 'open') S.openNote(cur.ref);
        else S.setScope(cur.kind + ':' + cur.ref);
      } else if ((el = t.closest('[data-np-kind]'))) {
        var kind = el.getAttribute('data-np-kind'), count = 0;
        off[kind] = !off[kind];
        el.setAttribute('aria-checked', off[kind] ? 'false' : 'true');
        Object.keys(off).forEach(function (k) { if (off[k]) count++; });
        badge.hidden = !count;
        badge.textContent = count;
        kinds.length = 0;
        ['note', 'tag', 'project'].forEach(function (k) { if (!off[k]) kinds.push(k); });
        if (sel && off[sel.split(':')[0]]) sel = null;
        if (!suggest.hidden) renderSuggest();
        ctl.setNote(null);
        refit();
      }
    });
    S.np.onSheet = function (name, open) {
      if (name !== 'graph-node' && name !== 'graph-filter') return;
      if (name === 'graph-node' && !open) sel = null;
      if (name === 'graph-filter' && open) sel = null;
      refit();
    };
    S.np.graph = { ensure: ensure, select: select, refit: refit, nodes: nodes };
  }

  // =============================================================================
  // One shell: additions shared by all four frames
  // =============================================================================
  function enhance(S) {
    S.np = {};
    setupList(S);
    setupKeyboard(S);
    setupGraph(S);
    $$('[data-np-grab]', S.app).forEach(function (g) { bindGrab(S, g); });
    S.app.addEventListener('click', function (e) {
      var t = e.target, el;
      if ((el = t.closest('[data-np-open]'))) { var name = el.getAttribute('data-np-open'); setSheet(S, name, !isOpen(sheetOf(S, name)), name === 'graph-filter' ? 'full' : 'half'); return; }
      if ((el = t.closest('[data-np-close]'))) { setSheet(S, el.getAttribute('data-np-close'), false); return; }
      if (t.closest('[data-np-kbd-set]')) { S.np.setKbd(false); if (doc.activeElement && S.root.contains(doc.activeElement)) doc.activeElement.blur(); return; }
      // choosing a scope or a mode in the top sheet is the end of that sheet
      if (t.closest('.np-sheet.is-top [data-scope], .np-sheet.is-top [data-mode-set]')) setSheet(S, 'scopes', false);
    });
  }
  function syncShell(S) {
    var zone = S.root.getAttribute('data-zone'), mode = S.root.getAttribute('data-mode'), ctx = sheetOf(S, 'ctx');
    if (ctx) paintSheet(S, ctx, zone === 'ctx');
    if (zone === 'side') setSheet(S, 'graph-node', false);
    if (zone !== 'side') setSheet(S, 'scopes', false);
    if ((zone !== 'work' && zone !== 'ctx') || mode === 'graf' || mode === 'szukaj') S.np.setKbd(false);
    if (mode === 'graf' && S.np.graph.ensure()) S.np.graph.refit();
  }
  NT.on('layout', function (d, S) { if (S && S.np) syncShell(S); });
  NT.on('mode', function (mode, S) { if (S && S.np) syncShell(S); });
  NT.on('list', function (d, S) { if (S && S.np && d.name === 'main' && S.np.syncList) S.np.syncList(); });
  NT.on('note:open', function (n, S) {
    if (!S || !S.np) return;
    if (!n || n.trashed || (n.sharedWithMe && n.sharedWithMe.role === 'read')) S.np.setKbd(false);
  });
  // the palette is built on first use; on a phone it gets a "cancel" instead of the Esc hint
  NT.on('palette', function (open, S) {
    if (!open || !S || !S.np) return;
    var row = $('.nt-pal-input', S.app);
    if (!row || $('.np-pal-cancel', row)) return;
    var b = doc.createElement('button');
    b.type = 'button'; b.className = 'np-pal-cancel'; b.textContent = 'Anuluj';
    b.addEventListener('click', function () { S.closePalette(); });
    row.appendChild(b);
  });
  doc.addEventListener('keydown', function (e) {
    var S = NT.active;
    if (e.key !== 'Escape' || !S || !S.np) return;
    var open = $$('.np-sheet[data-open="true"]', S.app).filter(function (el) { return el.getAttribute('data-np-sheet') !== 'ctx'; })[0];
    if (open) setSheet(S, open.getAttribute('data-np-sheet'), false);
  });

  // =============================================================================
  // Boot: one shell per frame, then the state each frame shows
  // =============================================================================
  var shells = {};
  $$('[data-np-frame]').forEach(function (frame) {
    var app = $('.app', frame);
    app.appendChild(tpl.content.cloneNode(true));
    var S = NT.initShell($('.nt-shell', app));
    enhance(S);
    shells[frame.getAttribute('data-np-frame')] = S;
  });
  if (shells.lista) { shells.lista.setMode('notatki'); shells.lista.setZone('side'); }
  if (shells.edytor) {
    var E = shells.edytor;
    E.openNote('n-euvic');
    E.setCtxTab('links');
    E.np.setKbd(true);
    setSheet(E, 'ctx', true, 'half');
  }
  if (shells.graf) {
    var G = shells.graf;
    G.setMode('graf');
    if (G.np.graph.ensure()) G.np.graph.select('note:n-arch');
  }
  if (shells.paleta) {
    var P = shells.paleta;
    P.setMode('notatki'); P.setZone('side');
    P.openPalette('prze');
    // the gallery is a page of four apps: the palette of the last one must not hold the keyboard focus of the page
    if (doc.activeElement && doc.activeElement.blur) doc.activeElement.blur();
  }
  Object.keys(shells).forEach(function (k) { syncShell(shells[k]); });
})();
