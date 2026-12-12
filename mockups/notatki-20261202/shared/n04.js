// ===== File: n04.js - N04 Graf: binds the WebGL engine (shared/graf.js) to the Notatki shell: filters, search, details, timeline, node list =====
//
// Classic script, no dependencies. Load after shared/notatki.js and shared/graf.js.
// The graph is the content of the special tab @graf of the shell. The page owns exactly one engine instance
// and therefore one WebGL context: the neighbourhood view is the same engine narrowed by a depth filter, and
// its preview in the context panel is drawn on a 2D canvas. While a note tab is on screen the engine is
// suspended, not destroyed, so coming back to the Graf tab shows the same camera, selection and filters.
//
// URL parameters (mockup): ?n=1000|3000|10000|20000 graph scale, ?seed=N another deterministic graph,
//   ?fresh=1 forget remembered layouts first, ?nogl=1 show the state without WebGL2. ?view=phone and ?reset=1
//   belong to notatki.js.
// window.NT04 = { view, state, load(n), runBench() } is exposed for the verification scripts.
(function () {
  'use strict';

  var NT = window.NT, G = window.NtGraph;
  var S = NT && NT.shells && NT.shells[0];
  if (!S || !G) return;

  var doc = document, root = S.root;
  var params = new URLSearchParams(location.search);
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var NBSP = ' ';
  var KIND_KEY = G.KINDS;
  var KIND_MANY = ['Notatki', 'Osoby', 'Firmy', 'Tematy', 'Projekty', 'Tagi'];
  var KIND_ONE = ['Notatka', 'Osoba', 'Firma', 'Temat', 'Projekt', 'Tag'];
  var KIND_ICON = ['note', 'user', 'building', 'bulb', 'folder', 'hash'];
  var EDGE_MANY = ['Linki między notatkami', 'Wzmianki', 'Relacje', 'Podobne notatki', 'Podpięcia do projektu', 'Mosty do projektów'];
  var COLOR_NAME = { kind: 'rodzaj', group: 'folder', owner: 'właściciel', project: 'projekt' };
  var LEGEND_TITLE = { kind: 'Rodzaje', group: 'Foldery i projekty', owner: 'Właściciele', project: 'Projekty' };
  var SCALES = [1000, 3000, 10000, 20000];
  var PAD_WIDE = { top: 62, right: 60, bottom: 62, left: 28 };
  var PAD_NARROW = { top: 58, right: 16, bottom: 58, left: 16 };
  var PLAY_MS = 8000;
  var ROWS_PER_KIND = 8;

  var esc = NT.esc, icon = NT.icon, plural = NT.plural;
  var cache = {};
  function $(name) { return cache[name] || (cache[name] = doc.querySelector('[data-g="' + name + '"]')); }
  function all(sel) { return Array.prototype.slice.call(doc.querySelectorAll(sel)); }
  function fmt(v) { return String(Math.round(v)).replace(/\B(?=(\d{3})+(?!\d))/g, NBSP); }
  function ms(v) { return v.toFixed(1).replace('.', ','); }
  function setText(el, text) { if (el && el.textContent !== text) el.textContent = text; }
  function inGraphMode() { return root.getAttribute('data-mode') === 'graf'; }
  function setSeg(name, value) {
    all('[data-g="' + name + '"] [data-v]').forEach(function (b) {
      var on = b.getAttribute('data-v') === String(value);
      b.classList.toggle('active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
  }

  if (params.get('nogl') === '1') {
    // Mockup state switch: behave like a browser without WebGL2.
    var nativeGetContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type) { return type === 'webgl2' ? null : nativeGetContext.apply(this, arguments); };
  }
  if (params.has('fresh')) G.clearLayoutCache();

  var canvas = $('canvas');
  var view = G.mount(canvas, { unsupportedMessage: false, padding: PAD_WIDE });
  var graph = null;
  var folded = null;
  var lastStats = null;

  var st = {
    n: 3000,
    kinds: [true, true, true, true, true, true],
    edges: [true, true, true, true, true, true],
    group: null, project: null, owners: {}, tags: {},
    from: null, to: null, weight: 0, depth: 0, bridges: 'on', color: 'kind',
    sel: -1, anchor: -1, pathFrom: -1, path: null, picking: false,
    time: null, playing: false, hoodDepth: 1, expanded: {}, userPaused: false, layoutRunning: false, loadStart: 0
  };

  // ----- data -----------------------------------------------------------------------------------

  function resetFilters() {
    st.kinds = [true, true, true, true, true, true];
    st.edges = [true, true, true, true, true, true];
    st.group = null;
    st.project = null;
    st.owners = {};
    st.tags = {};
    st.from = null;
    st.to = null;
    st.weight = 0;
    st.depth = 0;
    st.bridges = 'on';
  }

  function load(n) {
    stopPlay();
    st.n = n;
    st.loadStart = performance.now();
    graph = G.generate({ nodes: n, seed: params.has('seed') ? Number(params.get('seed')) : undefined });
    folded = null;
    resetFilters();
    st.sel = st.anchor = st.pathFrom = -1;
    st.path = null;
    st.picking = false;
    st.expanded = {};
    st.userPaused = false;
    view.setData(graph);
    view.setTime(null);
    buildChips();
    setupDates();
    setupTimeline();
    applyFilter();
    syncFilterControls();
    renderLegend();
    renderNode();
    renderHood();
    hidePathbar();
    all('[data-g="scale"] [data-n]').forEach(function (b) {
      var on = Number(b.getAttribute('data-n')) === n;
      b.classList.toggle('active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    if (!view.ok) refreshFallback();
  }

  function ensureFolded() {
    if (folded) return folded;
    folded = new Array(graph.nodeCount);
    for (var i = 0; i < graph.nodeCount; i++) folded[i] = NT.fold(graph.labels[i] || '');
    return folded;
  }

  function dayOf(iso) {
    var t = Date.parse(iso + 'T00:00:00Z'), base = Date.parse(graph.timeBase + 'T00:00:00Z');
    return isNaN(t) ? null : Math.round((t - base) / 86400000);
  }

  // ----- filters --------------------------------------------------------------------------------

  function listOf(flags) {
    var out = [];
    for (var i = 0; i < flags.length; i++) if (flags[i]) out.push(i);
    return out.length === flags.length ? null : out;
  }
  function keysOf(map) {
    var out = Object.keys(map).map(Number);
    return out.length ? out : null;
  }

  // One call carries the whole filter; the engine turns it into GPU masks, so nothing waits and nothing is laid out again.
  function applyFilter() {
    view.setFilter({
      kinds: listOf(st.kinds),
      edgeKinds: listOf(st.edges),
      groups: st.group === null ? null : [st.group],
      projects: st.project === null ? null : [st.project],
      owners: keysOf(st.owners),
      tags: keysOf(st.tags),
      dateFrom: st.from,
      dateTo: st.to,
      minWeight: st.weight > 0 ? st.weight : null,
      depthFrom: st.depth > 0 && st.anchor >= 0 ? { id: st.anchor, depth: st.depth } : null,
      bridges: st.bridges === 'on' ? null : (st.bridges === 'off' ? false : 'only')
    });
    syncFilterSummary();
  }

  function activeFilters() {
    var c = 0;
    if (listOf(st.kinds)) c++;
    if (listOf(st.edges)) c++;
    if (st.group !== null) c++;
    if (st.project !== null) c++;
    if (keysOf(st.owners)) c++;
    if (keysOf(st.tags)) c++;
    if (st.from !== null || st.to !== null) c++;
    if (st.weight > 0) c++;
    if (st.depth > 0 && st.anchor >= 0) c++;
    if (st.bridges !== 'on') c++;
    return c;
  }

  function syncFilterSummary() {
    var c = activeFilters();
    setText($('filters-n'), c === 0 ? 'Brak aktywnych filtrów' : c + ' ' + plural(c, 'aktywny filtr', 'aktywne filtry', 'aktywnych filtrów'));
    var hint = $('depth-hint');
    if (st.depth === 0) setText(hint, 'Zaznacz węzeł, aby zawęzić graf do jego otoczenia.');
    else if (st.anchor < 0) setText(hint, 'Głębokość zadziała po zaznaczeniu węzła.');
    else setText(hint, 'Otoczenie węzła: ' + graph.labels[st.anchor]);
    var hoodOn = st.depth > 0 && st.anchor >= 0 && st.anchor === st.sel;
    var apply = $('hood-apply');
    apply.setAttribute('aria-pressed', hoodOn ? 'true' : 'false');
    setText(apply.querySelector('span'), hoodOn ? 'Pokaż cały graf' : 'Pokaż tylko to sąsiedztwo na grafie');
    var inNode = doc.querySelector('[data-act="hood"]');
    if (inNode) {
      inNode.setAttribute('aria-pressed', hoodOn ? 'true' : 'false');
      setText(inNode.querySelector('span'), hoodOn ? 'Pokaż cały graf' : 'Pokaż tylko sąsiedztwo');
    }
  }

  function syncFilterControls() {
    all('[data-g-kind]').forEach(function (b) { b.setAttribute('aria-checked', st.kinds[Number(b.getAttribute('data-g-kind'))] ? 'true' : 'false'); });
    all('[data-g-edge]').forEach(function (b) { b.setAttribute('aria-checked', st.edges[Number(b.getAttribute('data-g-edge'))] ? 'true' : 'false'); });
    all('[data-owner]').forEach(function (b) { b.setAttribute('aria-pressed', st.owners[b.getAttribute('data-owner')] ? 'true' : 'false'); });
    all('[data-tag]').forEach(function (b) { b.classList.toggle('active', !!st.tags[b.getAttribute('data-tag')]); b.setAttribute('aria-pressed', st.tags[b.getAttribute('data-tag')] ? 'true' : 'false'); });
    setSeg('bridges', st.bridges);
    setSeg('depth', st.depth);
    setSeg('color', st.color);
    setSeg('hood-depth', st.hoodDepth);
    $('from').value = st.from === null ? '' : G.dayToIso(st.from);
    $('to').value = st.to === null ? '' : G.dayToIso(st.to);
    $('weight').value = Math.round(st.weight * 100);
    setText($('weight-v'), st.weight.toFixed(2).replace('.', ','));
    all('.tf-menu[data-menu="graph-color"] [data-arg]').forEach(function (b) { b.setAttribute('aria-checked', b.getAttribute('data-arg') === st.color ? 'true' : 'false'); });
    setText($('color-label'), 'Kolor: ' + COLOR_NAME[st.color]);
    syncLegendState();
  }

  function clearFilters() {
    resetFilters();
    if (st.time !== null) setTime(graph.timeMax);
    applyFilter();
    syncFilterControls();
  }

  function buildChips() {
    $('owners').innerHTML = graph.owners.map(function (o) {
      var parts = o.name.split(' ');
      var initials = (parts[0].charAt(0) + (parts.length > 1 ? parts[parts.length - 1].charAt(0) : '')).toUpperCase();
      return '<button class="n04-chip" type="button" aria-pressed="false" data-owner="' + o.id + '"><span class="nt-av' + (o.kind === 'group' ? ' is-group' : '') + '">' + esc(initials) + '</span>' + esc(o.name) + '</button>';
    }).join('');
    $('tags').innerHTML = graph.tags.map(function (t) {
      return '<button class="nt-tagchip" type="button" aria-pressed="false" data-tag="' + t.id + '">' + esc(t.name.replace(/^#/, '')) + '</button>';
    }).join('');
  }

  function setupDates() {
    var lo = G.dayToIso(graph.timeMin), hi = G.dayToIso(graph.timeMax);
    ['from', 'to'].forEach(function (name) { $(name).min = lo; $(name).max = hi; $(name).value = ''; });
  }

  function setColor(mode) {
    if (!COLOR_NAME[mode]) return;
    st.color = mode;
    view.setColorBy(mode);
    renderLegend();
    syncFilterControls();
    drawHood();
  }

  // ----- statistics, summary, text alternative --------------------------------------------------

  var descTimer = 0, listQueued = false, summaryKey = '';

  view.on('stats', function (s) {
    lastStats = s;
    for (var k = 0; k < 6; k++) {
      var el = doc.querySelector('[data-g-count="' + k + '"]');
      setText(el, fmt(s.visibleKinds[k]));
      el.title = 'Widoczne ' + fmt(s.visibleKinds[k]) + ' z ' + fmt(s.kinds[k]);
      var leg = doc.querySelector('.n04-leg[data-leg-kind="' + k + '"] .n');
      if (leg) setText(leg, fmt(s.visibleKinds[k]));
    }
    var key = s.visibleNodes + '/' + s.nodes + '/' + s.visibleEdges;
    if (key !== summaryKey) {
      summaryKey = key;
      $('summary').innerHTML = 'Widoczne <b>' + fmt(s.visibleNodes) + '</b> z <b>' + fmt(s.nodes) + '</b> węzłów · <b>' + fmt(s.visibleEdges) + '</b> krawędzi';
    }
    $('nomatch').hidden = !(s.nodes > 0 && s.visibleNodes === 0);
    clearTimeout(descTimer);
    descTimer = setTimeout(writeDescription, 400);
    if (!listQueued) {
      listQueued = true;
      requestAnimationFrame(function () {
        listQueued = false;
        if (!view.ok) refreshFallback();
        else if (!doc.querySelector('.window-backdrop[data-window="nodes"]').hidden) windowList.setIds(view.visibleIds());
      });
    }
  });

  function writeDescription() {
    var s = lastStats;
    if (!s) return;
    var parts = [];
    for (var k = 0; k < 6; k++) parts.push(KIND_MANY[k].toLowerCase() + ' ' + fmt(s.visibleKinds[k]));
    var text = 'Graf powiązań: widoczne ' + fmt(s.visibleNodes) + ' z ' + fmt(s.nodes) + ' węzłów i ' + fmt(s.visibleEdges) + ' z ' + fmt(s.edges) +
      ' krawędzi. Rodzaje: ' + parts.join(', ') + '. Te same węzły są dostępne jako lista pod przyciskiem "Lista węzłów".';
    setText($('desc'), text);
    canvas.setAttribute('aria-label', 'Graf powiązań, ' + fmt(s.visibleNodes) + ' widocznych węzłów');
  }

  // ----- legend: follows the colouring and works as a quick filter ---------------------------------

  function renderLegend() {
    var mode = st.color, items = view.legend(), html = '<div class="n04-leg-title">' + LEGEND_TITLE[mode] + '</div>';
    if (mode === 'kind') {
      items.forEach(function (it) {
        html += '<button class="n04-leg" type="button" data-leg="' + it.id + '" data-leg-kind="' + it.id + '"><span class="n04-sw" data-kind="' + KIND_KEY[it.id] + '"></span><span class="t">' +
          KIND_MANY[it.id] + '</span><span class="n">' + fmt(lastStats ? lastStats.visibleKinds[it.id] : it.count) + '</span></button>';
      });
    } else {
      var shown = items.filter(function (it) { return it.count > 0; }).sort(function (a, b) { return b.count - a.count || a.id - b.id; });
      var top = shown.slice(0, 8), rest = shown.length - top.length;
      top.forEach(function (it) {
        html += '<button class="n04-leg" type="button" data-leg="' + it.id + '" title="' + esc(it.name) + '"><span class="n04-sw" style="--_k:' + it.color + '"></span><span class="t">' +
          esc(it.name) + '</span><span class="n">' + fmt(it.count) + '</span></button>';
      });
      if (rest > 0) html += '<div class="n04-leg is-rest"><span class="n04-sw"></span><span class="t">i ' + fmt(rest) + ' ' + plural(rest, 'kolejny', 'kolejne', 'kolejnych') + '</span></div>';
      else if (mode !== 'group') html += '<div class="n04-leg is-rest"><span class="n04-sw"></span><span class="t">' + (mode === 'owner' ? 'bez właściciela' : 'poza projektami') + '</span></div>';
    }
    $('legend').innerHTML = html;
    syncLegendState();
  }

  function syncLegendState() {
    var mode = st.color, only = listOf(st.kinds), owners = keysOf(st.owners);
    all('.n04-leg[data-leg]').forEach(function (b) {
      var id = Number(b.getAttribute('data-leg')), pressed = false, off = false;
      if (mode === 'kind') { pressed = !!only && only.length === 1 && only[0] === id; off = !st.kinds[id]; }
      else if (mode === 'group') { pressed = st.group === id; off = st.group !== null && !pressed; }
      else if (mode === 'owner') { pressed = !!owners && owners.length === 1 && owners[0] === id; off = !!owners && !st.owners[id]; }
      else { pressed = st.project === id; off = st.project !== null && !pressed; }
      b.setAttribute('aria-pressed', pressed ? 'true' : 'false');
      b.classList.toggle('is-off', off && !pressed);
    });
  }

  // First click isolates the entry, a second click on the same entry brings everything back.
  function legendClick(id) {
    var mode = st.color, k;
    if (mode === 'kind') {
      var only = listOf(st.kinds), isolated = only && only.length === 1 && only[0] === id;
      for (k = 0; k < 6; k++) st.kinds[k] = isolated ? true : k === id;
    } else if (mode === 'group') {
      st.group = st.group === id ? null : id;
    } else if (mode === 'owner') {
      var owners = keysOf(st.owners), same = owners && owners.length === 1 && owners[0] === id;
      st.owners = {};
      if (!same) st.owners[id] = true;
    } else {
      st.project = st.project === id ? null : id;
    }
    applyFilter();
    syncFilterControls();
    // one folder, owner or project out of many is a small part of the picture: bring it into view
    if (mode !== 'kind') view.fit();
  }

  // ----- search in the graph ---------------------------------------------------------------------

  var sug = { hits: [], sel: 0 };

  function closeSuggest() {
    $('suggest').hidden = true;
    $('q').setAttribute('aria-expanded', 'false');
    $('q').removeAttribute('aria-activedescendant');
  }

  function renderSuggest() {
    var box = $('suggest'), html = '';
    if (sug.hits.length === 0) html = '<div class="n04-sug-empty">Brak węzłów o takiej nazwie.</div>';
    sug.hits.forEach(function (hit, i) {
      var label = '', at = 0;
      hit.ranges.forEach(function (r) {
        label += esc(hit.label.slice(at, r[0])) + '<mark>' + esc(hit.label.slice(r[0], r[1])) + '</mark>';
        at = r[1];
      });
      label += esc(hit.label.slice(at));
      var grp = graph.groups[hit.group];
      html += '<button class="n04-sug' + (i === sug.sel ? ' sel' : '') + (hit.hidden ? ' is-hidden' : '') + '" type="button" role="option" id="n04-sug-' + i + '" aria-selected="' + (i === sug.sel) + '" data-sug="' + i + '">' +
        '<span class="nt-kdot" data-kind="' + KIND_KEY[hit.kind] + '"></span><span class="t">' + label + '</span><span class="m">' +
        (hit.hidden ? 'ukryty filtrem' : esc(grp && (hit.kind === 0 || hit.kind === 4) ? grp.name : KIND_ONE[hit.kind].toLowerCase())) + '</span></button>';
    });
    box.innerHTML = html;
    box.hidden = false;
    $('q').setAttribute('aria-expanded', 'true');
    if (sug.hits.length) $('q').setAttribute('aria-activedescendant', 'n04-sug-' + sug.sel);
  }

  function runSearch() {
    var text = $('q').value;
    $('q').parentNode.classList.toggle('has-value', text !== '');
    if (text.trim() === '') { sug.hits = []; closeSuggest(); return; }
    sug.hits = view.search(text, { limit: 8 });
    sug.sel = 0;
    renderSuggest();
  }

  function pickHit(i) {
    var hit = sug.hits[i];
    if (!hit) return;
    closeSuggest();
    if (st.picking) { finishPick(hit.id); return; }
    $('q').value = hit.label;
    $('q').parentNode.classList.add('has-value');
    if (hit.hidden) NT.toast('Ten węzeł jest teraz ukryty przez filtry.', { tone: 'warn' });
    go(hit.id);
    if (view.ok) canvas.focus({ preventScroll: true });
  }

  function go(id) {
    if (view.ok) view.focusNode(id);
    else view.select(id);
  }

  $('q').addEventListener('input', runSearch);
  $('q').addEventListener('focus', function () { if ($('q').value.trim() !== '' && sug.hits.length) renderSuggest(); });
  $('q').addEventListener('blur', closeSuggest);
  $('q').addEventListener('keydown', function (e) {
    var open = !$('suggest').hidden;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!open) { runSearch(); return; }
      if (!sug.hits.length) return;
      sug.sel = (sug.sel + (e.key === 'ArrowDown' ? 1 : sug.hits.length - 1)) % sug.hits.length;
      renderSuggest();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (open) pickHit(sug.sel);
    } else if (e.key === 'Escape') {
      e.stopPropagation();
      if (open) closeSuggest();
      else if (st.picking) cancelPick();
      else if ($('q').value) { $('q').value = ''; runSearch(); }
      else if (view.ok) canvas.focus({ preventScroll: true });
      else $('q').blur();
    }
  });
  $('suggest').addEventListener('mousedown', function (e) {
    // keep the focus in the field so the list does not close before the click lands
    e.preventDefault();
    var row = e.target.closest('[data-sug]');
    if (row) pickHit(Number(row.getAttribute('data-sug')));
  });
  $('q-clear').addEventListener('click', function () { $('q').value = ''; runSearch(); $('q').focus(); });

  function focusSearch() {
    if (!view.ok) { $('fb-q').focus(); return; }
    if (S.bp === 'phone') S.setZone('work');
    $('q').focus();
    $('q').select();
  }

  // ----- path between two nodes ------------------------------------------------------------------

  function hidePathbar() {
    $('pathbar').hidden = true;
    $('search').removeAttribute('data-pick');
    $('q').placeholder = 'Szukaj w grafie';
  }

  function startPick() {
    if (st.sel < 0) return;
    view.clearPath();
    st.path = null;
    st.picking = true;
    st.pathFrom = st.sel;
    $('search').setAttribute('data-pick', 'true');
    $('q').value = '';
    $('q').placeholder = 'Dokąd poprowadzić ścieżkę?';
    $('q').parentNode.classList.remove('has-value');
    $('pathbar').innerHTML = icon('route') + '<span class="t">Wybierz cel: wpisz nazwę albo kliknij węzeł na grafie</span>' +
      '<button class="nt-icon-btn" type="button" data-path="clear" aria-label="Anuluj wybór celu">' + icon('x') + '</button>';
    $('pathbar').hidden = false;
    if (S.bp === 'phone') S.setZone('work');
    $('q').focus();
  }

  function cancelPick() {
    st.picking = false;
    hidePathbar();
  }

  function finishPick(target) {
    var from = st.pathFrom;
    st.picking = false;
    $('search').removeAttribute('data-pick');
    $('q').placeholder = 'Szukaj w grafie';
    $('q').value = '';
    $('q').parentNode.classList.remove('has-value');
    var route = target === from ? null : view.highlightPath(from, target);
    if (!route) {
      hidePathbar();
      NT.toast(target === from ? 'Cel ścieżki musi być innym węzłem.' : 'Między tymi węzłami nie ma połączenia w widocznej części grafu.', { tone: 'warn' });
      return;
    }
    st.path = route;
    var steps = route.length - 1;
    $('pathbar').innerHTML = icon('route') + '<b>Ścieżka: ' + steps + ' ' + plural(steps, 'krok', 'kroki', 'kroków') + '</b><span class="t">' +
      esc(graph.labels[from]) + ' → ' + esc(graph.labels[target]) + '</span>' +
      '<button class="nt-icon-btn" type="button" data-path="clear" aria-label="Wyczyść ścieżkę" data-tip="Wyczyść ścieżkę">' + icon('x') + '</button>';
    $('pathbar').hidden = false;
    if (view.ok) canvas.focus({ preventScroll: true });
  }

  function clearPath() {
    view.clearPath();
    st.path = null;
    st.picking = false;
    hidePathbar();
  }

  $('pathbar').addEventListener('click', function (e) { if (e.target.closest('[data-path="clear"]')) clearPath(); });

  // ----- selection and node details --------------------------------------------------------------

  view.on('select', function (e) {
    if (st.picking) {
      // a click on the canvas while choosing a path target names the target; the origin stays selected
      var origin = st.pathFrom;
      if (e.id >= 0 && e.id !== origin) finishPick(e.id);
      view.select(origin, { silent: true });
      return;
    }
    st.sel = e.id;
    st.expanded = {};
    if (e.id >= 0) {
      st.anchor = e.id;
      if (st.depth > 0) applyFilter();
      openDetails();
    } else if (S.bp === 'phone' && root.getAttribute('data-zone') === 'ctx') {
      S.setZone('work');
    }
    renderNode();
    renderHood();
    syncFilterSummary();
  });

  view.on('open', function (e) { openNode(e.id); });
  view.on('pin', function (e) { if (e.id === st.sel) renderNode(); });

  function openDetails() {
    if (!inGraphMode()) return;
    var tab = S.root.querySelector('.nt-ctx').getAttribute('data-ctx-tab');
    if (tab !== 'node' && tab !== 'hood') S.setCtxTab('node');
    if (S.bp === 'phone') { if (root.getAttribute('data-zone') !== 'ctx') S.setZone('ctx'); }
    else if (root.getAttribute('data-ctx') !== 'open') S.toggleCtx(true);
  }

  function openNode(id) {
    var ref = graph.refs ? graph.refs[id] : undefined;
    if (graph.kind[id] !== 0) { NT.search(graph.labels[id]); return; }
    if (ref === undefined || !window.NT_DATA || !window.NT_DATA.note(ref)) {
      NT.toast('To węzeł danych przykładowych - ta notatka nie ma treści do otwarcia.', { tone: 'info', icon: 'info' });
      return;
    }
    // A note opened from the graph gets a tab of its own; the Graf tab stays in the strip for the way back.
    NT.openNote(ref, { newTab: true });
  }

  function renderNode() {
    var pane = $('node-pane'), id = st.sel;
    if (id < 0 || !graph) {
      pane.innerHTML = '<div class="nt-empty is-static">' + icon('graph') + '<b>Nic nie jest zaznaczone</b><span>Kliknij węzeł na grafie albo wybierz go z wyszukiwania, aby zobaczyć jego połączenia.</span></div>';
      return;
    }
    var nd = view.node(id), kind = nd.kind, grp = graph.groups[nd.group], html = '';
    var isNote = kind === 0;
    html += '<div class="n04-node-head"><span class="n04-node-icon" data-kind="' + KIND_KEY[kind] + '">' + icon(KIND_ICON[kind]) + '</span><div><div class="n04-node-title">' +
      esc(nd.label) + '</div><div class="n04-node-kind">' + KIND_ONE[kind] + ' · ' + fmt(nd.degree) + ' ' + plural(nd.degree, 'połączenie', 'połączenia', 'połączeń') +
      (nd.visible ? '' : ' · ukryty filtrem') + '</div></div></div>';

    html += '<div class="n04-actions">';
    html += isNote ? '<button class="btn btn-primary btn-sm" type="button" data-act="open">' + icon('external') + 'Otwórz notatkę</button>'
      : '<button class="btn btn-sm" type="button" data-act="open">' + icon('search') + 'Szukaj w notatkach</button>';
    html += '<button class="btn btn-sm" type="button" data-act="path">' + icon('route') + 'Pokaż ścieżkę do…</button>';
    html += '<button class="btn btn-sm" type="button" data-act="pin" aria-pressed="' + nd.pinned + '">' + icon('pin') + (nd.pinned ? 'Odepnij' : 'Przypnij') + '</button>';
    html += '<button class="btn btn-sm" type="button" data-act="hood" aria-pressed="false">' + icon('focus') + '<span>Pokaż tylko sąsiedztwo</span></button>';
    html += '</div>';

    html += '<dl class="nt-props">';
    if (grp) html += '<dt>' + (grp.kind === 'project' ? 'Projekt' : 'Folder') + '</dt><dd>' + esc(grp.name) + '</dd>';
    if (nd.project >= 0 && graph.projects[nd.project] && (!grp || grp.kind !== 'project')) {
      html += '<dt>Podpięta do</dt><dd><span class="chip nt-chip-project">' + esc(graph.projects[nd.project].code || '') + '</span>' + esc(graph.projects[nd.project].name) + '</dd>';
    }
    if (nd.owner !== 255 && graph.owners[nd.owner]) html += '<dt>Właściciel</dt><dd>' + esc(graph.owners[nd.owner].name) + '</dd>';
    html += '<dt>' + (isNote ? 'Utworzono' : 'Pierwsza wzmianka') + '</dt><dd>' + G.dayToIso(nd.time) + '</dd>';
    if (isNote && graph.tagMask && graph.tagMask[id]) {
      html += '<dt>Tagi</dt><dd>' + graph.tags.filter(function (t) { return (graph.tagMask[id] >>> t.id) & 1; }).map(function (t) {
        return '<span class="chip">' + esc(t.name) + '</span>';
      }).join('') + '</dd>';
    }
    html += '</dl>';

    var groups = [[], [], [], [], [], []];
    view.neighbors(id).forEach(function (nb) { groups[nb.edgeKind].push(nb); });
    for (var k = 0; k < 6; k++) {
      var rows = groups[k];
      if (!rows.length) continue;
      var limit = st.expanded[k] ? 200 : ROWS_PER_KIND;
      html += '<div class="n04-conn"><div class="nt-ctx-sec-title">' + EDGE_MANY[k] + '<span class="n">' + fmt(rows.length) + '</span></div><div class="nt-ctx-list">';
      rows.slice(0, limit).forEach(function (nb) {
        html += '<button class="nt-linkrow" type="button" data-node="' + nb.id + '" title="' + esc(nb.label) + '"><span class="nt-kdot" data-kind="' + KIND_KEY[nb.kind] + '"></span><span>' +
          esc(nb.label) + '</span><span class="m">' + (nb.visible ? '' : 'ukryty · ') + nb.weight.toFixed(2).replace('.', ',') + '</span></button>';
      });
      html += '</div>';
      if (rows.length > limit) html += '<button class="n04-conn-more" type="button" data-more="' + k + '">Pokaż ' + (rows.length > 200 ? '200 najsilniejszych' : 'wszystkie ' + fmt(rows.length)) + '</button>';
      html += '</div>';
    }
    pane.innerHTML = html;
    syncFilterSummary();
  }

  $('node-pane').addEventListener('click', function (e) {
    var el;
    if ((el = e.target.closest('[data-node]'))) { go(Number(el.getAttribute('data-node'))); return; }
    if ((el = e.target.closest('[data-more]'))) { st.expanded[el.getAttribute('data-more')] = true; renderNode(); return; }
    if (!(el = e.target.closest('[data-act]')) || st.sel < 0) return;
    var act = el.getAttribute('data-act');
    if (act === 'open') openNode(st.sel);
    else if (act === 'path') startPick();
    else if (act === 'pin') { if (view.node(st.sel).pinned) view.unpin(st.sel); else view.pin(st.sel); renderNode(); }
    else if (act === 'hood') toggleHood();
  });

  // ----- neighbourhood: a depth filter on the one engine plus a 2D preview -------------------------

  function toggleHood(force) {
    var on = force === undefined ? !(st.depth > 0 && st.anchor === st.sel) : force;
    if (on && st.sel < 0) return;
    st.depth = on ? st.hoodDepth : 0;
    if (on) st.anchor = st.sel;
    applyFilter();
    syncFilterControls();
    view.fit();
  }

  var hoodHits = [];
  var palette = null;

  function readPalette() {
    var cs = getComputedStyle(root);
    palette = {
      kind: KIND_KEY.map(function (k) { return cs.getPropertyValue('--k-' + k).trim(); }),
      text: cs.getPropertyValue('--text').trim(), text2: cs.getPropertyValue('--text-2').trim(),
      text3: cs.getPropertyValue('--text-3').trim(), bg: cs.getPropertyValue('--bg').trim()
    };
  }

  // Rings by hop count; a node sits near the angle of the neighbour that leads to it.
  function hoodNodes(center, depth) {
    var nodes = [{ id: center, ring: 0, parent: -1, angle: 0 }], seen = {}, frontier = [0];
    var cap = [0, 18, 26, 16], each = [0, 18, 3, 2], rings = [1, 0, 0, 0];
    seen[center] = true;
    for (var d = 1; d <= depth; d++) {
      var next = [];
      for (var f = 0; f < frontier.length && rings[d] < cap[d]; f++) {
        var nb = view.neighbors(nodes[frontier[f]].id), taken = 0;
        for (var k = 0; k < nb.length && taken < each[d] && rings[d] < cap[d]; k++) {
          if (seen[nb[k].id] || !nb[k].visible) continue;
          seen[nb[k].id] = true;
          nodes.push({ id: nb[k].id, ring: d, parent: frontier[f], angle: 0, slot: taken });
          next.push(nodes.length - 1);
          taken++;
          rings[d]++;
        }
      }
      frontier = next;
    }
    var first = 0;
    nodes.forEach(function (nd, i) {
      if (nd.ring === 1) nd.angle = -Math.PI / 2 + (first++) * 2 * Math.PI / Math.max(1, rings[1]);
      else if (nd.ring > 1) {
        var siblings = nodes.filter(function (o) { return o.parent === nd.parent; }).length;
        var span = 2 * Math.PI / Math.max(1, rings[nd.ring - 1]) * 0.78;
        nd.angle = nodes[nd.parent].angle + (siblings === 1 ? 0 : (nd.slot / (siblings - 1) - 0.5) * span);
      }
      nd.index = i;
    });
    return nodes;
  }

  function drawHood() {
    var cv = $('hood-canvas');
    var w = cv.clientWidth, h = cv.clientHeight;
    if (!w || !h || st.sel < 0 || !graph) return;
    if (!palette) readPalette();
    var dpr = Math.min(2, window.devicePixelRatio || 1);
    if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) { cv.width = Math.round(w * dpr); cv.height = Math.round(h * dpr); }
    var ctx = cv.getContext('2d'), depth = st.hoodDepth;
    var nodes = hoodNodes(st.sel, depth);
    var R = Math.min(w, h) / 2 - 18, cx = w / 2, cy = h / 2;
    var radii = depth === 1 ? [0, 0.7] : depth === 2 ? [0, 0.42, 0.88] : [0, 0.3, 0.62, 0.94];
    var sizes = [7, 4.5, 3.5, 2.6];
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    nodes.forEach(function (nd) { nd.x = cx + Math.cos(nd.angle) * R * radii[nd.ring]; nd.y = cy + Math.sin(nd.angle) * R * radii[nd.ring]; });
    ctx.lineWidth = 1;
    ctx.strokeStyle = palette.text3;
    ctx.globalAlpha = 0.4;
    ctx.beginPath();
    nodes.forEach(function (nd) { if (nd.parent >= 0) { ctx.moveTo(nodes[nd.parent].x, nodes[nd.parent].y); ctx.lineTo(nd.x, nd.y); } });
    ctx.stroke();
    ctx.globalAlpha = 1;
    hoodHits = [];
    nodes.forEach(function (nd) {
      var r = sizes[nd.ring];
      ctx.beginPath();
      ctx.arc(nd.x, nd.y, r, 0, Math.PI * 2);
      ctx.fillStyle = palette.kind[graph.kind[nd.id]];
      ctx.fill();
      if (nd.ring === 0) { ctx.lineWidth = 2; ctx.strokeStyle = palette.text; ctx.beginPath(); ctx.arc(nd.x, nd.y, r + 3, 0, Math.PI * 2); ctx.stroke(); }
      hoodHits.push({ id: nd.id, x: nd.x, y: nd.y, r: r + 4 });
    });
    ctx.font = '600 11px Manrope, system-ui, sans-serif';
    ctx.textBaseline = 'middle';
    var labelled = depth === 1 ? 10 : 5, ring1 = 0;
    nodes.forEach(function (nd) {
      if (nd.ring !== 1 || ring1++ >= labelled) return;
      var text = graph.labels[nd.id];
      if (text.length > 18) text = text.slice(0, 17) + '…';
      var right = Math.cos(nd.angle) >= 0;
      ctx.textAlign = right ? 'left' : 'right';
      var tx = nd.x + (right ? 8 : -8), ty = nd.y + Math.sin(nd.angle) * 8, tw = ctx.measureText(text).width;
      if (right && tx + tw > w - 2) tx = w - 2 - tw;
      if (!right && tx - tw < 2) tx = 2 + tw;
      // a halo in the background colour keeps a label readable where it crosses a line or another dot
      ctx.lineJoin = 'round';
      ctx.lineWidth = 3;
      ctx.strokeStyle = palette.bg;
      ctx.strokeText(text, tx, ty);
      ctx.fillStyle = palette.text2;
      ctx.fillText(text, tx, ty);
    });
  }

  function renderHood() {
    var has = st.sel >= 0 && !!graph;
    $('hood-empty').hidden = has;
    $('hood-body').hidden = !has;
    if (!has) return;
    setText($('hood-title'), graph.labels[st.sel]);
    var counts = view.hopCounts(st.sel, 3), names = ['1 skok', '2 skoki', '3 skoki'], html = '';
    for (var d = 1; d <= 3; d++) html += '<div><b>' + fmt(counts[d] || 0) + '</b>' + names[d - 1] + '</div>';
    $('hood-stats').innerHTML = html;
    $('hood-canvas').setAttribute('aria-label', 'Schemat sąsiedztwa węzła ' + graph.labels[st.sel] + ': ' + fmt(counts[1] || 0) + ' bezpośrednich połączeń');
    drawHood();
  }

  function hoodHit(e) {
    var rect = $('hood-canvas').getBoundingClientRect(), x = e.clientX - rect.left, y = e.clientY - rect.top;
    for (var i = hoodHits.length - 1; i >= 0; i--) {
      var hit = hoodHits[i];
      if ((hit.x - x) * (hit.x - x) + (hit.y - y) * (hit.y - y) <= hit.r * hit.r) return hit;
    }
    return null;
  }
  $('hood-canvas').addEventListener('mousemove', function (e) {
    var hit = hoodHit(e);
    e.currentTarget.style.cursor = hit ? 'pointer' : 'default';
    e.currentTarget.title = hit ? graph.labels[hit.id] : '';
  });
  $('hood-canvas').addEventListener('click', function (e) {
    var hit = hoodHit(e);
    if (hit && hit.id !== st.sel) go(hit.id);
  });
  $('hood-apply').addEventListener('click', function () { toggleHood(); });
  if (window.ResizeObserver) new ResizeObserver(function () { drawHood(); }).observe($('hood-canvas'));

  // ----- hover card ------------------------------------------------------------------------------

  var stageBox = { w: 0, h: 0 };

  function hideTip() { $('tip').hidden = true; }

  view.on('hover', function (p) {
    var tip = $('tip');
    if (p.id < 0 || !graph || S.bp === 'phone') { tip.hidden = true; return; }
    var degree = graph.degree ? graph.degree[p.id] : view.node(p.id).degree;
    tip.innerHTML = '<b>' + esc(p.label) + '</b><span><i class="nt-kdot" data-kind="' + KIND_KEY[p.kind] + '"></i>' + KIND_ONE[p.kind] + ' · ' +
      fmt(degree) + ' ' + plural(degree, 'połączenie', 'połączenia', 'połączeń') + '</span>';
    tip.hidden = false;
    var w = tip.offsetWidth, h = tip.offsetHeight;
    // above the node by default: the node's own label sits right under it
    var x = p.x + 16, y = p.y - 14 - h;
    if (x + w > stageBox.w - 8) x = p.x - 16 - w;
    if (y < 56) y = p.y + 30;
    tip.style.transform = 'translate(' + Math.max(8, Math.round(x)) + 'px,' + Math.max(8, Math.round(y)) + 'px)';
  });
  canvas.addEventListener('pointerdown', hideTip);
  canvas.addEventListener('wheel', hideTip, { passive: true });

  // ----- timeline ----------------------------------------------------------------------------------

  var playRaf = 0;

  function setupTimeline() {
    var t = $('time');
    t.min = graph.timeMin;
    t.max = graph.timeMax;
    t.value = graph.timeMax;
    st.time = null;
    setText($('time-label'), G.dayToIso(graph.timeMax));
  }

  function setTime(day) {
    var end = day >= graph.timeMax;
    st.time = end ? null : day;
    view.setTime(st.time);
    $('time').value = Math.round(day);
    setText($('time-label'), G.dayToIso(Math.round(end ? graph.timeMax : day)));
  }

  function syncPlay() {
    var b = $('play');
    b.innerHTML = icon(st.playing ? 'pause' : 'play');
    b.setAttribute('aria-pressed', st.playing ? 'true' : 'false');
    b.setAttribute('aria-label', st.playing ? 'Wstrzymaj narastanie grafu' : 'Odtwórz narastanie grafu');
  }

  function stopPlay() {
    if (playRaf) cancelAnimationFrame(playRaf);
    playRaf = 0;
    if (st.playing) { st.playing = false; syncPlay(); }
  }

  // Grows the graph from the first note to today at a constant pace: the same position on the axis after
  // the same time, every run. Reduced motion shows the end state at once.
  function togglePlay() {
    if (st.playing) { stopPlay(); return; }
    var lo = graph.timeMin, hi = graph.timeMax;
    if (reduce) { setTime(hi); return; }
    var from = st.time === null || st.time >= hi ? lo : st.time;
    var duration = PLAY_MS * (hi - from) / Math.max(1, hi - lo), start = 0;
    st.playing = true;
    syncPlay();
    function frame(now) {
      if (!start) start = now;
      var t = Math.min(1, (now - start) / duration);
      setTime(from + (hi - from) * t);
      if (t >= 1) { playRaf = 0; st.playing = false; syncPlay(); return; }
      playRaf = requestAnimationFrame(frame);
    }
    playRaf = requestAnimationFrame(frame);
  }

  $('play').addEventListener('click', togglePlay);
  $('time').addEventListener('input', function () { stopPlay(); setTime(Number($('time').value)); });

  // ----- canvas tools ----------------------------------------------------------------------------

  function syncLayout() {
    var b = $('layout');
    var state = st.userPaused ? 'paused' : (st.layoutRunning ? 'running' : 'stable');
    b.setAttribute('data-state', state);
    b.setAttribute('aria-pressed', st.userPaused ? 'true' : 'false');
    b.setAttribute('aria-label', st.userPaused ? 'Wznów układ' : 'Wstrzymaj układ');
    setText($('layout-label'), state === 'paused' ? 'Układ: wstrzymany' : state === 'running' ? 'Układ: liczenie' : 'Układ: stabilny');
    var use = b.querySelector('svg.icon use');
    if (use) use.setAttribute('href', st.userPaused ? '#i-play' : '#i-pause');
  }

  view.on('layout', function (p) {
    st.layoutRunning = !!p.running;
    syncLayout();
  });

  $('layout').addEventListener('click', function () {
    st.userPaused = !st.userPaused;
    if (st.userPaused) view.pauseLayout(); else view.resumeLayout(0.3);
    syncLayout();
  });
  $('zoom-in').addEventListener('click', function () { view.zoomBy(1.4); });
  $('zoom-out').addEventListener('click', function () { view.zoomBy(1 / 1.4); });
  $('fit').addEventListener('click', function () { view.fit(); });

  // ----- node list: the same nodes for keyboard and screen reader ----------------------------------

  function NodeList(viewEl, inputEl, countEl, onPick) {
    var ids = new Int32Array(0), shown = ids, cursor = 0, self = this;
    var list = new NT.VList(viewEl, {
      render: function (i) {
        var id = shown[i], row = doc.createElement('div');
        row.className = 'n04-lrow' + (i === cursor ? ' cursor' : '');
        row.setAttribute('role', 'option');
        row.setAttribute('aria-selected', i === cursor ? 'true' : 'false');
        row.setAttribute('data-i', i);
        row.innerHTML = '<span class="nt-kdot" data-kind="' + KIND_KEY[graph.kind[id]] + '"></span><span class="t">' + esc(graph.labels[id]) + '</span><span class="m">' +
          KIND_ONE[graph.kind[id]] + ' · ' + fmt(graph.degree[id]) + '</span>';
        return row;
      }
    });
    function recompute() {
      var q = NT.fold(inputEl.value.trim());
      if (!q) {
        shown = ids;
      } else {
        var f = ensureFolded(), out = new Int32Array(ids.length), c = 0;
        for (var k = 0; k < ids.length; k++) if (f[ids[k]].indexOf(q) >= 0) out[c++] = ids[k];
        shown = out.subarray(0, c);
      }
      cursor = 0;
      list.refresh(shown.length);
      setText(countEl, shown.length === ids.length ? fmt(ids.length) + ' ' + plural(ids.length, 'węzeł', 'węzły', 'węzłów')
        : fmt(shown.length) + ' z ' + fmt(ids.length) + ' węzłów');
    }
    function move(delta) {
      if (!shown.length) return;
      cursor = Math.max(0, Math.min(shown.length - 1, cursor + delta));
      list.reveal(cursor);
      list.redraw();
    }
    function onKey(e) {
      if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
      else if (e.key === 'PageDown') { e.preventDefault(); move(10); }
      else if (e.key === 'PageUp') { e.preventDefault(); move(-10); }
      else if (e.key === 'Home' && e.target === viewEl) { e.preventDefault(); move(-shown.length); }
      else if (e.key === 'End' && e.target === viewEl) { e.preventDefault(); move(shown.length); }
      else if (e.key === 'Enter' && shown.length) { e.preventDefault(); onPick(shown[cursor]); }
    }
    inputEl.addEventListener('input', recompute);
    inputEl.addEventListener('keydown', onKey);
    viewEl.addEventListener('keydown', onKey);
    viewEl.addEventListener('click', function (e) {
      var row = e.target.closest('[data-i]');
      if (!row) return;
      cursor = Number(row.getAttribute('data-i'));
      onPick(shown[cursor]);
    });
    self.setIds = function (next) { ids = next; recompute(); };
    self.update = function () { list.update(); };
  }

  var windowList = new NodeList($('list-view'), $('list-q'), $('list-count'), function (id) {
    S.closeWindow();
    go(id);
  });
  var fallbackList = new NodeList($('fb-view'), $('fb-q'), $('fb-count'), function (id) { view.select(id); });

  function openList() {
    $('list-q').value = '';
    S.openWindow('nodes');
    windowList.setIds(view.visibleIds());
    windowList.update();
  }
  function refreshFallback() {
    $('stage').classList.add('is-nogl');
    $('fallback').hidden = false;
    fallbackList.setIds(view.visibleIds());
    fallbackList.update();
  }
  $('list').addEventListener('click', openList);

  // ----- side panel controls ---------------------------------------------------------------------

  root.addEventListener('click', function (e) {
    var el, t = e.target;
    if (!t.closest) return;
    if ((el = t.closest('[data-g-kind]'))) { var k = Number(el.getAttribute('data-g-kind')); st.kinds[k] = !st.kinds[k]; applyFilter(); syncFilterControls(); return; }
    if ((el = t.closest('[data-g-edge]'))) { var ek = Number(el.getAttribute('data-g-edge')); st.edges[ek] = !st.edges[ek]; applyFilter(); syncFilterControls(); return; }
    if ((el = t.closest('[data-owner]'))) { var o = el.getAttribute('data-owner'); if (st.owners[o]) delete st.owners[o]; else st.owners[o] = true; applyFilter(); syncFilterControls(); return; }
    if ((el = t.closest('[data-tag]'))) { var tg = el.getAttribute('data-tag'); if (st.tags[tg]) delete st.tags[tg]; else st.tags[tg] = true; applyFilter(); syncFilterControls(); return; }
    if ((el = t.closest('[data-leg]'))) { legendClick(Number(el.getAttribute('data-leg'))); return; }
    if (t.closest('[data-g="clear"]')) { clearFilters(); return; }
    if ((el = t.closest('[data-g="bridges"] [data-v]'))) { st.bridges = el.getAttribute('data-v'); applyFilter(); syncFilterControls(); return; }
    if ((el = t.closest('[data-g="color"] [data-v]'))) { setColor(el.getAttribute('data-v')); return; }
    if ((el = t.closest('[data-g="depth"] [data-v]'))) {
      st.depth = Number(el.getAttribute('data-v'));
      if (st.depth > 0) st.hoodDepth = st.depth;
      if (st.depth > 0 && st.anchor < 0 && st.sel >= 0) st.anchor = st.sel;
      applyFilter();
      syncFilterControls();
      drawHood();
      if (st.anchor >= 0) view.fit();
      return;
    }
    if ((el = t.closest('[data-g="hood-depth"] [data-v]'))) {
      st.hoodDepth = Number(el.getAttribute('data-v'));
      if (st.depth > 0) { st.depth = st.hoodDepth; applyFilter(); view.fit(); }
      syncFilterControls();
      drawHood();
    }
  });
  $('from').addEventListener('change', function () { st.from = $('from').value ? dayOf($('from').value) : null; applyFilter(); });
  $('to').addEventListener('change', function () { st.to = $('to').value ? dayOf($('to').value) : null; applyFilter(); });
  $('weight').addEventListener('input', function () {
    st.weight = Number($('weight').value) / 100;
    setText($('weight-v'), st.weight.toFixed(2).replace('.', ','));
    applyFilter();
  });

  // ----- shell integration: commands, modes, keys, layout ------------------------------------------

  NT.registerCommand('graph.color', { title: 'Graf: kolorowanie węzłów', icon: 'color', palette: false, run: function (shell, arg) { setColor(arg || 'kind'); } });
  NT.registerCommand('graph.fit', { title: 'Graf: dopasuj widok', icon: 'maximize', run: function () { NT.setMode('graf'); view.fit(); } });
  NT.registerCommand('graph.list', { title: 'Graf: lista węzłów', icon: 'list', run: function () { NT.setMode('graf'); openList(); } });
  NT.registerCommand('graph.clear', { title: 'Graf: wyczyść filtry', icon: 'filter', run: function () { clearFilters(); } });

  function syncCtxTab(mode) {
    var ctx = root.querySelector('.nt-ctx'), tab = ctx.getAttribute('data-ctx-tab'), graphTab = tab === 'node' || tab === 'hood';
    if (mode === 'graf' && !graphTab) S.setCtxTab('node');
    else if (mode !== 'graf' && graphTab) S.setCtxTab('links');
  }

  NT.on('mode', function (mode) {
    syncCtxTab(mode);
    if (mode !== 'graf') {
      // another tab is on screen: nothing may keep computing or animating behind it
      stopPlay();
      hideTip();
      closeSuggest();
      view.suspend();
    } else {
      view.resume();
      drawHood();
    }
  });
  NT.on('ctx', function () { if (inGraphMode()) drawHood(); });
  NT.on('layout', function () { if (inGraphMode()) drawHood(); });

  doc.addEventListener('keydown', function (e) {
    if (!inGraphMode() || e.ctrlKey || e.metaKey || e.altKey) return;
    var t = e.target, typing = t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable);
    if (e.key === '/' && !typing) { e.preventDefault(); focusSearch(); return; }
    if (e.key === 'Escape' && !typing) {
      if (st.picking) { cancelPick(); return; }
      if (st.path) { clearPath(); return; }
      if (st.sel >= 0) view.select(-1);
    }
  });

  // What floats above the canvas takes room from the picture: the controls always, and the context panel
  // when it lies over the canvas (drawer below 1320 px, bottom sheet on the phone). Fit, fly-to and path
  // framing keep clear of it.
  var padNow = { top: 0, right: 0, bottom: 0, left: 0 };
  function syncPadding() {
    var base = stageBox.w < 620 ? PAD_NARROW : PAD_WIDE, right = base.right, bottom = base.bottom;
    var ctx = root.querySelector('.nt-ctx');
    var zone = root.getAttribute('data-zone');
    if (inGraphMode() && S.bp === 'phone' && zone !== 'work') bottom = Math.max(bottom, (zone === 'ctx' ? ctx : root.querySelector('.nt-side')).offsetHeight + 12);
    else if (inGraphMode() && S.bp !== 'wide' && S.bp !== 'phone' && root.getAttribute('data-ctx') === 'open') right = Math.max(right, ctx.offsetWidth + 12);
    if (padNow.top === base.top && padNow.left === base.left && padNow.right === right && padNow.bottom === bottom) return;
    padNow.top = base.top; padNow.left = base.left; padNow.right = right; padNow.bottom = bottom;
    view.setPadding(padNow);
  }
  NT.on('layout', syncPadding);
  if (window.ResizeObserver) {
    new ResizeObserver(function (entries) {
      var r = entries[entries.length - 1].contentRect;
      stageBox.w = r.width;
      stageBox.h = r.height;
      syncPadding();
    }).observe($('stage'));
  }

  // ----- mockup strip: scale, frame counter, fluency test, forgetting the layout --------------------

  var benchResult = null;

  view.on('fps', function (p) {
    var pill = $('fps');
    if (pill.getAttribute('data-state') === 'test') return;
    pill.setAttribute('data-state', p.idle ? 'idle' : 'live');
    setText(pill, p.idle ? 'bezczynny · ' + ms(p.median) + ' / ' + ms(p.p95) + ' ms' : p.fps.toFixed(0) + ' kl./s · ' + ms(p.median) + ' / ' + ms(p.p95) + ' ms');
    pill.title = 'Klatki na sekundę · mediana / 95. percentyl czasu klatki z ostatnich 120 klatek';
  });

  // Six seconds of scripted camera motion; frame intervals are measured here, on the page, not by the engine.
  function runBench() {
    if (!view.ok || $('bench').disabled) return;
    var home = view.getView(), samples = [], start = 0, last = 0, duration = 6000, pill = $('fps');
    stopPlay();
    $('bench').disabled = true;
    pill.setAttribute('data-state', 'test');
    setText(pill, 'test płynności: trwa');
    function frame(now) {
      if (!start) { start = now; last = now; } else { samples.push(now - last); last = now; }
      var t = (now - start) / duration;
      if (t >= 1) {
        samples.sort(function (a, b) { return a - b; });
        var median = samples[samples.length >> 1], p95 = samples[Math.min(samples.length - 1, Math.floor(samples.length * 0.95))];
        benchResult = { median: median, p95: p95, fps: 1000 / median, frames: samples.length, nodes: graph.nodeCount, edges: graph.edgeCount };
        window.NT04.bench = benchResult;
        setText(pill, 'test: ' + benchResult.fps.toFixed(0) + ' kl./s · ' + ms(median) + ' / ' + ms(p95) + ' ms');
        NT.toast('Test płynności, ' + fmt(graph.nodeCount) + ' węzłów: ' + benchResult.fps.toFixed(0) + ' kl./s, mediana ' + ms(median) + ' ms, p95 ' + ms(p95) + ' ms.', { icon: 'activity', duration: 7000 });
        $('bench').disabled = false;
        view.setView({ x: home.x, y: home.y, zoom: home.zoom }, { animate: true });
        setTimeout(function () { pill.setAttribute('data-state', 'idle'); }, 6000);
        return;
      }
      var angle = t * Math.PI * 4;
      var zoom = home.fitZoom * (1.15 + 1.6 * (0.5 - 0.5 * Math.cos(t * Math.PI * 2)));
      var reach = 260 / home.fitZoom * Math.sin(t * Math.PI);
      view.setView({ x: home.x + Math.cos(angle) * reach, y: home.y + Math.sin(angle) * reach, zoom: zoom });
      requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);
  }

  $('bench').addEventListener('click', runBench);
  $('forget').addEventListener('click', function () {
    G.clearLayoutCache();
    load(st.n);
    NT.toast('Zapamiętany układ wyczyszczony - graf układa się od nowa.', { icon: 'refresh' });
  });
  $('scale').addEventListener('click', function (e) {
    var b = e.target.closest('[data-n]');
    if (!b) return;
    var n = Number(b.getAttribute('data-n'));
    load(n);
    try {
      var url = new URL(location.href);
      if (n === 3000) url.searchParams.delete('n'); else url.searchParams.set('n', n);
      history.replaceState(null, '', url.pathname.split('/').pop() + url.search + url.hash);
    } catch (err) {
      // history is unavailable for this origin; the switch still works
    }
  });

  // ----- start -----------------------------------------------------------------------------------

  window.NT04 = { view: view, state: st, load: load, runBench: runBench, bench: null };
  var wanted = Number(params.get('n'));
  syncCtxTab(root.getAttribute('data-mode'));
  load(SCALES.indexOf(wanted) >= 0 ? wanted : 3000);
  syncLayout();
  syncPlay();
})();
