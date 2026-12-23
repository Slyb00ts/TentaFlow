// ===== File: p40.js - P40 Zasoby: who works on what, week by week, in a project (Obsada) and across the organisation =====
// One grid, two scopes. "Obsada" of a project (?projekt=) shows its members, their share in this project against all
// their other work, and the demand for functions nobody is assigned to (it comes from the approved plan of P39).
// "Zasoby" of the organisation shows every person the signed-in one may see: a head of a unit sees the people of that
// unit and below (the same rule of the structure as Sprzedaż), a PM sees the members of the projects they lead, anybody
// else sees their own row. Shares are % of a person's time per week; the PM of a project changes shares in that project.
// Overloads, absences that collide with a share and unfilled demand are listed beside the grid with one-click fixes.
// Scenes: projekt | firma | kierownik | osoba.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene(), A = D.pm.alloc;
  // functions a plan approved in Wymagania needs and nobody has yet; weeks as far as this view reaches
  D.projects.forEach(function (p) {
    var pl = p.id !== 'wd' && D.plan(p.id), last = A.weeks.length - 1; if (!pl || !pl.req) return;
    pl.req.demand.forEach(function (d) {
      var from = pl.tasks.filter(function (t) { return t[1] === d[0]; }).reduce(function (m, t) { return t[3] < m ? t[3] : m; }, '9999'), i = 0;
      while (i < last && A.weeks[i + 1] <= from) i++;
      if (d[1] !== 'PM' && from < '2027-02-28') A.open.push([p.id, d[1], from > '2027-01-24' ? last : i, last, Math.round(d[2] * 100), d[0]]);
    });
  });
  var pid = sc.param('projekt') || (sc.scene === 'projekt' ? 'wd' : null);
  var root = doc.querySelector('.pj-shell');
  if (pid) { PJ.setProject(pid); PJ.setNav('mod:roadmapa'); }
  PJ.setMe(sc.param('jako') || { firma: 'mk', kierownik: 'kd', osoba: 'mn' }[sc.scene] || 'ak');

  var bar = doc.querySelector('[data-p40="toolbar"]'), body = doc.querySelector('[data-p40="body"]');
  var P = pid ? D.project(pid) : null, open = {}, fnFilter = '', FULL = 100, COLORS = ['var(--accent-1)', 'var(--agent)', 'var(--s-commit)', 'var(--s-oferta)', 'var(--info)', 'var(--s-kwal)', 'var(--success)'];
  var projIds = [], color = {};
  Object.keys(A.people).forEach(function (w) { Object.keys(A.people[w]).forEach(function (p) { if (projIds.indexOf(p) < 0) projIds.push(p); }); });
  projIds.forEach(function (p, i) { color[p] = COLORS[i % COLORS.length]; });

  // ----- who the signed-in person sees: the structure first, then the projects they lead -----
  function unit(id) { return D.orgUnits.filter(function (u) { return u.id === id; })[0]; }
  function peopleOf(id) { var u = unit(id); return D.orgUnits.filter(function (c) { return c.parent === id; }).reduce(function (a, c) { return a.concat(peopleOf(c.id)); }, (u.head ? [u.head] : []).concat(u.members)); }
  function visible() {
    var me = D.me, out = [me];
    D.orgUnits.filter(function (u) { return u.head === me; }).forEach(function (u) { out = out.concat(peopleOf(u.id)); });
    D.projects.filter(function (p) { return p.pm === me; }).forEach(function (p) { out = out.concat((D.members[p.id] || []).map(function (m) { return m[0]; })); });
    return out.filter(function (x, i, a) { return a.indexOf(x) === i && A.people[x]; });
  }
  function canEdit(proj) { var p = D.project(proj); return !!p && (p.pm === D.me || D.orgUnits.some(function (u) { return u.head === D.me && u.id === p.unit; })); }
  function rows() {
    var list = P ? (D.members[P.id] || []).map(function (m) { return m[0]; }).filter(function (w) { return A.people[w] && visible().indexOf(w) >= 0; }) : visible();
    return list.filter(function (w) { return !fnFilter || D.person(w).functions.indexOf(fnFilter) >= 0; });
  }
  function share(w, p, i) { return (A.people[w][p] || [])[i] || 0; }
  function total(w, i) { return Object.keys(A.people[w]).reduce(function (s, p) { return s + share(w, p, i); }, 0); }
  function absence(w, i) { return (A.absences[w] || {})[i] || A.absences.all[i] || null; }
  // a week with days off holds less than a full week
  function capacity(w, i) { var a = absence(w, i); return a ? Math.round(FULL * (5 - a[0]) / 5) : FULL; }
  function weekLabel(iso) { var d = new Date(iso + 'T12:00'), e = new Date(d); e.setDate(e.getDate() + 4); return ('0' + d.getDate()).slice(-2) + '.' + ('0' + (d.getMonth() + 1)).slice(-2) + ' - ' + ('0' + e.getDate()).slice(-2) + '.' + ('0' + (e.getMonth() + 1)).slice(-2); }
  function pname(id) { var p = D.project(id); return p ? (p.parent ? p.fullName || p.name : p.name) : id; }
  function conflicts() {
    var out = [];
    rows().forEach(function (w) {
      A.weeks.forEach(function (wk, i) {
        var t = total(w, i), cap = capacity(w, i), a = absence(w, i);
        if (cap === 0) return;
        if (P && !share(w, P.id, i)) return;
        if (t > cap) out.push({ who: w, i: i, over: t - cap, total: t, cap: cap, abs: a && a[1] });
      });
    });
    return out.sort(function (a, b) { return b.over - a.over; });
  }
  function openDemand() { return A.open.filter(function (o) { return !o.filled && (!P || o[0] === P.id) && (P || visible().length > 1); }); }

  // =============================================================================
  // Toolbar
  // =============================================================================
  function toolbar() {
    var fns = []; (P ? (D.members[P.id] || []).map(function (m) { return m[0]; }) : visible()).forEach(function (w) { (D.person(w) ? D.person(w).functions : []).forEach(function (f) { if (fns.indexOf(f) < 0) fns.push(f); }); });
    bar.innerHTML = (P ? '<a class="btn btn-ghost btn-sm" data-same-tab href="p07-roadmapa.html?' + (P.id === 'wd' ? 'scene=wdrozenie' : 'projekt=' + P.id) + '">' + icon('chevron-l') + '<span class="pj-btn-text">Wróć do harmonogramu</span></a>' : '') +
      '<span class="pj-toolbar-title">' + (P ? 'Harmonogram · Obsada' : 'Zasoby') + '</span>' +
      '<button class="btn btn-sm" type="button" data-menu="p40-fn" aria-haspopup="menu">' + icon('filter') + (fnFilter ? esc(fnFilter) : 'Wszystkie funkcje') + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-meta">' + rows().length + ' ' + PJ.plural(rows().length, 'osoba', 'osoby', 'osób') + ' · 8 tygodni od ' + F.date(A.weeks[0]) + '</span><span class="pj-toolbar-spacer"></span>' +
      (P ? '<a class="btn btn-sm" data-same-tab href="p40-zasoby.html">' + icon('users') + 'Zasoby firmy</a>' : '') +
      '<span class="p40-legend"><i class="is-ok"></i>wolne<i class="is-full"></i>pełne<i class="is-over"></i>ponad pojemność</span>';
    PJ.registerMenu('p40-fn', function () { return [{ label: 'Wszystkie funkcje', checked: !fnFilter, run: function () { fnFilter = ''; render(); } }].concat(fns.map(function (f) { return { label: f, checked: f === fnFilter, run: function () { fnFilter = f; render(); } }; })); });
  }

  // =============================================================================
  // Grid
  // =============================================================================
  function cellHtml(w, i) {
    var t = total(w, i), cap = capacity(w, i), a = absence(w, i), here = P ? share(w, P.id, i) : 0;
    if (cap === 0) return '<td class="p40-cell is-off" data-tip="' + esc(a[1]) + '">' + icon('sun') + '</td>';
    var cls = t > cap ? 'is-over' : t >= cap * .9 ? 'is-full' : t === 0 ? 'is-empty' : 'is-ok';
    var parts = Object.keys(A.people[w]).filter(function (p) { return share(w, p, i); }).map(function (p) { return '<i style="--w:' + Math.min(100, share(w, p, i)) + ';--c:' + (P && p !== P.id ? 'var(--border-hover)' : color[p]) + '"></i>'; }).join('');
    var tip = Object.keys(A.people[w]).filter(function (p) { return share(w, p, i); }).map(function (p) { return pname(p) + ' ' + share(w, p, i) + '%'; }).join(', ') + (a ? ' · ' + a[1] + ' (pojemność ' + cap + '%)' : '');
    return '<td class="p40-cell ' + cls + '" data-tip="' + esc(tip || 'bez przydziału') + '"><span class="p40-pct">' + (P ? '<b>' + here + '</b><small>/' + t + '%</small>' : '<b>' + t + '%</b>') + (a ? '<em>' + icon('sun') + '</em>' : '') + '</span><span class="p40-split">' + parts + '</span></td>';
  }
  function personRows(w) {
    var x = D.person(w), isOpen = !!open[w], projs = Object.keys(A.people[w]);
    var out = '<tr class="p40-person' + (isOpen ? ' is-open' : '') + '"><th><button class="p40-who" type="button" data-p40-open="' + w + '" aria-expanded="' + isOpen + '">' + icon(isOpen ? 'chevron-d' : 'chevron-r') + PJ.avatar(w, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(x.name) + '</span><span class="cell-sub">' + esc(x.fn) + ' · ' + projs.length + ' ' + PJ.plural(projs.length, 'projekt', 'projekty', 'projektów') + '</span></span></button></th>' +
      A.weeks.map(function (wk, i) { return cellHtml(w, i); }).join('') + '</tr>';
    if (isOpen) out += projs.map(function (p) {
      var ed = canEdit(p);
      return '<tr class="p40-sub"><th><span class="p40-proj"><i style="--c:' + color[p] + '"></i>' + esc(pname(p)) + (ed ? '' : '<span class="pj-muted" data-tip="Udział zmienia PM tego projektu albo kierownik jego jednostki">' + icon('lock') + '</span>') + '</span></th>' + A.weeks.map(function (wk, i) {
        var v = share(w, p, i);
        return '<td>' + (ed ? '<button class="p40-edit" type="button" data-menu="p40-share" data-ref="' + w + '|' + p + '|' + i + '" aria-haspopup="menu">' + (v ? v + '%' : '-') + '</button>' : '<span class="p40-ro">' + (v ? v + '%' : '-') + '</span>') + '</td>';
      }).join('') + '</tr>';
    }).join('');
    return out;
  }
  function demandRows() {
    return openDemand().map(function (o) {
      var idx = A.open.indexOf(o);
      return '<tr class="p40-demand"><th><span class="p40-who is-demand"><span class="pj-av is-none is-sm">' + icon('user-plus') + '</span><span class="cell-2"><span class="cell-title">' + esc(o[1]) + ' · nieobsadzone</span><span class="cell-sub">' + esc(o[5]) + (P ? '' : ' · ' + esc(pname(o[0]))) + '</span></span></span></th>' +
        A.weeks.map(function (wk, i) { return i >= o[2] && i <= o[3] ? '<td class="p40-cell is-need"><span class="p40-pct"><b>' + o[4] + '%</b></span></td>' : '<td></td>'; }).join('') +
        '</tr><tr class="p40-demand-act"><th></th><td colspan="' + A.weeks.length + '">' + (canEdit(o[0]) ? '<button class="btn btn-sm" type="button" data-menu="p40-fill" data-ref="' + idx + '" aria-haspopup="menu">' + icon('user-plus') + 'Obsadź</button>' : '') + '<span class="pj-muted">potrzeba z planu projektu; osobę wskazuje PM</span></td></tr>';
    }).join('');
  }
  function gridHtml() {
    var list = rows(), groups = [];
    if (P) groups = [[null, list]];
    else D.orgUnits.filter(function (u) { return u.parent; }).forEach(function (u) {
      var ppl = (u.head ? [u.head] : []).concat(u.members).filter(function (w, i, a) { return a.indexOf(w) === i && list.indexOf(w) >= 0; });
      if (ppl.length) groups.push([u, ppl]);
    });
    var seen = {};
    return '<table class="p40-grid"><thead><tr><th>' + (P ? 'Osoba · udział w projekcie / razem' : 'Osoba · razem we wszystkich projektach') + '</th>' + A.weeks.map(function (wk, i) { return '<th' + (i === 0 ? ' class="is-now"' : '') + '><b>' + weekLabel(wk) + '</b>' + (A.absences.all[i] ? '<span>' + esc(A.absences.all[i][1].split(' ')[0] + ' ' + A.absences.all[i][1].split(' ')[1]) + '</span>' : i === 0 ? '<span>ten tydzień</span>' : '') + '</th>'; }).join('') + '</tr></thead><tbody>' +
      groups.map(function (g) {
        var ppl = g[1].filter(function (w) { if (seen[w]) return false; seen[w] = true; return true; });
        return (g[0] && ppl.length ? '<tr class="p40-unit"><th colspan="' + (A.weeks.length + 1) + '">' + icon('sitemap') + esc(g[0].name) + '<span class="pj-muted">' + (g[0].head ? 'kieruje: ' + esc(D.person(g[0].head).name) : 'brak kierownika') + '</span></th></tr>' : '') + ppl.map(personRows).join('');
      }).join('') + demandRows() + '</tbody></table>';
  }

  // =============================================================================
  // Side: what needs a decision
  // =============================================================================
  function sideHtml() {
    var c = conflicts(), d = openDemand(), list = rows();
    // free capacity per function in the next 4 weeks, in full-time equivalents
    var free = {};
    list.forEach(function (w) { var f = D.person(w).functions[0], s = 0; for (var i = 0; i < 4; i++) s += Math.max(0, capacity(w, i) - total(w, i)); free[f] = (free[f] || 0) + s / 400; });
    return '<section>' + PJ_sec('Ponad pojemność', 'alert', c.length) + (c.slice(0, 6).map(function (x) {
      var cands = canEdit(P ? P.id : Object.keys(A.people[x.who])[0]);
      return '<div class="p40-issue is-bad">' + PJ.avatar(x.who, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.person(x.who).name) + ' · ' + x.total + '% przy pojemności ' + x.cap + '%</span><span class="cell-sub">' + weekLabel(A.weeks[x.i]) + (x.abs ? ' · ' + esc(x.abs) : '') + '</span></span>' +
        (cands ? '<button class="btn btn-sm" type="button" data-menu="p40-move" data-ref="' + x.who + '|' + x.i + '" aria-haspopup="menu">Przesuń</button>' : '') + '</div>';
    }).join('') || '<div class="pj-muted p40-none">Nikt nie jest przydzielony ponad swoją pojemność.</div>') + (c.length > 6 ? '<div class="pj-muted p40-none">i ' + (c.length - 6) + ' kolejnych w siatce</div>' : '') + '</section>' +
      '<section>' + PJ_sec('Nieobsadzone funkcje', 'user-plus', d.length) + (d.map(function (o) {
        return '<div class="p40-issue is-warn"><span class="pj-av is-none is-sm">' + icon('user-plus') + '</span><span class="cell-2"><span class="cell-title">' + esc(o[1]) + ' ' + o[4] + '% · ' + esc(o[5]) + '</span><span class="cell-sub">' + esc(pname(o[0])) + ' · ' + weekLabel(A.weeks[o[2]]).split(' - ')[0] + ' - ' + weekLabel(A.weeks[o[3]]).split(' - ')[1] + '</span></span>' +
          (canEdit(o[0]) ? '<button class="btn btn-sm" type="button" data-menu="p40-fill" data-ref="' + A.open.indexOf(o) + '" aria-haspopup="menu">Obsadź</button>' : '') + '</div>';
      }).join('') || '<div class="pj-muted p40-none">Każda potrzeba z planu ma osobę.</div>') + '</section>' +
      '<section>' + PJ_sec('Wolne moce · 4 tygodnie', 'gauge', null) + '<div class="p40-free">' + Object.keys(free).sort(function (a, b) { return free[b] - free[a]; }).map(function (f) {
        return '<div><span>' + esc(f) + '</span><b class="' + (free[f] < .15 ? 'is-low' : '') + '">' + free[f].toFixed(1).replace('.', ',') + ' etatu</b></div>'; }).join('') + '</div><div class="pj-muted p40-none">Suma wolnego czasu osób danej funkcji, które widzisz. Liczymy funkcje, nie rankingujemy osób.</div></section>' +
      '<section>' + PJ_sec('Kto co widzi', 'sitemap', null) + '<div class="pj-muted p40-none">Kierownik jednostki widzi osoby swojej jednostki i jednostek pod nią, PM widzi członków projektów, które prowadzi, pozostali widzą własny wiersz. Udział w projekcie zmienia jego PM.</div></section>';
  }
  function PJ_sec(label, ic, n) { return '<div class="pj-sec-title">' + icon(ic) + esc(label) + (n != null ? '<span class="n">' + n + '</span>' : '') + '</div>'; }

  // =============================================================================
  // Actions
  // =============================================================================
  function setShare(w, p, i, v, text) {
    var arr = A.people[w][p] = A.people[w][p] || A.weeks.map(function () { return 0; }), was = arr[i];
    arr[i] = v; render();
    PJ.toast(text || D.person(w).name + ' · ' + pname(p) + ' · ' + weekLabel(A.weeks[i]) + ': ' + was + '% → ' + v + '%', { undo: function () { arr[i] = was; render(); } });
  }
  PJ.registerMenu('p40-share', function (anchor, ref) {
    var a = ref.split('|'), cur = share(a[0], a[1], +a[2]);
    return [{ header: weekLabel(A.weeks[+a[2]]) + ' · ' + pname(a[1]) }].concat([0, 10, 20, 30, 40, 50, 60, 80, 100].map(function (v) { return { label: v ? v + '%' : 'bez przydziału', checked: v === cur, run: function () { setShare(a[0], a[1], +a[2], v); } }; }))
      .concat([{ sep: true }, { label: 'Ta wartość do końca okresu', icon: 'chevron-r', run: function () { var arr = A.people[a[0]][a[1]], was = arr.slice(); for (var i = +a[2]; i < arr.length; i++) if (capacity(a[0], i)) arr[i] = cur; render(); PJ.toast(D.person(a[0]).name + ': ' + cur + '% w ' + pname(a[1]) + ' do końca okresu', { undo: function () { A.people[a[0]][a[1]] = was; render(); } }); } }]);
  });
  // people of the wanted function, with the room they have in those weeks
  function candidates(fn, from, to, skip) {
    return Object.keys(A.people).filter(function (w) { return w !== skip && D.person(w) && (!fn || D.person(w).functions.indexOf(fn) >= 0); }).map(function (w) {
      var room = 100; for (var i = from; i <= to; i++) if (capacity(w, i)) room = Math.min(room, capacity(w, i) - total(w, i));
      return { who: w, room: room };
    }).sort(function (a, b) { return b.room - a.room; });
  }
  PJ.registerMenu('p40-fill', function (anchor, ref) {
    var o = A.open[+ref], list = candidates(o[1], o[2], o[3]);
    return [{ header: o[1] + ' ' + o[4] + '% · wolne w tych tygodniach' }].concat(list.length ? list.map(function (c) {
      return { label: D.person(c.who).name, icon: 'user', end: c.room >= o[4] ? 'wolne ' + c.room + '%' : c.room > 0 ? 'tylko ' + c.room + '%' : 'brak miejsca', run: function () {
        var arr = A.people[c.who][o[0]] = A.people[c.who][o[0]] || A.weeks.map(function () { return 0; }), was = arr.slice();
        for (var i = o[2]; i <= o[3]; i++) arr[i] += o[4];
        o.filled = true; open[c.who] = true; render();
        PJ.toast(D.person(c.who).name + ' obsadza: ' + o[5] + ' (' + o[4] + '%)' + (c.room < o[4] ? ' · ponad pojemność, sprawdź konflikty' : ''), { tone: c.room < o[4] ? 'warn' : undefined, undo: function () { A.people[c.who][o[0]] = was; o.filled = false; render(); } });
      } };
    }) : [{ note: 'Nikt z funkcją ' + o[1] + ' nie jest w zasięgu Twojej widoczności.' }]).concat([{ sep: true }, { label: 'Zgłoś potrzebę do kierownika jednostki', icon: 'send', run: function () { PJ.toast('Potrzeba ' + o[1] + ' ' + o[4] + '% trafiła do Skrzynki kierownika jednostki', { icon: 'send' }); } }]);
  });
  PJ.registerMenu('p40-move', function (anchor, ref) {
    var a = ref.split('|'), w = a[0], i = +a[1], proj = P ? P.id : Object.keys(A.people[w]).filter(function (p) { return canEdit(p) && share(w, p, i); })[0], over = total(w, i) - capacity(w, i);
    if (!proj) return [{ note: 'Udziały tej osoby zmieniają PM-owie jej projektów.' }];
    var fn = D.person(w).functions[0], list = candidates(fn, i, i, w).filter(function (c) { return c.room > 0; }), cut = Math.min(share(w, proj, i), Math.ceil(over / 10) * 10);
    return [{ header: 'Zdejmij ' + cut + '% z ' + pname(proj) + ' · ' + weekLabel(A.weeks[i]) }].concat(list.map(function (c) {
      return { label: 'Przekaż: ' + D.person(c.who).name, icon: 'user', end: 'wolne ' + c.room + '%', run: function () {
        var arr = A.people[c.who][proj] = A.people[c.who][proj] || A.weeks.map(function () { return 0; }), w1 = A.people[w][proj][i], w2 = arr[i];
        A.people[w][proj][i] -= cut; arr[i] += cut; open[w] = open[c.who] = true; render();
        PJ.toast(cut + '% pracy w ' + pname(proj) + ' przechodzi z ' + D.person(w).name + ' na ' + D.person(c.who).name, { undo: function () { A.people[w][proj][i] = w1; arr[i] = w2; render(); } });
      } };
    })).concat([{ label: 'Przesuń na następny tydzień', icon: 'chevron-r', disabled: i >= A.weeks.length - 1 ? 'To ostatni tydzień okresu' : undefined, run: function () {
      var arr = A.people[w][proj], was = arr.slice(); arr[i] -= cut; arr[i + 1] += cut; open[w] = true; render();
      PJ.toast(cut + '% pracy ' + D.person(w).name + ' przesunięte o tydzień · sprawdź terminy w Harmonogramie', { tone: 'warn', undo: function () { A.people[w][proj] = was; render(); } });
    } }, { label: 'Zmniejsz udział', icon: 'edit', run: function () { setShare(w, proj, i, share(w, proj, i) - cut); } }]);
  });

  function render() {
    toolbar();
    var list = rows(), c = conflicts().length;
    body.innerHTML = '<div class="pj-body-scroll"><div class="p40-page"><header class="p40-head"><div><h1>' + (P ? 'Harmonogram · Obsada · ' + esc(P.fullName || P.name) : visible().length > 1 ? 'Zasoby · ' + esc(D.person(D.me).name) : 'Moje obciążenie') + '</h1>' +
      '<span class="pj-muted">' + (P ? 'Udział osób w tym projekcie na tle całej ich pracy. Szary fragment paska to inne projekty.' : visible().length > 1 ? 'Udział osób we wszystkich projektach, tydzień po tygodniu. Rozwiń osobę, żeby zobaczyć projekty.' : 'Twój przydział do projektów. Zmienia go PM projektu.') + '</span></div>' +
      '<div class="p40-head-st">' + PJ.st(c ? 'bad' : 'ok', c ? c + ' ' + PJ.plural(c, 'przeciążenie', 'przeciążenia', 'przeciążeń') : 'bez przeciążeń') + (openDemand().length ? PJ.st('warn', openDemand().length + ' nieobsadzone') : '') + '</div></header>' +
      (list.length ? '<div class="p40-layout"><div class="p40-gridwrap">' + gridHtml() + '</div><aside class="p40-side">' + sideHtml() + '</aside></div>' : '<div class="pj-empty">' + icon('users') + '<b>Brak osób w tym widoku</b><span>Zmień filtr funkcji albo dodaj członków projektu w Ustawieniach.</span></div>') + '</div></div>';
    PJ.setHomeTab({ title: P ? 'Harmonogram · Obsada' : 'Zasoby' });
    PJ.hydrate(body);
  }
  PJ.app.addEventListener('click', function (e) {
    var n = e.target.closest && e.target.closest('[data-p40-open]');
    if (n) { var w = n.getAttribute('data-p40-open'); open[w] = !open[w]; render(); }
  });
  if (!P && root) PJ.setNav('org:zasoby');
  if (sc.scene === 'projekt') open.pz = true;
  if (sc.scene === 'osoba') open.mn = true;
  render();
  doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === sc.scene); });
})();
