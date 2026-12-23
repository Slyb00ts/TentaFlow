// ===== File: p36.js - P36 Sprzedaż: Na dziś, Lejek, Zgody, Prognoza =====
// Views of the Sprzedaż application over the same records as Szanse (P30) and Oferty (P31). Every number is counted over
// the deals the signed-in person may see by the organisation structure (sales.js) - their own and everything below.
// Lejek: the funnel is the cohort (how many deals got to a stage), its figures are the pipeline now; every figure
// drills down - a stage, a unit of the structure, a person, a company, a source, the age in a stage - to the deals.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document, SL = PJ.sales, CS = window.CASE, O = window.ORG;
  var sc = PJ.scene(), view = sc.scene.indexOf('lejek') === 0 ? 'lejek' : ['akceptacje', 'prognoza'].indexOf(sc.scene) >= 0 ? sc.scene : 'dzis';
  var bar = doc.querySelector('[data-p36="toolbar"]'), body = doc.querySelector('[data-p36="body"]');
  var STAGES = SL.STAGES, FUNNEL = STAGES.slice(0, 5), TODAY = SL.TODAY, STUCK = 30;
  var TITLES = { dzis: ['Na dziś', 'check-square'], lejek: ['Lejek', 'gauge'], akceptacje: ['Zgody', 'check'], prognoza: ['Prognoza', 'activity'] };
  var MONTHS = ['styczeń', 'luty', 'marzec', 'kwiecień', 'maj', 'czerwiec', 'lipiec', 'sierpień', 'wrzesień', 'październik', 'listopad', 'grudzień'];
  var DIMS = [['struktura', 'Struktura', 'sitemap'], ['firma', 'Firma', 'building'], ['zrodlo', 'Źródło', 'route'], ['wiek', 'Czas w etapie', 'hourglass'], ['powod', 'Powód przegranej', 'x-circle']];
  var AGES = [['0-14 dni', 0, 14], ['15-30 dni', 15, 30], ['31-60 dni', 31, 60], ['ponad 60 dni', 61, 1e9]];
  var calm = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  // drill-down of the funnel: every key narrows the deals below; the funnel itself ignores only the stage
  var f = { stage: null, node: null, person: null, firma: null, zrodlo: null, wiek: null, powod: null };
  var metric = 'count', dim = 'struktura', sort = 'value';

  function money(n) { return F.int(n) + ' zł'; }
  function sum(list, fn) { return list.reduce(function (a, d) { return a + fn(d); }, 0); }
  function val(d) { return d.value; }
  function company(d) { var c = D.company(d.company); return c ? c.short : ''; }
  function days(iso) { return Math.round((new Date(iso) - new Date(TODAY)) / 864e5); }
  function dot(id) { return '<i class="p36-dot" style="--c:' + SL.stage(id).color + '"></i>'; }
  function dealRow(d, meta) {
    return '<button class="pj-row" type="button" data-entity="deal:' + d.id + '"><span class="cell-ico">' + PJ.avatar(d.owner, { size: 'sm' }) + '</span><span class="cell-2"><span class="cell-title">' + esc(d.title) + '</span>' +
      '<span class="cell-sub">' + dot(d.stage) + esc(SL.stage(d.stage).label) + ' · ' + esc(company(d)) + ' · ' + money(d.value) + '</span></span><span class="pj-row-meta">' + meta + '</span></button>';
  }
  function panel(title, ic, n, rows, note) {
    return '<section class="pj-panel"><header class="pj-panel-head">' + icon(ic) + '<span class="pj-panel-title">' + title + '</span><span class="pj-panel-count">' + n + '</span></header>' +
      '<div class="pj-panel-body">' + (rows || '<div class="pj-panel-note">' + note + '</div>') + '</div></section>';
  }
  function kpi(key, label, ic, sub) {
    return '<div class="pj-kpi p36-kpi" data-kpi="' + key + '"><span class="pj-kpi-label">' + icon(ic) + label + '</span><span class="pj-kpi-value"><span data-num>0</span><small data-unit></small></span><span class="pj-kpi-sub">' + sub + '</span></div>';
  }
  // numbers count up to the new value, so a change of the filter is seen where it lands
  function setNum(key, value, unit, sub, tone) {
    var box = body.querySelector('[data-kpi="' + key + '"]'), el = box.querySelector('[data-num]'), from = +el.getAttribute('data-v') || 0, t0 = null;
    box.querySelector('[data-unit]').textContent = unit ? ' ' + unit : '';
    if (sub != null) box.querySelector('.pj-kpi-sub').textContent = sub;
    box.classList.toggle('is-warn', tone === 'warn'); box.classList.toggle('is-ok', tone === 'ok');
    el.setAttribute('data-v', value);
    if (calm || from === value) { el.textContent = F.int(value); return; }
    requestAnimationFrame(function tick(t) {
      if (+el.getAttribute('data-v') !== value) return;
      t0 = t0 || t;
      var k = Math.min(1, (t - t0) / 520), e = 1 - Math.pow(1 - k, 3);
      el.textContent = F.int(Math.round(from + (value - from) * e));
      if (k < 1) requestAnimationFrame(tick);
    });
  }

  // ----- Na dziś: what the person and the people below them have to move today -----
  function today() {
    var all = SL.deals(), open = all.filter(SL.isOpen);
    var steps = open.filter(function (d) { return d.next; }).sort(function (a, b) { return a.next.due < b.next.due ? -1 : 1; });
    var ids = all.map(function (d) { return d.id; });
    var pending = waiting(ids), mine = CS.tasksOf(D.me).filter(function (t) { return !t.c.invoice; });
    var closing = open.filter(function (d) { return days(d.close) <= 30; }).sort(function (a, b) { return a.close < b.close ? -1 : 1; });
    var idle = open.filter(function (d) { return !d.next; });
    // the first hint of a deal that the other panels do not already show
    var nudges = open.map(function (d) { return [d, SL.hints(d).filter(function (h) { return h.id !== 'no-step' && h.id !== 'step-late'; })[0]]; }).filter(function (x) { return x[1]; })
      .sort(function (a, b) { return a[1].tone === b[1].tone ? 0 : a[1].tone === 'bad' ? -1 : b[1].tone === 'bad' ? 1 : a[1].tone === 'warn' ? -1 : 1; });
    return '<div class="p36-cols"><div class="p36-stack' + (mine.length ? ' has-tasks' : '') + '">' +
      (mine.length ? panel('Twoje zadania', 'check-square', mine.length, mine.map(function (x) { var due = CS.due(x.c, x.t); return '<a class="pj-row" href="' + caseUrl(x.c) + '" data-same-tab><span class="cell-ico">' + icon('workflow') + '</span><span class="cell-2"><span class="cell-title">' + esc(x.n.name) + '</span><span class="cell-sub">' + esc(x.c.title) + '</span></span><span class="pj-row-meta">' + (due ? PJ.st(due < D.NOW ? 'bad' : due.slice(0, 10) === TODAY ? 'warn' : 'muted', (due < D.NOW ? 'po terminie ' : 'do ') + F.dt(due)) : '') + '</span></a>'; }).join(''), '') : '') +
      panel('Następne kroki', 'calendar', steps.length, steps.map(function (d) {
        var n = days(d.next.due);
        return dealRow(d, '<span>' + esc(d.next.what) + '</span>' + PJ.st(n < 0 ? 'bad' : n === 0 ? 'warn' : 'muted', n < 0 ? 'po terminie ' + F.date(d.next.due) : n === 0 ? 'dziś' : F.date(d.next.due)));
      }).join(''), 'Żadna szansa w tym zakresie nie ma zaplanowanego kroku.') +
      '</div><div class="p36-stack">' +
      panel('Podpowiedzi: warto się odezwać', 'sparkles', nudges.length, nudges.map(function (x) {
        return '<a class="pj-row p36-nudge is-' + x[1].tone + '" href="p37-szansa.html?szansa=' + x[0].id + '" data-same-tab><span class="cell-ico">' + icon(x[1].icon) + '</span><span class="cell-2"><span class="cell-title">' + esc(x[1].title) + '</span>' +
          '<span class="cell-sub">' + esc(x[0].title) + ' · ' + esc(D.person(x[0].owner).name) + '</span></span><span class="pj-row-meta"><span class="p36-nudge-go" data-tip="Otwórz szansę i podyktuj, co się działo">' + icon('mic') + '</span></span></a>';
      }).join(''), 'Na każdej szansie coś się ostatnio działo.') +
      panel('Czeka na zgodę na wysłanie', 'check', pending.length, pending.map(waitRow).join(''), 'Żadna oferta nie czeka na zgodę.') +
      panel('Zamknięcie w 30 dni', 'flag', closing.length, closing.map(function (d) { return dealRow(d, '<span>' + F.date(d.close) + '</span><span>' + d.probability + '%</span>'); }).join(''), 'Nic nie zamyka się w najbliższych 30 dniach.') +
      panel('Bez następnego kroku', 'alert', idle.length, idle.map(function (d) { return dealRow(d, PJ.st('warn', SL.age(d) + ' dni w etapie')); }).join(''), 'Każda otwarta szansa ma zaplanowany krok.') +
      '</div></div>';
  }

  // ----- Lejek -----
  function ageBucket(d) { var a = SL.age(d); return AGES.filter(function (b) { return a >= b[1] && a <= b[2]; })[0][0]; }
  function keep(d, skip) {
    return (skip === 'stage' || !f.stage || d.stage === f.stage) && (!f.node || SL.peopleOf(f.node).indexOf(d.owner) >= 0) && (!f.person || d.owner === f.person) && (!f.firma || d.company === f.firma) &&
      (!f.zrodlo || d.source === f.zrodlo) && (!f.wiek || (SL.isOpen(d) && ageBucket(d) === f.wiek)) && (!f.powod || d.lostWhy === f.powod);
  }
  function funnelHtml() {
    return '<div class="p36-page" data-p36="lejek"><div class="pj-kpis">' +
      kpi('open', 'Otwarte szanse', 'trending-up', '') + kpi('value', 'Wartość', 'wallet', 'suma otwartych szans') + kpi('weighted', 'Wartość ważona', 'gauge', 'wartość × prawdopodobieństwo') +
      kpi('rate', 'Skuteczność', 'target', '') + kpi('age', 'Śr. czas w etapie', 'hourglass', 'otwarte szanse') + kpi('stuck', 'Stoją w miejscu', 'alert', 'ponad ' + STUCK + ' dni w jednym etapie') +
      '</div><section class="p36-fun"><header class="p36-fun-head"><h3>' + icon('gauge') + 'Lejek sprzedaży</h3><span class="p36-fun-note">Kształt: ile szans dotarło do etapu. Liczby: ile jest w nim teraz. Klik w etap zawęża szczegóły poniżej.</span>' +
      '<span class="pj-toolbar-spacer"></span><div class="segmented" role="group" aria-label="Miara lejka">' + [['count', 'Liczba szans'], ['value', 'Wartość']].map(function (m) { return '<button type="button" data-p36-metric="' + m[0] + '"' + (metric === m[0] ? ' class="active"' : '') + '>' + m[1] + '</button>'; }).join('') + '</div></header>' +
      '<div class="p36-fun-row">' + FUNNEL.map(function (s, i) {
        var next = FUNNEL[i + 1] || s;
        return '<button class="p36-seg" type="button" data-stage="' + s.id + '" style="--c:' + s.color + ';--c2:' + next.color + ';--i:' + i + '"><span class="p36-seg-top">' + dot(s.id) + '<span>' + s.label + '</span><b data-seg="n"></b></span>' +
          '<span class="p36-seg-shape"><span class="p36-seg-fill"></span><span class="p36-seg-val" data-seg="v"></span></span><span class="p36-seg-sub" data-seg="sub"></span><span class="p36-seg-warn" data-seg="warn"></span></button>' +
          (i < 4 ? '<span class="p36-conv" data-conv="' + i + '" data-tip="Konwersja: ile szans z tego etapu przeszło do następnego"></span>' : '');
      }).join('') +
      '<button class="p36-lost" type="button" data-stage="przegrana" style="--c:var(--s-przegrana)"><span class="p36-seg-top">' + dot('przegrana') + '<span>Przegrane</span><b data-lost="n"></b></span><span class="p36-lost-val" data-lost="v"></span><span class="p36-seg-sub" data-lost="why"></span></button>' +
      '</div></section><section class="p36-drill" data-p36="drill"></section></div>';
  }
  function updateFunnel() {
    var root = body.querySelector('[data-p36="lejek"]');
    var base = SL.deals().filter(function (d) { return keep(d, 'stage'); }), shown = base.filter(function (d) { return keep(d); }), shownOpen = shown.filter(SL.isOpen);
    var won = base.filter(function (d) { return d.stage === 'wygrana'; }), lost = base.filter(function (d) { return d.stage === 'przegrana'; });
    var m = metric === 'value' ? val : function () { return 1; };
    var got = FUNNEL.map(function (s, i) { return sum(base.filter(function (d) { return SL.reached(d) >= i; }), m); }), top = got[0] || 1;
    function shape(v) { return v ? Math.max(.08, v / top) : .03; }
    FUNNEL.forEach(function (s, i) {
      var el = root.querySelector('.p36-seg[data-stage="' + s.id + '"]'), here = base.filter(function (d) { return d.stage === s.id; }), old = here.filter(function (d) { return SL.isOpen(d) && SL.age(d) > STUCK; });
      el.style.setProperty('--l', shape(got[i])); el.style.setProperty('--r', shape(i < 4 ? got[i + 1] : got[i]));
      el.querySelector('[data-seg="n"]').textContent = here.length;
      el.querySelector('[data-seg="v"]').textContent = money(sum(here, val));
      el.querySelector('[data-seg="sub"]').textContent = s.id === 'wygrana' ? 'zamknięte wygraną' : here.length ? 'śr. ' + Math.round(sum(here, SL.age) / here.length) + ' dni w etapie' : 'brak szans';
      el.querySelector('[data-seg="warn"]').innerHTML = old.length ? icon('alert') + old.length + ' ' + PJ.plural(old.length, 'stoi', 'stoją', 'stoi') + ' ponad ' + STUCK + ' dni' : '';
      el.classList.toggle('is-on', f.stage === s.id); el.classList.toggle('is-dim', !!f.stage && f.stage !== s.id);
      if (i < 4) root.querySelector('[data-conv="' + i + '"]').innerHTML = (got[i] ? Math.round(got[i + 1] / got[i] * 100) : 0) + '%' + icon('chevron-r');
    });
    var lostEl = root.querySelector('.p36-lost'), whys = {};
    lost.forEach(function (d) { whys[d.lostWhy] = (whys[d.lostWhy] || 0) + 1; });
    lostEl.querySelector('[data-lost="n"]').textContent = lost.length;
    lostEl.querySelector('[data-lost="v"]').textContent = money(sum(lost, val));
    lostEl.querySelector('[data-lost="why"]').textContent = lost.length ? 'najczęściej: ' + Object.keys(whys).sort(function (a, b) { return whys[b] - whys[a]; })[0].split(':')[0] : 'brak przegranych';
    lostEl.classList.toggle('is-on', f.stage === 'przegrana'); lostEl.classList.toggle('is-dim', !!f.stage && f.stage !== 'przegrana');
    var closed = won.length + lost.length, stuck = shownOpen.filter(function (d) { return SL.age(d) > STUCK; }).length;
    setNum('open', shownOpen.length, '', 'z ' + shown.length + ' ' + PJ.plural(shown.length, 'szansy', 'szans', 'szans') + ' w tym widoku');
    setNum('value', sum(shownOpen, val), 'zł'); setNum('weighted', sum(shownOpen, function (d) { return d.weighted; }), 'zł');
    setNum('rate', closed ? Math.round(won.length / closed * 100) : 0, '%', won.length + ' wygrane z ' + closed + ' zamkniętych', closed && won.length / closed >= .5 ? 'ok' : null);
    setNum('age', shownOpen.length ? Math.round(sum(shownOpen, SL.age) / shownOpen.length) : 0, 'dni'); setNum('stuck', stuck, '', null, stuck ? 'warn' : null);
    drill(shown);
    requestAnimationFrame(function () { root.classList.add('is-in'); });
  }
  // rows of the chosen breakdown: [key to filter by, label, deals, leading html, kind of the key]
  function groups(list) {
    var out = [], by = {};
    function group(fn, kind, name) {
      list.forEach(function (d) { var k = fn(d); if (k != null) (by[k] = by[k] || []).push(d); });
      Object.keys(by).forEach(function (k) { out.push([k, name ? name(k) : k, by[k], '', kind]); });
    }
    if (dim === 'struktura') {
      var s = SL.scope(), node = f.node || (s.k === 'unit' ? s.id : (SL.headed(D.me)[0] || {}).id);
      if (!node || f.person || s.k === 'person') {
        group(function (d) { return d.owner; }, 'person', function (k) { return D.person(k).name; });
        out.forEach(function (r) { r[3] = PJ.avatar(r[0], { size: 'sm' }); });
      } else {
        // a unit whose only content is one sub-unit is passed through, so the first rows already compare something
        for (var only; !f.node && !SL.direct(node).some(function (p) { return list.some(function (d) { return d.owner === p; }); }) &&
          (only = SL.childUnits(node).filter(function (u) { var ppl = SL.peopleOf(u.id); return list.some(function (d) { return ppl.indexOf(d.owner) >= 0; }); })).length === 1;) node = only[0].id;
        SL.childUnits(node).forEach(function (u) { var ppl = SL.peopleOf(u.id), ds = list.filter(function (d) { return ppl.indexOf(d.owner) >= 0; }); if (ds.length) out.push([u.id, u.name, ds, '<span class="p36-unit">' + icon('users') + '</span>', 'node']); });
        SL.direct(node).forEach(function (p) { var ds = list.filter(function (d) { return d.owner === p; }); if (ds.length) out.push([p, D.person(p).name, ds, PJ.avatar(p, { size: 'sm' }), 'person']); });
      }
      return out;
    }
    if (dim === 'wiek') { AGES.forEach(function (b) { var ds = list.filter(function (d) { return SL.isOpen(d) && ageBucket(d) === b[0]; }); if (ds.length) out.push([b[0], b[0], ds, '', 'wiek']); }); return out; }
    if (dim === 'firma') group(function (d) { return d.company; }, 'firma', function (k) { return D.company(k).short; });
    else if (dim === 'zrodlo') group(function (d) { return d.source; }, 'zrodlo');
    else group(function (d) { return d.stage === 'przegrana' ? d.lostWhy : null; }, 'powod');
    return out.sort(function (a, b) { return sum(b[2], val) - sum(a[2], val); });
  }
  function crumbs() {
    var c = [];
    if (f.stage) c.push(['stage', 'Etap', SL.stage(f.stage).label, dot(f.stage)]);
    if (f.node) c.push(['node', 'Jednostka', SL.unit(f.node).name, '']);
    if (f.person) c.push(['person', 'Handlowiec', D.person(f.person).name, '']);
    if (f.firma) c.push(['firma', 'Firma', D.company(f.firma).short, '']);
    if (f.zrodlo) c.push(['zrodlo', 'Źródło', f.zrodlo, '']);
    if (f.wiek) c.push(['wiek', 'Czas w etapie', f.wiek, '']);
    if (f.powod) c.push(['powod', 'Powód', f.powod, '']);
    return c;
  }
  function drill(shown) {
    var box = body.querySelector('[data-p36="drill"]'), rows = groups(shown), max = Math.max.apply(null, rows.map(function (r) { return sum(r[2], val); }).concat([1])), cr = crumbs();
    var list = shown.slice().sort(function (a, b) { return sort === 'close' ? (a.close < b.close ? -1 : 1) : sort === 'age' ? SL.age(b) - SL.age(a) : b.value - a.value; });
    var dims = DIMS.filter(function (x) { return x[0] !== 'powod' || shown.some(function (d) { return d.stage === 'przegrana'; }); });
    box.innerHTML = '<div class="p36-crumbs"><button class="p36-crumb is-root' + (cr.length ? '' : ' is-here') + '" type="button" data-p36-clear>' + icon('layers') + esc(SL.label()) + '</button>' +
      cr.map(function (c) { return icon('chevron-r') + '<span class="p36-crumb">' + c[3] + '<span class="pj-muted">' + c[1] + ':</span> ' + esc(c[2]) + '<button type="button" data-p36-drop="' + c[0] + '" aria-label="Usuń filtr: ' + esc(c[1]) + '">' + icon('x') + '</button></span>'; }).join('') +
      '<span class="pj-toolbar-spacer"></span><span class="p36-crumb-sum"><b>' + shown.length + '</b> ' + PJ.plural(shown.length, 'szansa', 'szanse', 'szans') + ' · <b>' + money(sum(shown, val)) + '</b></span></div>' +
      '<div class="p36-drill-grid"><div class="p36-card"><header class="p36-card-head"><h4>Rozbicie</h4><div class="segmented" role="group" aria-label="Rozbicie według">' + dims.map(function (x) { return '<button type="button" data-p36-dim="' + x[0] + '"' + (dim === x[0] ? ' class="active"' : '') + ' data-tip="' + x[1] + '">' + icon(x[2]) + '<span class="p36-dim-l">' + x[1] + '</span></button>'; }).join('') + '</div></header>' +
      '<div class="p36-bars">' + (rows.map(function (r, i) {
        var total = sum(r[2], val);
        return '<button class="p36-bar" type="button" data-p36-pick="' + r[4] + '" data-key="' + esc(r[0]) + '" style="--i:' + i + '"><span class="p36-bar-name">' + r[3] + '<span>' + esc(r[1]) + '</span>' + (r[4] === 'node' ? icon('chevron-r') : '') + '</span>' +
          '<span class="p36-bar-track" style="--w:' + total / max + '">' + STAGES.map(function (s) { var v = sum(r[2].filter(function (d) { return d.stage === s.id; }), val); return v ? '<i style="--c:' + s.color + ';flex:' + v + '" data-tip="' + s.label + ': ' + money(v) + '"></i>' : ''; }).join('') + '</span>' +
          '<span class="p36-bar-n">' + r[2].length + '</span><span class="p36-bar-v">' + money(total) + '</span></button>';
      }).join('') || '<div class="pj-panel-note">Brak szans w tym rozbiciu.</div>') + '</div>' +
      '<footer class="p36-legend">' + STAGES.map(function (s) { return '<span>' + dot(s.id) + s.label + '</span>'; }).join('') + '</footer></div>' +
      '<div class="p36-card"><header class="p36-card-head"><h4>Szanse <span class="pj-panel-count">' + list.length + '</span></h4><div class="segmented" role="group" aria-label="Sortowanie">' + [['value', 'Wartość'], ['close', 'Zamknięcie'], ['age', 'Czas w etapie']].map(function (x) { return '<button type="button" data-p36-sort="' + x[0] + '"' + (sort === x[0] ? ' class="active"' : '') + '>' + x[1] + '</button>'; }).join('') + '</div></header>' +
      '<div class="p36-deals">' + (list.map(function (d, i) {
        var a = SL.age(d), open = SL.isOpen(d);
        return '<button class="p36-deal" type="button" data-entity="deal:' + d.id + '" style="--c:' + SL.stage(d.stage).color + ';--i:' + Math.min(i, 14) + '"><span class="p36-deal-main"><b>' + esc(d.title) + '</b><span>' + esc(SL.stage(d.stage).label) + ' · ' + esc(company(d)) + (d.source ? ' · ' + esc(d.source) : '') + (d.lostWhy ? ' · ' + esc(d.lostWhy) : '') + '</span></span>' +
          PJ.avatar(d.owner, { size: 'sm' }) + '<span class="p36-deal-age' + (open && a > STUCK ? ' is-warn' : '') + '">' + (open ? a + ' dni' : F.date(d.close)) + '</span>' +
          '<span class="p36-deal-p">' + (open ? d.probability + '%' : '') + '</span><span class="p36-deal-v">' + money(d.value) + '</span></button>';
      }).join('') || '<div class="pj-panel-note">Żadna szansa nie pasuje do filtrów.</div>') + '</div></div></div>';
    PJ.hydrate(box);
  }

  // ----- Zgody: offers in the process connected to the consent; who answers comes from its task -----
  function caseUrl(c) { return CS.url(c); }
  function waiting(ids) { return D.offers.filter(function (o) { return o.state === 'czeka na zgodę' && ids.indexOf(o.deal) >= 0 && D.deal(o.deal).offers.indexOf(o.id) >= 0; }).map(function (o) { return { o: o, x: CS.consent(o.deal) }; }).filter(function (w) { return w.x; }); }
  function waitRow(w) {
    var o = w.o, x = w.x, me = x.who === D.me, late = x.due && x.due < D.NOW;
    return '<a class="pj-row" href="p31-oferty.html?oferta=' + o.id + '&jako=' + D.me + '" data-same-tab><span class="cell-ico">' + icon('file-text') + '</span><span class="cell-2"><span class="cell-title">Oferta ' + esc(o.version) + ' · ' + esc(D.deal(o.deal).title) + '</span>' +
      '<span class="cell-sub">' + money(o.revenue) + ' · ' + (me ? 'Twoja decyzja' : x.who ? 'decyduje ' + esc(O.pname(x.who)) : 'brakuje osoby') + '</span></span><span class="pj-row-meta">' + PJ.st(late ? 'bad' : me ? 'accent' : 'warn', x.due ? (late ? 'po terminie ' : 'do ') + F.dt(x.due) : 'od ' + F.dt(x.t.since)) + '</span></a>';
  }
  function approvals() {
    var ids = SL.deals().map(function (d) { return d.id; }), wait = waiting(ids), done = [];
    CS.closed().forEach(function (c) { if (c.proc !== CS.ref('zgoda') || ids.indexOf(c.deal) < 0 || !c.run) return; var l = c.run.log.filter(function (q) { return q.who && q.node && CS.def(c).nodes[q.node].type === 'task'; }).pop(); if (l) done.push({ c: c, l: l, v: c.vals }); });
    done.sort(function (a, b) { return a.l.at < b.l.at ? 1 : -1; });
    var p = window.BPM.M.defs[CS.ref('zgoda')];
    return '<div class="p36-page">' + panel('Czekają na zgodę', 'hourglass', wait.length, wait.map(waitRow).join(''), 'Żadna oferta w tym zakresie nie czeka na zgodę.') +
      panel('Ostatnie decyzje', 'history', done.length, done.map(function (x) {
        var ok = x.c.end.why === 'Zgoda';
        return '<a class="pj-row" href="' + caseUrl(x.c) + '" data-same-tab>' + PJ.avatar(x.l.who, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.deal(x.c.deal).title) + ' · ' + money(x.v.kwota || 0) + '</span><span class="cell-sub">' + esc(O.pname(x.l.who)) + ', ' + F.dt(x.l.at) + (x.l.note ? ': „' + esc(x.l.note) + '”' : '') + '</span></span><span class="pj-row-meta">' + PJ.st(ok ? 'ok' : 'warn', ok ? 'zgoda' : 'do poprawy') + '</span></a>';
      }).join(''), 'Nie ma jeszcze decyzji.') +
      '<p class="p36-note">' + icon('workflow') + (p && p.live ? 'Kto daje zgodę i od jakiej kwoty, ustala proces „' + esc(p.live.name) + '”.' + (window.BPM.isOwner() ? ' <a class="pj-link" href="b01-procesy.html?proces=' + CS.ref('zgoda') + '">Otwórz proces</a>' : '') : 'Żaden proces nie jest podłączony do zgody na ofertę.') + '</p></div>';
  }

  // ----- Prognoza: open deals by the month of the planned close, coloured by stage -----
  function forecast() {
    var open = SL.deals().filter(SL.isOpen), by = {};
    open.forEach(function (d) { var k = d.close.slice(0, 7); (by[k] = by[k] || []).push(d); });
    var keys = Object.keys(by).sort(), max = Math.max.apply(null, keys.map(function (k) { return sum(by[k], val); }).concat([1]));
    var sure = open.filter(function (d) { return d.probability >= 80; });
    return '<div class="p36-page is-in"><div class="pj-kpis">' +
      '<div class="pj-kpi is-ok"><span class="pj-kpi-label">' + icon('check') + 'Pewne (od 80%)</span><span class="pj-kpi-value">' + F.int(sum(sure, val)) + ' <small>zł</small></span><span class="pj-kpi-sub">' + sure.length + ' ' + PJ.plural(sure.length, 'szansa', 'szanse', 'szans') + '</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('gauge') + 'Ważona</span><span class="pj-kpi-value">' + F.int(sum(open, function (d) { return d.weighted; })) + ' <small>zł</small></span><span class="pj-kpi-sub">wartość × prawdopodobieństwo</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('trending-up') + 'Najlepszy przypadek</span><span class="pj-kpi-value">' + F.int(sum(open, val)) + ' <small>zł</small></span><span class="pj-kpi-sub">wszystkie otwarte szanse</span></div>' +
      '</div><div class="p36-card"><div class="p36-bars is-fc">' + keys.map(function (k, i) {
        var list = by[k].slice().sort(function (a, b) { return SL.stageIdx(b.stage) - SL.stageIdx(a.stage); }), total = sum(list, val);
        return '<div class="p36-bar" style="--i:' + i + '"><span class="p36-bar-name"><span><b>' + MONTHS[+k.slice(5) - 1] + '</b> ' + k.slice(0, 4) + '</span></span>' +
          '<span class="p36-bar-track" style="--w:' + total / max + '">' + list.map(function (d) { return '<i style="--c:' + SL.stage(d.stage).color + ';flex:' + d.value + '" data-entity="deal:' + d.id + '" data-tip="' + esc(d.title) + ' · ' + money(d.value) + ' · ' + d.probability + '%"></i>'; }).join('') + '</span>' +
          '<span class="p36-bar-n">' + list.length + '</span><span class="p36-bar-v">' + money(sum(list, function (d) { return d.weighted; })) + '<small>z ' + money(total) + '</small></span></div>';
      }).join('') + '</div><footer class="p36-legend">' + STAGES.slice(0, 4).map(function (s) { return '<span>' + dot(s.id) + s.label + '</span>'; }).join('') + '<span class="pj-muted">Każdy odcinek to jedna szansa; po prawej wartość ważona.</span></footer></div></div>';
  }

  function render() {
    var t = TITLES[view], n = SL.deals().filter(SL.isOpen).length;
    bar.innerHTML = '<span class="pj-toolbar-title">' + t[0] + '</span>' + SL.pickerHtml() + '<span class="pj-toolbar-meta">' + n + ' ' + PJ.plural(n, 'otwarta szansa', 'otwarte szanse', 'otwartych szans') + ' · stan na 03.12 10:30</span>' +
      '<span class="pj-toolbar-spacer"></span><a class="btn btn-primary" href="p30-szanse.html?jako=' + D.me + '" data-same-tab>' + icon('trending-up') + '<span class="pj-btn-text">Wszystkie szanse</span></a>';
    if (view === 'lejek') { body.innerHTML = funnelHtml(); updateFunnel(); } else body.innerHTML = view === 'akceptacje' ? approvals() : view === 'prognoza' ? forecast() : today();
    PJ.hydrate(body); PJ.hydrate(bar);
  }
  body.addEventListener('click', function (e) {
    var b;
    if (view !== 'lejek') return;
    if ((b = e.target.closest('[data-stage]'))) {
      var s = b.getAttribute('data-stage');
      f.stage = f.stage === s ? null : s;
      if (f.stage !== 'przegrana') { f.powod = null; if (dim === 'powod') dim = 'struktura'; }
    } else if ((b = e.target.closest('[data-p36-metric]'))) {
      metric = b.getAttribute('data-p36-metric');
      b.parentNode.querySelectorAll('button').forEach(function (x) { x.classList.toggle('active', x === b); });
    } else if ((b = e.target.closest('[data-p36-dim]'))) dim = b.getAttribute('data-p36-dim');
    else if ((b = e.target.closest('[data-p36-sort]'))) sort = b.getAttribute('data-p36-sort');
    else if ((b = e.target.closest('[data-p36-drop]'))) f[b.getAttribute('data-p36-drop')] = null;
    else if (e.target.closest('[data-p36-clear]')) Object.keys(f).forEach(function (k) { f[k] = null; });
    else if ((b = e.target.closest('[data-p36-pick]'))) {
      var kind = b.getAttribute('data-p36-pick');
      f[kind] = b.getAttribute('data-key');
      if (kind === 'person' && dim === 'struktura') dim = 'firma';
    } else return;
    updateFunnel();
  });
  SL.onChange = function () { Object.keys(f).forEach(function (k) { f[k] = null; }); render(); };
  PJ.setNav('sprzedaz:' + view);
  PJ.setHomeTab({ title: TITLES[view][0], icon: TITLES[view][1] });
  render();
})();
