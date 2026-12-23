// ===== File: p07.js - P07 Roadmapa: NextApp horizons and quarter timeline (versions, support lines, client commitments), deployment Gantt with critical path, baseline and a delay window =====
// Product view (?scene=domyslna): segmented Horyzonty | Oś czasu; dependency lines are drawn in one SVG over the timeline.
// Deployment views (?scene=wdrozenie | przesuniecie, project WD): the Gantt is scheduled by a forward pass over working
// days (PL calendar), floats come from a backward pass from go-live; "przesuniecie" shows the reported delay with the
// successors not yet moved and the window proposing the re-plan.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  // the roadmap module of a deployment project is its schedule (Gantt); product projects have the product roadmap
  var mode = sc.scene === 'wdrozenie' || sc.scene === 'przesuniecie' || PJ.project().template === 'realizacja' ? 'gantt' : 'product';
  if (sc.param('projekt')) PJ.setProject(sc.param('projekt')); if (sc.param('jako')) PJ.setMe(sc.param('jako'));
  if (PJ.project().template === 'realizacja') mode = 'gantt';
  // the scenes tell the story of WD; any other deployment shows the plan approved in Wymagania
  if (sc.scene === 'wdrozenie' && !sc.param('projekt') || sc.scene === 'przesuniecie') PJ.setProject('wd');
  if (mode === 'gantt') { PJ.setHomeTab({ title: 'Harmonogram', icon: 'calendar' }); }
  var GP = mode === 'gantt' ? PJ.project() : D.project('wd'), WD = GP.id === 'wd', PLAN = D.plan(GP.id), EMPTY = !PLAN; if (EMPTY) PLAN = { streams: [], milestones: [], tasks: [] };
  var body = doc.querySelector('[data-p07="body"]'), bar = doc.querySelector('[data-p07="toolbar"]');
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);

  // ----- day arithmetic (day numbers since epoch, PL working calendar) -----
  var HOL = {};
  D.holidays.forEach(function (h) { HOL[h[0]] = 1; });
  function dn(iso) { return Math.round(D.time.toMin(iso.slice(0, 10)) / 1440); }
  function iso(n) { return new Date(n * 864e5).toISOString().slice(0, 10); }
  function fd(n) { return F.date(iso(n)); }
  function fds(n) { return iso(n).slice(8, 10) + '.' + iso(n).slice(5, 7); }
  function isWork(n) { var w = new Date(n * 864e5).getUTCDay(); return w !== 0 && w !== 6 && !HOL[iso(n)]; }
  function nextWork(n) { do { n++; } while (!isWork(n)); return n; }
  function prevWork(n) { do { n--; } while (!isWork(n)); return n; }
  function addWork(n, k) { while (k-- > 0) n = nextWork(n); return n; }
  function subWork(n, k) { while (k-- > 0) n = prevWork(n); return n; }
  function wdays(a, b) { var c = 0; for (var n = a; n <= b; n++) if (isWork(n)) c++; return c; }
  function dni(k) { return k + ' ' + F.plural(k, 'dzień', 'dni', 'dni') + ' rob.'; }
  var TODAY = dn(D.NOW);

  // =============================================================================
  // Product roadmap data (derived from PJ_DATA.roadmap; dates follow the horizon and the release)
  // =============================================================================
  var RANGE = { from: dn('2026-10-01'), to: dn('2027-12-31') };
  var WHEN = {
    'rm-kafelki': ['2026-10-01', '2026-12-15'], 'rm-opc': ['2026-10-12', '2026-12-15'], 'rm-cra': ['2026-10-01', '2026-12-15'],
    'rm-sdp': ['2027-01-04', '2027-03-19'], 'rm-pdf': ['2027-01-18', '2027-03-26'], 'rm-sso': ['2027-01-04', '2027-02-26'],
    'rm-ml': ['2027-07-01', '2027-10-29'], 'rm-mobile': ['2027-09-01', '2027-12-17']
  };
  var TASKS_OF = { 'rm-kafelki': ['NA-228', 'NA-229'], 'rm-opc': ['NA-231', 'NA-222'], 'rm-cra': ['NA-227', 'NA-234', 'NA-236', 'NA-219'], 'rm-pdf': ['NA-235'], 'rm-sdp': ['NA-221', 'NA-214'], 'rm-sso': [], 'rm-ml': [], 'rm-mobile': [] };
  var REQUESTS = {
    'rm-kafelki': [['energetyka', 'Moc pozorna (kVA) przy każdej szafie', 'warsztat 12.09']],
    'rm-opc': [['energetyka', 'Import arkuszy serwerowni B bez dzielenia ręcznego', 'EC-118, 01.12'], ['wodociagi', 'Komunikat, gdy import się przerwie', 'WM-42, 01.12']],
    'rm-cra': [['szpital', 'Deklaracja zgodności UE i SBOM dla działu IT', 'e-mail 18.11']],
    'rm-pdf': [['energetyka', 'Raport SLA w PDF dla zarządu co miesiąc', 'e-mail Agnieszki Pawlak 14.10'], ['szpital', 'Eksport raportów do archiwum dokumentacji', 'telefon 05.11']],
    'rm-sdp': [['energetyka', 'Kategorie zgłoszeń SDP zgodne z katalogiem usług', 'spotkanie kwartalne 22.10']],
    'rm-sso': [['szpital', 'Logowanie kontami Entra ID szpitala', 'aneks w negocjacji']],
    'rm-ml': [['energetyka', 'Prognoza zużycia energii na kolejny miesiąc', 'spotkanie kwartalne 22.10']],
    'rm-mobile': [['wodociagi', 'Podgląd alarmów na telefonie dyżurnego', 'e-mail 03.11']]
  };
  var DEPS = [['rm-kafelki', 'rm-ml', 'prognozy uczą się na odczytach mocy z kafelków'], ['rm-sso', 'rm-mobile', 'aplikacja mobilna loguje przez SSO'], ['rm-cra', 'rm-sso', 'SSO wymaga modelu uprawnień z 2.5']];
  // TentaFlow has its own roadmap (line 0.4, beta) without client commitments; NextApp keeps the maps above
  // TentaFlow (line 0.4) and the R&D project (research stages, no versions) have their own roadmaps without client commitments
  var IS_TF = PJ.project().id === 'tentaflow', IS_RD = PJ.project().id === 'rd', IS_OWN = IS_TF || IS_RD;
  var RM = IS_TF ? D.roadmapTf : IS_RD ? D.roadmapRd : D.roadmap, COMMITS = IS_OWN ? [] : D.commitments;
  if (IS_OWN) { WHEN = {}; TASKS_OF = {}; REQUESTS = {}; DEPS = []; RM.items.forEach(function (it) { WHEN[it.id] = [it.from, it.to]; TASKS_OF[it.id] = it.tasks; REQUESTS[it.id] = []; }); }
  var items = RM.items.map(function (it) { var w = WHEN[it.id]; return { it: it, s: dn(w[0]), e: dn(w[1]) }; });
  var CAT_P = { todo: 0, doing: 0.45, review: 0.8, done: 1 };
  function stepCat(t) { var p = D.proc(t.proc), s = p && p.steps.filter(function (x) { return x.id === t.step; })[0]; return s ? s.cat : 'todo'; }

  // =============================================================================
  // Toolbar
  // =============================================================================
  var view = PJ.ui.get('view', 'os');
  var showLines = PJ.ui.get('lines', true), showBase = PJ.ui.get('baseline', true), showCrit = PJ.ui.get('critical', true);
  var filters = {}, query = '';
  function toolbar() {
    if (mode === 'product') {
      bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok"><button type="button" data-p07-view="horyzonty"' + (view === 'horyzonty' ? ' class="active"' : '') + '>' + icon('layout-columns') + 'Teraz · Następnie · Później</button><button type="button" data-p07-view="os"' + (view === 'os' ? ' class="active"' : '') + '>' + icon('roadmap') + 'Oś czasu</button></div>' +
        '<div class="pj-fchips" data-p07="chips"></div>' +
        '<label class="search-box pj-search p07-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p07="search" placeholder="Szukaj inicjatywy" aria-label="Szukaj inicjatywy" autocomplete="off" spellcheck="false"></label>' +
        '<span class="pj-toolbar-spacer"></span>' +
        (view === 'os' && !IS_RD ? '<button class="p07-toggle" type="button" data-p07-toggle="lines" aria-pressed="' + showLines + '">' + icon('layers') + 'Linie wsparcia</button>' : '') +
        (IS_OWN ? '' : '<button class="btn btn-ghost btn-sm" type="button" data-p07-commit data-tip="Zobowiązania wobec klientów" aria-label="Zobowiązania wobec klientów">' + icon('flag') + '<span class="p07-tl-text">Zobowiązania</span> <span class="pj-panel-count">' + COMMITS.length + '</span></button>') +
        '<a class="btn btn-ghost btn-sm" href="p40-zasoby.html?projekt=' + PJ.project().id + '" data-tip="Kto i w jakim wymiarze pracuje w projekcie">' + icon('users') + '<span class="p07-tl-text">Obsada</span></a>' +
        '<button class="btn btn-primary" type="button" data-p07-new>' + icon('plus') + '<span class="pj-btn-text">Nowa inicjatywa</span></button>';
      PJ.filterChips(bar.querySelector('[data-p07="chips"]'), { name: 'roadmapa', defs: [
        { key: 'temat', label: 'Temat', icon: 'tag', pinned: true, options: RM.themes.map(function (t) { return { v: t.id, label: t.label, count: RM.items.filter(function (i) { return i.theme === t.id; }).length }; }) },
        { key: 'klient', label: 'Klient', icon: 'building', options: D.clients.map(function (c) { return { v: c.id, label: c.short, count: COMMITS.filter(function (x) { return x.client === c.id; }).length }; }) }
      ].filter(function (d) { return !IS_OWN || d.key !== 'klient'; }), onChange: function (v) { filters = v; render(); } });
      filters = PJ.ui.get('filters', {}).roadmapa || {};
    } else {
      var p = GP;
      if (EMPTY) { bar.innerHTML = '<span class="pj-toolbar-title">' + esc(p.name) + '</span>'; return; }
      bar.innerHTML = '<span class="pj-toolbar-title">' + esc(p.name) + '</span><span class="pj-toolbar-meta" data-p07="gmeta"></span><span class="pj-toolbar-spacer"></span>' +
        '<button class="p07-toggle" type="button" data-p07-toggle="baseline" aria-pressed="' + showBase + '">' + icon('minus') + 'Plan bazowy</button>' +
        '<button class="p07-toggle" type="button" data-p07-toggle="critical" aria-pressed="' + showCrit + '">' + icon('route') + 'Ścieżka krytyczna</button>' +
        '<a class="btn btn-ghost btn-sm" href="p39-wymagania.html?scene=zatwierdzony&projekt=' + p.id + '" data-tip="Wymagania z dokumentów klienta, z których powstał ten harmonogram">' + icon('file-text') + '<span class="p07-tl-text">Wymagania</span></a>' +
        '<a class="btn btn-ghost btn-sm" href="p40-zasoby.html?projekt=' + p.id + '" data-tip="Kto i w jakim wymiarze pracuje w projekcie">' + icon('users') + '<span class="p07-tl-text">Obsada</span></a>' +
        '<button class="btn btn-primary" type="button" data-p07-shift>' + icon('calendar') + '<span class="pj-btn-text">Zgłoś przesunięcie</span></button>';
    }
    var s = bar.querySelector('[data-p07="search"]');
    if (s) { s.value = query; s.addEventListener('input', function () { query = s.value; render(); }); }
  }
  bar.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-p07-view]'))) { view = b.getAttribute('data-p07-view'); PJ.ui.set('view', view); toolbar(); render(); }
    else if ((b = e.target.closest('[data-p07-toggle]'))) {
      var k = b.getAttribute('data-p07-toggle'), on = b.getAttribute('aria-pressed') !== 'true';
      b.setAttribute('aria-pressed', String(on));
      if (k === 'lines') showLines = on; else if (k === 'baseline') showBase = on; else showCrit = on;
      PJ.ui.set(k === 'lines' ? 'lines' : k, on);
      render();
    }
    else if (e.target.closest('[data-p07-commit]')) commitmentsCtx();
    else if (e.target.closest('[data-p07-new]')) newInitiative();
    else if (e.target.closest('[data-p07-shift]')) shiftWindow(null);
  });

  function itemVisible(x) {
    if (filters.temat && x.it.theme !== filters.temat) return false;
    if (filters.klient) { var c = x.it.commitment && D.entity('commitment:' + x.it.commitment); if (!c || c.client !== filters.klient) return false; }
    return true;
  }
  function itemMatch(x) { var q = PJ.fold(query.trim()); return !q || PJ.fold(x.it.title).indexOf(q) >= 0; }

  // =============================================================================
  // Timeline helpers
  // =============================================================================
  var LW = 188;
  function geometry(from, to, minPpd) {
    var avail = Math.max(320, body.clientWidth - LW - 24), ppd = Math.max(minPpd, avail / (to - from + 1));
    return { from: from, to: to, ppd: ppd, W: Math.round((to - from + 1) * ppd), x: function (n) { return Math.round((n - from) * ppd); } };
  }
  var MONTHS = ['sty', 'lut', 'mar', 'kwi', 'maj', 'cze', 'lip', 'sie', 'wrz', 'paź', 'lis', 'gru'];
  function axisHtml(g, unit) {
    var out = '', d = new Date(g.from * 864e5);
    d.setUTCDate(1);
    var top = [], bottom = [];
    while (true) {
      var n = Math.round(d.getTime() / 864e5);
      if (n > g.to) break;
      var m = d.getUTCMonth(), y = d.getUTCFullYear(), nx = new Date(Date.UTC(y, m + 1, 1)), nn = Math.round(nx.getTime() / 864e5);
      var a = Math.max(n, g.from), b = Math.min(nn, g.to + 1);
      bottom.push('<span class="p07-ax-m" style="left:' + g.x(a) + 'px;width:' + (g.x(b) - g.x(a)) + 'px">' + MONTHS[m] + (unit === 'q' ? '' : ' ' + y) + '</span>');
      if (unit === 'q' && m % 3 === 0) { var qe = Math.round(Date.UTC(y, m + 3, 1) / 864e5); top.push('<span class="p07-ax-q" style="left:' + g.x(n) + 'px;width:' + (g.x(Math.min(qe, g.to + 1)) - g.x(n)) + 'px">Q' + (m / 3 + 1) + ' ' + y + '</span>'); }
      d = nx;
    }
    if (unit === 'w') {
      for (var w = g.from; w <= g.to; w++) if (new Date(w * 864e5).getUTCDay() === 1) top.push('<span class="p07-ax-w" style="left:' + g.x(w) + 'px">' + fds(w) + '</span>');
    }
    out = '<div class="p07-ax-top">' + top.join('') + '</div><div class="p07-ax-bottom">' + bottom.join('') + '</div>';
    return out;
  }
  // the line of today starts under the axis, so it never crosses the dates and month names
  function todayHtml(g, h, ax) { ax = ax || 0; return TODAY >= g.from && TODAY <= g.to ? '<div class="p07-today" style="left:' + (LW + g.x(TODAY)) + 'px;top:' + ax + 'px;height:' + (h - ax) + 'px"><span>dziś ' + fd(TODAY) + '</span></div>' : ''; }
  function path(a, b) {
    // elbow from the right edge of a to the left edge of b
    var x1 = a.x + a.w, y1 = a.y + a.h / 2, x2 = b.x, y2 = b.y + b.h / 2, mx = Math.max(x1 + 8, Math.min(x2 - 8, x1 + 14));
    if (x2 - 6 < x1) mx = x1 + 8;
    return 'M' + x1 + ' ' + y1 + ' H' + mx + ' V' + y2 + ' H' + (x2 - 2);
  }

  // product dependencies leave from under the bar, so the line never crosses the bar's own label
  function pathBelow(a, b) {
    var x1 = a.x + a.w - 10, y1 = a.y + a.h, yb = b.y + b.h / 2, below = y1 + 8;
    return 'M' + x1 + ' ' + y1 + ' V' + below + ' H' + (b.x - 10) + ' V' + yb + ' H' + (b.x - 2);
  }

  // =============================================================================
  // Product: quarter timeline
  // =============================================================================
  var LINE_COLOR = { '2.3': 'warn', '2.4': 'ok', '2.5': 'info', '2.6': 'muted' };
  function renderTimeline() {
    var g = geometry(RANGE.from, RANGE.to, 3.2), rows = [], rects = {}, y = 0, AX = 48;
    function row(h, label, inner, cls) { rows.push('<div class="p07-row' + (cls ? ' ' + cls : '') + '" style="height:' + h + 'px"><div class="p07-lab">' + label + '</div><div class="p07-can" style="width:' + g.W + 'px">' + inner + '</div></div>'); y += h; }
    // versions as milestones; close ones share one label
    var rels = IS_TF ? [['0.4.0-beta.1', '2026-11-26'], ['0.4.0-beta.2', '2026-12-17']] : [['2.4.4', '2026-12-10'], ['2.3.10', '2026-12-11'], ['2.5.0', '2026-12-15'], ['2.6.0', '2027-03-26', true]];
    // markers of versions a day apart would cover each other: the later one moves right far enough to be clicked
    var lastX = -100;
    var vh = rels.map(function (r) {
      var rel = D.release(r[0]), n = dn(r[1]), mx = Math.max(g.x(n), lastX + 16);
      lastX = mx;
      return '<button class="p07-ms' + (r[2] ? ' is-plan' : '') + '" type="button" style="left:' + mx + 'px" ' + (rel ? 'data-entity="release:' + r[0] + '" data-peek="release:' + r[0] + '"' : 'data-p07-v26 data-tip="2.6 planowane w Q1 2027, data po planowaniu Sprintu 52"') + ' aria-label="Wydanie ' + r[0] + '"></button>';
    }).join('') + (IS_TF ? '<span class="p07-ms-lab" style="left:' + (g.x(dn('2026-12-17')) + 12) + 'px"><b>0.4.0-beta.2</b> <span class="pj-muted">17.12 · kanał beta</span></span>' : '') + (IS_TF ? '' : '<span class="p07-ms-lab" style="left:' + (g.x(dn('2026-12-15')) + 12) + 'px">2.4.4 · 2.3.10 · <b>2.5.0</b> <span class="pj-muted">10-15.12</span></span><span class="p07-ms-lab" style="left:' + (g.x(dn('2027-03-26')) + 12) + 'px"><b>2.6</b> <span class="pj-muted">Q1 2027</span></span>') +
      '<span class="p07-cra" style="left:' + g.x(dn('2027-12-11')) + 'px" data-tip-wide data-tip="CRA: pełne stosowanie od 11.12.2027; wymagania Załącznika I muszą być spełnione w wydaniach po tej dacie">CRA 11.12.2027</span>';
    if (!IS_RD) row(40, '<span class="p07-lab-t">' + icon('rocket') + 'Wersje</span>', vh, 'is-versions');
    if (showLines && !IS_RD) {
      if (IS_TF) row(26, '<span class="p07-lab-s">Linia 0.4</span>', '<div class="p07-band is-info is-open" style="left:' + g.x(dn('2026-10-01')) + 'px;width:' + (g.x(RANGE.to) - g.x(dn('2026-10-01'))) + 'px"><span>kanał beta · okres wsparcia do zadeklarowania dla pierwszej linii stabilnej</span></div>');
      else ['2.3', '2.4', '2.5', '2.6'].forEach(function (l) {
        var line = D.lines.filter(function (x) { return x.id === l; })[0], start = l === '2.5' ? dn('2026-12-15') : l === '2.6' ? dn('2027-03-26') : RANGE.from;
        var end = line && line.supportTo ? dn(line.supportTo) : RANGE.to, beyond = end > RANGE.to;
        var inst = D.installs.filter(function (i) { return i.version.indexOf(l + '.') === 0 && i.env === 'produkcja'; }).map(function (i) { return D.client(i.client).short; });
        var lab = l === '2.3' ? 'koniec wsparcia ' + F.date(line.supportTo) + ' · za <span data-bind="lines.l23DaysLeft">' + D.facts.lines.l23DaysLeft + '</span> dni' + (inst.length ? ' · ' + esc(inst.join(', ')) + ' na 2.3.9' : '') : line ? 'wsparcie do ' + F.date(line.supportTo) + (inst.length ? ' · produkcja: ' + esc(inst.join(', ')) : '') : 'planowana';
        var x1 = g.x(start), x2 = g.x(Math.min(end, RANGE.to) + 1);
        row(26, '<span class="p07-lab-s">Linia ' + l + '</span>', '<div class="p07-band is-' + LINE_COLOR[l] + (beyond ? ' is-open' : '') + (l === '2.6' ? ' is-plan' : '') + '" style="left:' + x1 + 'px;width:' + (x2 - x1) + 'px"><span>' + lab + '</span></div>' + (!beyond && line ? '<span class="p07-band-end is-' + LINE_COLOR[l] + '" style="left:' + x2 + 'px" data-tip="Koniec wsparcia linii ' + l + ': ' + F.date(line.supportTo) + '"></span>' : ''), 'is-line');
      });
    }
    // themes: initiatives in lanes without overlap
    RM.themes.forEach(function (th) {
      var list = items.filter(function (x) { return x.it.theme === th.id && itemVisible(x); });
      if (filters.temat && filters.temat !== th.id) return;
      var lanes = [];
      list.forEach(function (x) { var l = 0; while (lanes[l] && lanes[l] >= x.s - 40) l++; lanes[l] = x.e; x.lane = l; });
      var h = Math.max(1, lanes.length) * 44 + 20, top = y;
      var inner = list.map(function (x) {
        var it = x.it, bx = g.x(x.s), bw = Math.max(24, g.x(x.e + 1) - bx), by = 14 + x.lane * 44, cm = it.commitment && D.entity('commitment:' + it.commitment);
        rects[it.id] = { x: bx, y: top + AX + by, w: bw, h: 28 };
        return '<button class="p07-bar is-' + it.horizon + (itemMatch(x) ? '' : ' is-dim') + '" type="button" data-p07-item="' + it.id + '" style="left:' + bx + 'px;top:' + by + 'px;width:' + bw + 'px"><i style="--p:' + it.progress + '"></i><span class="p07-bar-t">' + esc(it.title) + '</span>' +
          '<span class="p07-bar-s">' + (it.release ? it.release : IS_RD ? 'etap badań' : 'bez wersji') + (it.progress ? ' · ' + Math.round(it.progress * 100) + '%' : '') + '</span></button>' +
          (cm ? '<button class="p07-flag is-' + cm.risk + '" type="button" style="left:' + g.x(dn(cm.due)) + 'px;top:' + (by - 3) + 'px" data-peek="commitment:' + cm.id + '" data-entity="commitment:' + cm.id + '" aria-label="Zobowiązanie: ' + esc(cm.title) + '">' + icon('flag') + '<span>' + esc(D.client(cm.client).short) + ' ' + F.date(cm.due) + '</span></button>' : '');
      }).join('') || '<span class="p07-empty">brak inicjatyw dla filtrów</span>';
      row(h, '<span class="p07-lab-t">' + icon('tag') + esc(th.label) + '</span><span class="pj-muted p07-lab-n">' + list.length + '</span>', inner, 'is-theme');
    });
    var H = y;
    var svg = '<svg class="p07-deps" width="' + g.W + '" height="' + H + '" style="left:' + LW + 'px;top:' + AX + 'px" aria-hidden="true"><defs><marker id="p07-arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0L10 5L0 10z" class="p07-arr"/></marker></defs>' +
      DEPS.filter(function (d) { return rects[d[0]] && rects[d[1]]; }).map(function (d) { var a = shift(rects[d[0]], AX), b = shift(rects[d[1]], AX); return '<path class="p07-dep" d="' + pathBelow(a, b) + '" marker-end="url(#p07-arr)"><title>' + esc(d[2]) + '</title></path>'; }).join('') + '</svg>';
    function shift(r, dy) { return { x: r.x, y: r.y - dy, w: r.w, h: r.h }; }
    body.innerHTML = '<div class="p07-tl" data-p07="scroll"><div class="p07-inner" style="width:' + (LW + g.W) + 'px">' +
      '<div class="p07-axis" style="height:' + AX + 'px"><div class="p07-lab"><span class="pj-muted">Temat</span></div><div class="p07-can" style="width:' + g.W + 'px">' + axisHtml(g, 'q') + '</div></div>' +
      rows.join('') + svg + todayHtml(g, H + AX, AX) + '</div></div>' +
      '<div class="p07-legend"><span><i class="p07-lg-bar is-teraz"></i>Teraz</span><span><i class="p07-lg-bar is-nastepnie"></i>Następnie</span><span><i class="p07-lg-bar is-pozniej"></i>Później</span><span>' + icon('flag', 'icon-sm') + 'zobowiązanie wobec klienta</span><span><i class="p07-lg-dep"></i>zależność</span><span class="pj-spacer"></span><span class="pj-muted">najedź na flagę: klient, termin, stan</span></div>';
    PJ.hydrate(body);
    var sc2 = body.querySelector('[data-p07="scroll"]'), keep = PJ.ui.get('scrollX', null);
    if (keep !== null) sc2.scrollLeft = keep;
    sc2.addEventListener('scroll', function () { PJ.ui.set('scrollX', sc2.scrollLeft); }, { passive: true });
  }

  // ----- Product: horizons -----
  function nTasks(id) { var n = (TASKS_OF[id] || []).length; return n + ' ' + PJ.plural(n, 'zadanie', 'zadania', 'zadań'); }
  function nReq(id) { var n = (REQUESTS[id] || []).length; return n + ' ' + PJ.plural(n, 'prośba klienta', 'prośby klientów', 'próśb klientów'); }
  function renderHorizons() {
    var cols = RM.horizons.map(function (h) {
      var list = items.filter(function (x) { return x.it.horizon === h.id && itemVisible(x); });
      return '<section class="pj-panel p07-hz"><header class="pj-panel-head">' + icon(h.id === 'teraz' ? 'zap' : h.id === 'nastepnie' ? 'arrow-r' : 'clock') + '<span class="pj-panel-title">' + h.label + (h.sub ? ' <span class="pj-muted">· ' + esc(h.sub) + '</span>' : '') + '</span><span class="pj-panel-count">' + list.length + '</span></header><div class="pj-panel-body">' +
        list.map(function (x) {
          var it = x.it, th = RM.themes.filter(function (t) { return t.id === it.theme; })[0], cm = it.commitment && D.entity('commitment:' + it.commitment);
          return '<button class="p07-card' + (itemMatch(x) ? '' : ' is-dim') + '" type="button" data-p07-item="' + it.id + '"><span class="p07-card-top"><span class="pj-label">' + esc(th.label) + '</span><span class="pj-spacer"></span>' + (it.release ? '<span class="pj-key">' + it.release + '</span>' : '<span class="pj-muted">bez wersji</span>') + '</span>' +
            '<span class="p07-card-title">' + esc(it.title) + '</span>' + (it.progress ? '<span class="pj-progress"><i style="--p:' + it.progress + '"></i></span><span class="p07-card-sub">' + Math.round(it.progress * 100) + '% zrobione · ' + nTasks(it.id) + '</span>' : '<span class="p07-card-sub">' + ((TASKS_OF[it.id] || []).length ? nTasks(it.id) + ' w backlogu' : 'bez zadań') + ' · ' + nReq(it.id) + '</span>') +
            (cm ? '<span class="st ' + (cm.risk === 'warn' ? 'warn' : 'ok') + ' p07-card-cm" data-peek="commitment:' + cm.id + '">' + icon('flag') + esc(D.client(cm.client).short) + ' do ' + F.date(cm.due) + '</span>' : '') + '</button>';
        }).join('') + (!list.length ? '<div class="pj-empty">' + icon('roadmap') + '<b>Pusto</b><span>Nic nie pasuje do filtrów.</span></div>' : '') + '</div></section>';
    }).join('');
    body.innerHTML = '<div class="p07-hzs">' + cols + '</div>';
    PJ.hydrate(body);
  }

  // ----- Initiative in the context panel: tasks with progress, commitments, client requests -----
  function itemCtx(id) {
    var x = items.filter(function (i) { return i.it.id === id; })[0];
    if (!x) return;
    var it = x.it, th = RM.themes.filter(function (t) { return t.id === it.theme; })[0], tasks = (TASKS_OF[it.id] || []).map(D.task).filter(Boolean);
    var cms = COMMITS.filter(function (c) { return c.id === it.commitment; }), reqs = REQUESTS[it.id] || [];
    PJ.ctx({ type: 'Inicjatywa roadmapy', icon: 'roadmap', key: it.release ? 'wersja ' + it.release : '', title: it.title, ref: 'roadmap:' + it.id,
      sub: '<span class="pj-label">' + esc(th.label) + '</span><span>' + fd(x.s) + '-' + fd(x.e) + '</span>' + (it.progress ? '<span>' + Math.round(it.progress * 100) + '% zrobione</span>' : ''),
      tabs: [
        { id: 'zadania', label: 'Zadania', n: tasks.length || null, render: function () {
          return tasks.length ? '<div class="p07-tasks">' + tasks.map(function (t) {
            var c = stepCat(t);
            return '<button class="pj-row" type="button" data-open-tab="task:' + t.key + '" data-peek="task:' + t.key + '"><span class="cell-ico" data-t="' + t.type + '">' + icon({ feature: 'zap', bug: 'bug', tech: 'settings', security: 'shield' }[t.type] || 'file') + '</span><span class="cell-2"><span class="cell-title">' + esc(t.title) + (t.conf ? ' ' + icon('lock', 'icon-sm') : '') + '</span><span class="cell-sub"><span class="pj-key">' + t.key + '</span> · ' + esc(PJ.stepLabel(t.proc, t.step)) + '</span></span><span class="pj-row-meta"><span class="pj-progress' + (c === 'done' ? ' is-ok' : '') + '" style="width:64px"><i style="--p:' + CAT_P[c] + '"></i></span><span>' + Math.round(CAT_P[c] * 100) + '%</span></span></button>';
          }).join('') + '</div><div class="pj-muted" style="font-size:11px">Postęp z kroku procedury: do zrobienia 0%, w toku 45%, weryfikacja 80%, gotowe 100%. Klik otwiera zadanie w nowej karcie.</div>'
            : '<div class="pj-empty">' + icon('board') + '<b>Brak zadań</b><span>' + (it.id === 'rm-sso' ? 'Start prac w Sprincie 52 (04.01.2027); termin dla Szpitala 26.02.2027 jest zagrożony.' : 'Inicjatywa czeka na rozpisanie.') + '</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-cmd="new.task">' + icon('plus') + 'Nowe zadanie</button></div></div>';
        } },
        { id: 'zobowiazania', label: 'Zobowiązania', n: cms.length || null, render: function () {
          return cms.length ? cms.map(function (c) { return PJ.rowHtml('commitment:' + c.id) + '<dl class="pj-props"><dt>Klient</dt><dd>' + esc(D.client(c.client).name) + '</dd><dt>Obiecany termin</dt><dd>' + F.date(c.due) + '</dd><dt>Stan</dt><dd>' + PJ.st(c.risk === 'warn' ? 'warn' : 'ok', c.state) + '</dd>' + (c.note ? '<dt>Uwagi</dt><dd>' + esc(c.note) + '</dd>' : '') + '<dt>Zapas</dt><dd>' + (c.due ? Math.round((dn(c.due) - x.e)) + ' dni między końcem inicjatywy a terminem' : '-') + '</dd></dl>'; }).join('')
            : '<div class="pj-empty">' + icon('flag') + '<b>Bez zobowiązań</b><span>Nikomu nie obiecaliśmy terminu tej inicjatywy.</span></div>';
        } },
        { id: 'prosby', label: 'Prośby klientów', n: reqs.length || null, render: function () {
          return reqs.length ? reqs.map(function (r) { return '<div class="pj-row" style="cursor:default"><span class="cell-ico">' + icon('building') + '</span><span class="cell-2"><span class="cell-title">' + esc(r[1]) + '</span><span class="cell-sub">' + esc(D.client(r[0]).short) + ' · ' + esc(r[2]) + '</span></span></div>'; }).join('') +
            '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p07-req="' + it.id + '">' + icon('plus') + 'Dodaj prośbę klienta</button></div>' : '<div class="pj-empty">' + icon('message') + '<b>Brak próśb</b></div>';
        } }
      ] });
  }
  function release26Ctx() {
    var list = items.filter(function (x) { return x.it.release === '2.6'; });
    PJ.ctx({ type: 'Wersja planowana', icon: 'rocket', key: '2.6', title: 'NextApp 2.6 · Q1 2027', sub: PJ.st('muted', 'planowana') + '<span>data po planowaniu Sprintu 52</span>', tabs: [{ id: 'zakres', label: 'Zakres', n: list.length, render: function () {
      return list.map(function (x) { return PJ.rowHtml('roadmap:' + x.it.id); }).join('') + '<div class="pj-muted" style="font-size:11px">Linia 2.6 dostanie okres wsparcia 5 lat od wydania (profil CRA). Zobowiązania: Energetyka do 31.03.2027, Szpital do 26.02.2027.</div>';
    } }] });
  }
  function commitmentsCtx() {
    PJ.ctx({ type: 'Co obiecaliśmy klientom', icon: 'flag', title: 'Zobowiązania wobec klientów', sub: '<span>' + COMMITS.length + ' zobowiązania · ' + D.clients.length + ' klientów</span>', tabs: [{ id: 'lista', label: 'Według klienta', render: function () {
      return D.clients.map(function (c) {
        var list = COMMITS.filter(function (x) { return x.client === c.id; });
        return list.length ? '<section><div class="pj-sec-title">' + icon('building') + esc(c.name) + '<span class="n">' + list.length + '</span></div>' + list.map(function (x) { return PJ.rowHtml('commitment:' + x.id); }).join('') + '</section>' : '';
      }).join('');
    } }] });
  }
  body.addEventListener('click', function (e) {
    var b = e.target.closest('[data-p07-item]');
    if (b) { body.querySelectorAll('.is-active[data-p07-item]').forEach(function (n) { n.classList.remove('is-active'); }); b.classList.add('is-active'); itemCtx(b.getAttribute('data-p07-item')); return; }
    if (e.target.closest('[data-p07-v26]')) { release26Ctx(); return; }
    var g = e.target.closest('[data-p07-task]');
    if (g) { body.querySelectorAll('.is-active[data-p07-task]').forEach(function (n) { n.classList.remove('is-active'); }); g.classList.add('is-active'); taskCtx(g.getAttribute('data-p07-task')); }
  });
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-p07-req]');
    if (b) PJ.toast('Nowa prośba klienta: wybierz klienta i źródło (e-mail, telefon, spotkanie)', { tone: 'info' });
    var s = e.target.closest && e.target.closest('[data-p07-shift-task]');
    if (s) shiftWindow(s.getAttribute('data-p07-shift-task'));
  });
  function newInitiative() {
    var w = PJ.window({ title: 'Nowa inicjatywa', icon: 'roadmap', size: 'sm', body: '<div class="pj-form"><label>Tytuł</label><input class="input" name="t" autofocus placeholder="Co dostarczymy?"><label>Temat</label><select class="select" name="th">' + RM.themes.map(function (t) { return '<option value="' + t.id + '">' + esc(t.label) + '</option>'; }).join('') + '</select>' +
      '<label>Horyzont</label><select class="select" name="h"><option value="nastepnie">Następnie (2.6, Q1 2027)</option><option value="pozniej">Później</option></select></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ni-ok>' + icon('plus') + 'Dodaj</button>',
      onOpen: function (bd) { bd.querySelector('[data-ni-ok]').addEventListener('click', function () {
        var t = bd.querySelector('[name="t"]').value.trim();
        if (!t) { PJ.toast('Wpisz tytuł', { tone: 'warn' }); bd.querySelector('[name="t"]').focus(); return; }
        var h = bd.querySelector('[name="h"]').value, id = 'rm-new-' + items.length, it = { id: id, theme: bd.querySelector('[name="th"]').value, horizon: h, release: h === 'nastepnie' ? '2.6' : null, title: t, progress: 0 };
        var x = { it: it, s: dn(h === 'nastepnie' ? '2027-02-01' : '2027-06-01'), e: dn(h === 'nastepnie' ? '2027-03-26' : '2027-09-30') };
        items.push(x); TASKS_OF[id] = []; REQUESTS[id] = []; w.close(); render();
        PJ.toast('Dodano inicjatywę „' + t + '”', { undo: function () { items.splice(items.indexOf(x), 1); render(); } });
      }); } });
  }

  // =============================================================================
  // Deployment Gantt (project WD)
  // =============================================================================
  var STREAMS = PLAN.streams, LASTMS = WD ? D.deployment.milestones[2] : PLAN.milestones[PLAN.milestones.length - 1] || { date: GP.golive || '2027-06-30', title: 'Koniec' };
  function T(id, stream, title, s, e, o) { var t = { id: id, stream: stream, title: title, s: dn(s), e: dn(e), deps: [], p: 0, who: null }; for (var k in o) t[k] = o[k]; t.bs = t.s; t.be = t.e; return t; }
  var EXT = { id: 'EXT', title: 'NextApp 2.5.0', e: dn(D.release('2.5.0').planned) };
  var G = dn(LASTMS.date) + (WD ? 0 : 1);
  // the deployment tasks are PJ_DATA.deploymentTasks (P05 of the subproject WD shows the same list)
  var tasks = PLAN.tasks.map(function (d) { return T(d[0], d[1], d[2], d[3], d[4], d[5]); });
  // every bar is a task of P05 and P06: the key (WD-nn) comes from the same record
  D.tasksOf(GP.id, false).forEach(function (w) { tasks.forEach(function (t) { if (t.id === w.gantt) t.key = w.key; }); });
  var GOLIVE_DEPS = WD ? ['M4', 'S3'] : tasks.filter(function (t) { return !tasks.some(function (x) { return x.deps.indexOf(t.id) >= 0; }); }).map(function (t) { return t.id; });
  var byId = {};
  tasks.forEach(function (t) { byId[t.id] = t; });
  function get(list, id) { return id === 'EXT' ? EXT : list.filter(function (t) { return t.id === id; })[0]; }
  // forward pass: a task starts no earlier than the next working day after its predecessors; it is never pulled earlier
  function schedule(list) {
    list.forEach(function (t) {
      if (t.done || !t.deps.length) return;
      var lim = Math.max.apply(null, t.deps.map(function (d) { return get(list, d).e; })), earliest = nextWork(lim);
      if (earliest > t.s) { var d = wdays(t.s, t.e); t.s = earliest; t.e = addWork(earliest, d - 1); }
    });
    return list;
  }
  // backward pass from go-live: latest finish, float in working days, critical = the smallest float among open tasks
  function floats(list) {
    var succ = {};
    list.forEach(function (t) { t.deps.forEach(function (d) { (succ[d] = succ[d] || []).push(t); }); });
    var end = prevWork(G);
    list.slice().reverse().forEach(function (t) {
      var ss = succ[t.id] || [], lf = ss.length ? Math.min.apply(null, ss.map(function (s) { return prevWork(s.ls); })) : end;
      if (GOLIVE_DEPS.indexOf(t.id) >= 0) lf = Math.min(lf, end); if (!WD && t.ms) lf = Math.min(lf, dn(D.plan(GP.id).milestones.filter(function (m) { return m.id === t.ms; })[0].date));
      t.lf = lf; t.ls = subWork(lf, wdays(t.s, t.e) - 1); t.float = lf > t.e ? wdays(t.e + 1, lf) : lf === t.e ? 0 : -wdays(lf + 1, t.e);
    });
    if (!WD) { var own = list.filter(function (t) { return !t.ms; }), least = own.length ? Math.min.apply(null, own.map(function (t) { return t.float; })) : 0; list.forEach(function (t) { t.crit = !t.done && t.float <= least; }); return least; }
    var o1 = (succ.EXT || []).map(function (s) { return prevWork(s.ls); });
    EXT.lf = o1.length ? Math.min.apply(null, o1) : EXT.e; EXT.float = EXT.lf > EXT.e ? wdays(EXT.e + 1, EXT.lf) : 0;
    var M4 = get(list, 'M4'), feed = M4.deps.map(function (d) { return get(list, d).float; });
    var buffer = Math.min.apply(null, feed);
    list.forEach(function (t) { t.crit = !t.done && (t.float <= buffer || t.id === 'M4'); });
    return buffer;
  }
  var DELAY = { id: 'M2', days: 3, cause: D.deployment.delay.cause, side: 'klient', note: 'Dostęp do bazy źródłowej Oracle udostępniony 02.12 zamiast 27.11 (e-mail Tomasza Grabowskiego 02.12 08:12).' };
  var baseBuffer = floats(tasks.map(function (t) { var c = {}; for (var k in t) c[k] = t[k]; return c; }));
  // the reported delay: the trial migration ends 3 working days later; "wdrozenie" shows it already re-planned
  if (WD) { byId.M2.e = addWork(byId.M2.be, DELAY.days); byId.M2.delay = DELAY; }
  if (sc.scene !== 'przesuniecie') schedule(tasks);
  var applied = sc.scene !== 'przesuniecie';

  function ganttMeta(buffer) {
    var m = bar.querySelector('[data-p07="gmeta"]');
    if (m && !WD) m.innerHTML = esc(LASTMS.title) + ' <b>' + F.date(LASTMS.date) + '</b> · zapas <b class="' + (buffer <= 1 ? 'p07-bad' : '') + '">' + dni(Math.max(0, buffer)) + '</b>';
    else if (m) m.innerHTML = 'Go-live <b>' + F.date(D.deployment.milestones[2].date) + '</b> · zapas <b class="' + (buffer <= 1 ? 'p07-bad' : '') + '">' + dni(buffer) + '</b> · wymaga NextApp 2.5.0 (' + F.date(D.release('2.5.0').planned) + ')';
  }
  function renderGantt() {
    if (EMPTY) {
      var hasReq = GP.modules.indexOf('wymagania') >= 0;
      body.innerHTML = '<div class="pj-empty">' + icon('calendar') + '<b>Ten projekt nie ma jeszcze harmonogramu</b><span>' + (hasReq ? 'Ułożysz go z wymagań i dokumentów klienta.' : 'Włącz moduł Wymagania albo dodaj zadania z terminami.') + '</span><div class="pj-actions"><a class="btn btn-primary" data-same-tab href="' + (hasReq ? 'p39-wymagania.html' : 'p04-ustawienia.html') + '?projekt=' + GP.id + '&jako=' + D.me + '">' + (hasReq ? 'Ułóż harmonogram' : 'Ustawienia projektu') + '</a></div></div>'; return;
    }
    var buffer = floats(tasks);
    ganttMeta(buffer);
    var g = WD ? geometry(dn('2026-10-05'), dn('2027-01-22'), 6) : geometry(tasks.reduce(function (m, t) { return Math.min(m, t.s); }, TODAY) - 7, G + 14, 6), rows = [], rects = {}, y = 0, AX = 48, RH = 44;
    function row(h, label, inner, cls) { rows.push('<div class="p07-row' + (cls ? ' ' + cls : '') + '" style="height:' + h + 'px"><div class="p07-lab">' + label + '</div><div class="p07-can" style="width:' + g.W + 'px">' + inner + '</div></div>'); y += h; }
    // weekends as a light background
    var wk = '';
    for (var n = g.from; n <= g.to; n++) if (!isWork(n)) wk += '<i style="left:' + g.x(n) + 'px;width:' + Math.ceil(g.ppd) + 'px"></i>';
    // milestones and the product dependency
    var msList = PLAN.milestones;
    var ms = msList.map(function (m, i) {
      var n = dn(m.date), done = m.state === 'dotrzymany', nx = msList[i + 1] ? g.x(dn(msList[i + 1].date)) - g.x(n) - 22 : 400;
      if (m.id === 'ms-golive') rects.GO = { x: g.x(n), y: y + AX + 10, w: 14, h: 14 };
      return '<button class="p07-ms' + (done ? ' is-done' : '') + (m.id === 'ms-golive' && showCrit ? ' is-crit' : '') + '" type="button" style="left:' + g.x(n) + 'px" data-entity="milestone:' + m.id + '" data-peek="milestone:' + m.id + '" aria-label="' + esc(m.title) + '"></button><span class="p07-ms-lab is-fit" style="left:' + (g.x(n) + 12) + 'px;max-width:' + Math.max(40, nx) + 'px" data-tip="' + esc(m.title + ' · ' + F.date(m.date) + ' · ' + m.state) + '">' + esc(m.title) + ' <span class="pj-muted">' + F.date(m.date) + '</span></span>';
    }).join('');
    row(36, '<span class="p07-lab-t">' + icon('milestone') + 'Kamienie milowe</span>', ms, 'is-versions');
    if (WD) rects.EXT = { x: g.x(EXT.e), y: y + AX + 10, w: 14, h: 14 };
    if (WD) row(36, '<span class="p07-lab-t">' + icon('link') + 'Zależności</span>', '<button class="p07-ms is-ext' + (EXT.float <= buffer && showCrit ? ' is-crit' : '') + '" type="button" style="left:' + g.x(EXT.e) + 'px" data-entity="release:2.5.0" data-peek="release:2.5.0" aria-label="NextApp 2.5.0"></button><span class="p07-ms-lab" style="left:' + (g.x(EXT.e) + 12) + 'px">NextApp 2.5.0 <span class="pj-muted">' + fd(EXT.e) + ' · może się spóźnić najwyżej ' + dni(EXT.float) + '</span></span>', 'is-versions');
    STREAMS.forEach(function (st) {
      var list = tasks.filter(function (t) { return t.stream === st; });
      row(28, '<span class="p07-lab-t is-stream">' + esc(st) + '</span>', '', 'is-stream');
      list.forEach(function (t) {
        var bx = g.x(t.s), bw = Math.max(8, g.x(t.e + 1) - bx), top = y + AX + 8;
        rects[t.id] = { x: bx, y: top, w: bw, h: 22 };
        var late = t.e > t.be ? wdays(t.be + 1, t.e) : 0, conflict = t.deps.some(function (d) { return get(tasks, d).e >= t.s; });
        var inner = (showBase ? '<span class="p07-base" style="left:' + g.x(t.bs) + 'px;width:' + Math.max(6, g.x(t.be + 1) - g.x(t.bs)) + 'px" data-tip="Plan bazowy: ' + fd(t.bs) + '-' + fd(t.be) + '"></span>' : '') +
          '<button class="p07-gbar' + (t.done ? ' is-done' : '') + (t.crit && showCrit ? ' is-crit' : '') + (conflict ? ' is-conflict' : '') + '" type="button" data-p07-task="' + t.id + '" style="left:' + bx + 'px;width:' + bw + 'px"><i style="--p:' + t.p + '"></i>' +
          (t.delay ? '<span class="p07-late" style="left:' + (g.x(t.be + 1) - bx) + 'px;width:' + (bx + bw - g.x(t.be + 1)) + 'px"></span>' : '') + '</button>' +
          '<span class="p07-gt" style="left:' + (bx + bw + 8) + 'px">' + fds(t.s) + '-' + fds(t.e) + (late ? ' <b class="p07-bad">+' + dni(late) + (t.delay ? ' · ' + esc(t.delay.side) : '') + '</b>' : '') + (conflict ? ' <b class="p07-bad">' + icon('alert', 'icon-sm') + ' zaczyna się przed końcem poprzednika</b>' : '') + '</span>';
        row(RH, '<button class="p07-lab-task' + (t.crit && showCrit ? ' is-crit' : '') + '" type="button" data-p07-task="' + t.id + '"' + (t.title.length > 24 ? ' data-tip="' + esc(t.title) + '"' : '') + '><span class="cell-title">' + esc(t.title) + '</span><span class="cell-sub">' + (t.key ? t.key + ' · ' : '') + (t.done ? 'zakończone' : Math.round(t.p * 100) + '% · zapas ' + dni(Math.max(0, t.float))) + '</span></button>', inner, '');
      });
    });
    var H = y;
    var edges = [];
    tasks.forEach(function (t) { t.deps.forEach(function (d) { edges.push([d, t.id]); }); });
    GOLIVE_DEPS.forEach(function (d) { edges.push([d, 'GO']); });
    var svg = '<svg class="p07-deps" width="' + g.W + '" height="' + H + '" style="left:' + LW + 'px;top:' + AX + 'px" aria-hidden="true"><defs><marker id="p07-arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0L10 5L0 10z" class="p07-arr"/></marker><marker id="p07-arr-c" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0L10 5L0 10z" class="p07-arr is-crit"/></marker></defs>' +
      edges.filter(function (e) { return rects[e[0]] && rects[e[1]]; }).map(function (e) {
        var a = rects[e[0]], b = rects[e[1]], ta = e[0] === 'EXT' ? EXT : byId[e[0]], tb = byId[e[1]];
        var crit = showCrit && ta && ta.crit !== undefined && (e[0] === 'EXT' ? ta.float <= buffer : ta.crit) && (e[1] === 'GO' || (tb && tb.crit));
        var bad = tb && ta && ta.e >= tb.s;
        return '<path class="p07-dep' + (crit ? ' is-crit' : '') + (bad ? ' is-bad' : '') + '" d="' + path({ x: a.x, y: a.y - AX, w: a.w, h: a.h }, { x: b.x, y: b.y - AX, w: b.w, h: b.h }) + '" marker-end="url(#' + (crit || bad ? 'p07-arr-c' : 'p07-arr') + ')"/>';
      }).join('') + '</svg>';
    body.innerHTML = '<div class="p07-tl is-gantt" data-p07="scroll"><div class="p07-inner" style="width:' + (LW + g.W) + 'px">' +
      '<div class="p07-axis" style="height:' + AX + 'px"><div class="p07-lab"><span class="pj-muted">Strumień · zadanie</span></div><div class="p07-can" style="width:' + g.W + 'px">' + axisHtml(g, 'w') + '</div></div>' +
      '<div class="p07-weekends" style="left:' + LW + 'px;top:' + AX + 'px;width:' + g.W + 'px;height:' + H + 'px">' + wk + '</div>' +
      rows.join('') + svg + todayHtml(g, H + AX, AX) + '</div></div>' +
      '<div class="p07-legend"><span><i class="p07-lg-g"></i>plan</span>' + (showBase ? '<span><i class="p07-lg-base"></i>plan bazowy</span>' : '') + (showCrit ? '<span><i class="p07-lg-g is-crit"></i>ścieżka krytyczna</span>' : '') + '<span><i class="p07-lg-late"></i>opóźnienie</span><span><i class="p07-lg-dep"></i>zależność</span><span class="pj-spacer"></span><span class="pj-muted">kalendarz pn-pt, święta PL · klik w pasek: szczegóły</span></div>';
    PJ.hydrate(body);
    var sc2 = body.querySelector('[data-p07="scroll"]');
    sc2.scrollLeft = WD ? Math.max(0, g.x(dn('2026-11-02')) - 20) : 0;
  }
  function taskCtx(id) {
    var t = byId[id];
    if (!t) return;
    floats(tasks);
    var preds = t.deps.map(function (d) { return d === 'EXT' ? 'NextApp 2.5.0 (' + fd(EXT.e) + ')' : byId[d].title; }), succs = tasks.filter(function (x) { return x.deps.indexOf(id) >= 0; }).map(function (x) { return x.title; });
    if (WD && GOLIVE_DEPS.indexOf(id) >= 0) succs.push('Go-live');
    var late = t.e > t.be ? wdays(t.be + 1, t.e) : 0, ws = wdays(t.s, t.e);
    PJ.ctx({ type: 'Harmonogram · ' + t.stream, icon: 'calendar', title: t.title, sub: (t.crit ? PJ.st('bad', 'ścieżka krytyczna') : '') + (t.done ? PJ.st('ok', 'zakończone') : PJ.st('info', Math.round(t.p * 100) + '%')) + (late ? PJ.st('warn', '+' + dni(late)) : ''),
      menu: [{ label: 'Zgłoś przesunięcie', icon: 'calendar', run: function () { shiftWindow(id); } }, { label: 'Przypisz', icon: 'user-plus', items: D.people.slice(0, 8).map(function (p) { return { label: p.name, run: function () { t.who = p.id; PJ.toast('Przypisano: ' + p.name, { undo: function () {} }); taskCtx(id); } }; }) }],
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        return '<dl class="pj-props">' + (t.key ? '<dt>Zadanie</dt><dd><button class="pj-link" type="button" data-open-tab="task:' + t.key + '">' + t.key + '</button> <span class="pj-muted">karta, testy i procedura</span></dd>' : '') + '<dt>Plan</dt><dd>' + fd(t.s) + '-' + fd(t.e) + ' · ' + dni(ws) + '</dd><dt>Plan bazowy</dt><dd>' + fd(t.bs) + '-' + fd(t.be) + '</dd><dt>Odchylenie</dt><dd>' + (late ? '<b class="p07-bad">+' + dni(late) + '</b>' : 'brak') + '</dd>' +
          '<dt>Zapas</dt><dd>' + (t.done ? '-' : dni(Math.max(0, t.float)) + ' (najpóźniej do ' + fd(t.lf) + ')') + '</dd><dt>Prowadzi</dt><dd>' + PJ.who(t.who, { size: 'sm' }) + '</dd>' +
          '<dt>Poprzednicy</dt><dd>' + (esc(preds.join(', ')) || '-') + '</dd><dt>Następnicy</dt><dd>' + (esc(succs.join(', ')) || '-') + '</dd></dl>' +
          (t.delay ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Przesunięcie o ' + dni(t.delay.days) + '</div><div class="pj-box-text">Przyczyna: ' + esc(t.delay.cause) + ' (strona: ' + esc(t.delay.side) + '). ' + esc(t.delay.note) + '</div></div>' : '') +
          (t.done ? '' : '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p07-shift-task="' + t.id + '">' + icon('calendar') + 'Zgłoś przesunięcie</button></div>');
      } }] });
  }

  // ----- the delay window: cause, the new end, the re-plan of the successors (preview on a copy) -----
  function clone() { return tasks.map(function (t) { var c = {}; for (var k in t) c[k] = t[k]; c.deps = t.deps.slice(); return c; }); }
  var MAIL = (function () { var co = D.company(GP.company || 'company:energetyka'), h = D.handover(GP.id), p = h && h.people.length ? D.person(String(h.people[0]).replace('person:', '')) : co && co.persons && D.person(co.persons[0]); return WD ? D.client('energetyka').contacts[0].name : p ? p.name : 'osoba do kontaktu'; })();
  function shiftWindow(id) {
    var preset = !id && !applied;
    id = id || (WD ? 'M2' : tasks.filter(function (x) { return !x.done; })[0].id);
    var t = byId[id], fromEnd = preset ? t.be : t.e, open = tasks.filter(function (x) { return !x.done; });
    var w = PJ.window({ title: preset ? 'Przesunięcie: Migracja próbna o 3 dni rob.' : 'Zgłoś przesunięcie', icon: 'calendar', size: 'lg', body:
      '<div class="p07-sw"><div class="pj-form"><label>Zadanie</label><select class="select" name="task">' + open.map(function (x) { return '<option value="' + x.id + '"' + (x.id === id ? ' selected' : '') + '>' + esc(x.stream + ' · ' + x.title) + '</option>'; }).join('') + '</select>' +
      '<label>Przesunięcie</label><select class="select" name="days">' + [1, 2, 3, 4, 5].map(function (k) { return '<option value="' + k + '"' + (k === (preset ? DELAY.days : 1) ? ' selected' : '') + '>' + dni(k) + '</option>'; }).join('') + '</select>' +
      '<label>Przyczyna</label><select class="select" name="cause"><option value="klient"' + (preset ? ' selected' : '') + '>' + (WD ? 'Klient: brak dostępu do bazy źródłowej' : 'Klient: brak dostępu') + '</option><option value="klient2">Klient: opóźniona decyzja lub akceptacja</option><option value="my">Nasza strona: zasoby zespołu</option><option value="zew">Zewnętrzna: dostawca sprzętu</option></select>' +
      '<label>Opis</label><input class="input" name="note" value="' + esc(preset ? DELAY.note : '') + '" placeholder="Co się stało i od kiedy">' +
      '<label>Wariant</label><span class="p07-opts"><label><input type="radio" name="opt" value="shift" checked> Przesuń następników</label><label' + (id === 'M2' ? '' : ' hidden') + '><input type="radio" name="opt" value="shorten"> Skróć Weryfikację danych do 5 dni rob. (+ Paweł Szymański)</label></span></div>' +
      '<div class="p07-sw-prev" data-sw="prev"></div>' +
      '<div class="p07-sw-checks"><label><input type="checkbox" name="log" checked> Zapisz w rejestrze zmian harmonogramu (plan bazowy zostaje)</label><label><input type="checkbox" name="mail"> Powiadom klienta e-mailem: ' + esc(MAIL) + '</label></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-sw-ok>' + icon('check') + 'Zastosuj przeplanowanie</button>',
      onOpen: function (bd) {
        var sel = bd.querySelector('[name="task"]'), days = bd.querySelector('[name="days"]'), cause = bd.querySelector('[name="cause"]');
        function sync() { bd.querySelector('[name="mail"]').checked = /^klient/.test(cause.value); }
        function plan() {
          var tid = sel.value, k = +days.value, c = clone(), ct = c.filter(function (x) { return x.id === tid; })[0];
          var base = preset && tid === id ? fromEnd : byId[tid].e;
          ct.e = addWork(base, k);
          var opt = bd.querySelector('[name="opt"]:checked').value;
          if (opt === 'shorten' && tid === 'M2') { var m3 = c.filter(function (x) { return x.id === 'M3'; })[0]; m3.e = addWork(m3.s, 4); }
          schedule(c);
          if (opt === 'shorten' && tid === 'M2') { var m3b = c.filter(function (x) { return x.id === 'M3'; })[0]; m3b.e = addWork(m3b.s, 4); schedule(c); }
          var bufAfter = floats(c), bufBefore = preset ? baseBuffer : floats(clone());
          floats(tasks);
          return { c: c, tid: tid, k: k, base: base, bufAfter: bufAfter, bufBefore: bufBefore };
        }
        function preview() {
          var r = plan(), changes = r.c.filter(function (x) { var o = byId[x.id]; return x.id !== r.tid && (x.s !== (preset ? o.bs : o.s) || x.e !== (preset ? o.be : o.e)); });
          var m4 = WD ? r.c.filter(function (x) { return x.id === 'M4'; })[0] : r.c.reduce(function (m, x) { return x.e > m.e ? x : m; }), slip = m4.e >= G;
          bd.querySelector('[data-sw="prev"]').innerHTML = '<div class="pj-sec-title">' + icon('route') + 'Propozycja przeplanowania</div><table class="pj-matrix"><thead><tr><th>Zadanie</th><th>Było</th><th>Będzie</th><th>Zmiana</th></tr></thead><tbody>' +
            '<tr class="is-src"><td><b>' + esc(byId[r.tid].title) + '</b></td><td>koniec ' + fd(r.base) + '</td><td>koniec ' + fd(addWork(r.base, r.k)) + '</td><td><b class="p07-bad">+' + dni(r.k) + '</b></td></tr>' +
            changes.map(function (x) { var o = byId[x.id], os = preset ? o.bs : o.s, oe = preset ? o.be : o.e, dlt = x.e > oe ? wdays(oe + 1, x.e) : -wdays(x.e + 1, oe); return '<tr><td>' + esc(x.title) + '</td><td>' + fd(os) + '-' + fd(oe) + '</td><td>' + fd(x.s) + '-' + fd(x.e) + '</td><td>' + (dlt > 0 ? '+' + dni(dlt) : dlt < 0 ? '-' + dni(-dlt) : 'bez zmian') + '</td></tr>'; }).join('') +
            (changes.length ? '' : '<tr><td colspan="4" class="pj-muted">Następnicy mają zapas: żadne inne zadanie się nie przesuwa.</td></tr>') + '</tbody></table>' +
            '<div class="p07-sw-eff"><div class="p07-eff"><span class="pj-muted">' + (WD ? 'Go-live' : esc(LASTMS.title)) + '</span><b class="' + (slip ? 'p07-bad' : '') + '">' + (slip ? fd(nextWork(m4.e)) + ' (przesunięty)' : F.date(LASTMS.date) + ' bez zmian') + '</b></div>' +
            '<div class="p07-eff"><span class="pj-muted">Zapas ścieżki krytycznej</span><b class="' + (r.bufAfter < r.bufBefore ? 'p07-bad' : '') + '">' + dni(r.bufBefore) + ' → ' + dni(Math.max(0, r.bufAfter)) + '</b></div>' +
            (WD ? '<div class="p07-eff"><span class="pj-muted">Szkolenia administratorów</span><b>' + F.date(D.deployment.milestones[1].date) + ' bez zmian</b></div>' : '') + '</div>' +
            (bd.querySelector('[name="opt"]:checked').value === 'shorten' ? '<div class="p07-note">Skrócenie wymaga Pawła Szymańskiego na 3 dni (obciążenie 61% → 76%). Testy akceptacyjne i tak czekają na instalację NextApp 2.5.0 (17.12).</div>' : '');
        }
        [sel, days, cause].forEach(function (x) { x.addEventListener('change', function () { if (x === cause) sync(); preview(); }); });
        bd.querySelectorAll('[name="opt"]').forEach(function (x) { x.addEventListener('change', preview); });
        sel.addEventListener('change', function () { var opt2 = bd.querySelectorAll('.p07-opts > label')[1]; opt2.hidden = sel.value !== 'M2'; if (sel.value !== 'M2') bd.querySelector('[name="opt"][value="shift"]').checked = true; preview(); });
        sync();
        preview();
        bd.querySelector('[data-sw-ok]').addEventListener('click', function () {
          var r = plan(), before = clone(), wasApplied = applied, mail = bd.querySelector('[name="mail"]').checked;
          r.c.forEach(function (x) { var o = byId[x.id]; o.s = x.s; o.e = x.e; });
          byId[r.tid].delay = { id: r.tid, days: r.k, cause: cause.options[cause.selectedIndex].text.replace(/^[^:]+: /, ''), side: /^klient/.test(cause.value) ? 'klient' : cause.value === 'my' ? 'dostawca' : 'zewnętrzna', note: bd.querySelector('[name="note"]').value };
          applied = true; w.close(); render();
          PJ.toast('Harmonogram przeplanowany: ' + byId[r.tid].title + ' +' + dni(r.k) + (mail ? '; e-mail do klienta wysłany' : ''), { undo: function () { before.forEach(function (x) { var o = byId[x.id]; o.s = x.s; o.e = x.e; o.delay = x.delay; }); applied = wasApplied; render(); } });
        });
      } });
  }

  // =============================================================================
  // Render and start
  // =============================================================================
  function render() {
    if (mode === 'gantt') renderGantt();
    else if (view === 'horyzonty') renderHorizons();
    else renderTimeline();
  }
  var rq = 0, lastW = 0;
  if (window.ResizeObserver) new ResizeObserver(function () { var w2 = body.clientWidth; if (Math.abs(w2 - lastW) < 2) return; lastW = w2; cancelAnimationFrame(rq); rq = requestAnimationFrame(function () { if (view === 'os' || mode === 'gantt') render(); }); }).observe(body);
  toolbar();
  lastW = body.clientWidth;
  render();
  if (sc.scene === 'przesuniecie') setTimeout(function () { shiftWindow(null); }, reduce ? 0 : 60);
})();
