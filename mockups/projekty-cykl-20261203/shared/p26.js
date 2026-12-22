// ===== File: p26.js - P26 ML Studio (module of a project): linked ML Studio projects, model versions with metrics, training data from Dane, project -> ML permissions =====
// Views of one toolbar switch (also ?widok=): projekty (cards of linked ML projects with the production model, the training in
// progress and the versions) | dane (PJ.table of data elements shared with ML Studio) | uprawnienia (one-way mapping of project
// functions to ML Studio roles; the link acts as the ML project owner and revokes only what it granted itself).
// Scenes: domyslna | podepnij | odepnij. Data only this screen needs lives here, built on the elements of the project in PJ_DATA.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var PID = 'ml-anomalie', NOW = '2026-12-03T10:30';
  function q(n) { return doc.querySelector('[data-p26="' + n + '"]'); }
  function host(v) { return doc.querySelector('[data-p26-view="' + v + '"]'); }
  function num(x, d) { return x.toFixed(d === undefined ? 2 : d).replace('.', ','); }

  // =============================================================================
  // Data: linked ML projects of "Detekcja anomalii zasilania", members and the permission mapping
  // =============================================================================
  // linked ML projects, the ML Studio catalogue, members and the permission mapping: PJ_DATA.ml[PID]
  var items = D.itemsOf(PID);
  function it(n) { return items[n - 1].id; }
  var ML = D.ml[PID].links, CATALOG = D.ml[PID].catalog, MEMBERS = D.ml[PID].members, MAP = D.ml[PID].map;
  var KINDS = ['Dane tabelaryczne i anomalie', 'Szeregi czasowe', 'Rozpoznawanie obrazu', 'Fine-tuning LLM', 'Fine-tuning vision/audio', 'Destylacja modelu'];
  var ROLES = { ed: 'Redaktor', view: 'Podgląd', none: 'brak dostępu' };
  function mapOf(fn) { var m = MAP.filter(function (x) { return x[0] === fn; })[0]; return m ? m[1] : 'none'; }
  function granted() { return MEMBERS.filter(function (m) { return !m.agent && !m.manual && mapOf(m.fn) !== 'none'; }); }
  function hasModule(p) { return p.modules.indexOf('ml') >= 0; }
  function mlById(id) { return ML.filter(function (x) { return x.id === id; })[0]; }
  function prod(p) { return p.models.filter(function (m) { return m.state === 'produkcja'; })[0]; }
  function training(p) { return p.models.filter(function (m) { return m.state === 'trening'; })[0]; }

  // =============================================================================
  // View 1: linked ML projects as cards
  // =============================================================================
  var MST = { trening: ['agent busy', 'trening w toku'], produkcja: ['ok', 'produkcja'], archiwalny: ['muted', 'archiwalny'], ocena: ['warn', 'do oceny'] };
  function sparkline(loss, total) {
    var w = 220, h = 54, max = loss[0], min = 0.2, pts = loss.map(function (v, i) { return (i / (total - 1) * w).toFixed(1) + ',' + (4 + (1 - (v - min) / (max - min)) * (h - 8)).toFixed(1); }).join(' ');
    return '<svg class="p26-spark" viewBox="0 0 ' + w + ' ' + h + '" preserveAspectRatio="none" aria-label="Strata walidacyjna po epokach"><line x1="0" y1="' + (h - 1) + '" x2="' + w + '" y2="' + (h - 1) + '"/><polyline points="' + pts + '"/></svg>';
  }
  function metricCells(m) {
    if (!m) return '<span class="pj-muted">-</span>';
    return [['F1', num(m.f1)], ['Precyzja', num(m.p)], ['Czułość', num(m.r)], ['AUC-PR', num(m.aucpr)], ['Fałszywe alarmy', num(m.fa, 1) + '/dobę']].map(function (x) { return '<span><small>' + x[0] + '</small><b>' + x[1] + '</b></span>'; }).join('');
  }
  function versionRow(p, m) {
    var s = MST[m.state];
    return '<button class="p26-ver" type="button" data-p26-model="' + p.id + ':' + m.v + '"><span class="p26-ver-n">' + m.v + '</span><span class="cell-2"><span class="cell-title">' + esc(m.algo) + '</span><span class="cell-sub">' +
      (m.state === 'trening' ? 'epoka ' + m.epoch + ' z ' + m.epochs + ' · start ' + F.timeOrDt(m.started) : 'trenowano ' + F.dt(m.trained)) + ' · dane z migawki ' + esc(m.snapshot) + '</span></span>' +
      '<span class="p26-ver-m">' + (m.m ? 'F1 <b>' + num(m.m.f1) + '</b>' : '') + '</span>' + PJ.st(s[0], s[1]) + '</button>';
  }
  function cardHtml(p) {
    var pr = prod(p), tr = training(p), approved = p.data.filter(function (d) { return d.labels; })[0];
    var head = '<header class="p26-card-head"><span class="p26-card-ico">' + icon('brain') + '</span><span class="cell-2"><b>' + esc(p.name) + '</b><span class="cell-sub">' + esc(p.kind) + ' · ML Studio <span class="pj-key">' + p.mlId + '</span> · powiązany ' + F.date(p.since) + ' przez ' + esc(D.person(p.by).initials) + '</span></span>' +
      (tr ? PJ.st('agent busy', 'trening ' + tr.v) : pr ? PJ.st('ok', 'model w produkcji') : PJ.st('muted', 'przygotowanie danych')) +
      '<button class="btn btn-sm btn-ghost" type="button" data-p26-open="' + p.id + '">' + icon('external') + '<span class="pj-btn-text">Otwórz w ML Studio</span></button>' +
      '<button class="pj-icon-btn" type="button" data-menu="p26-ml" data-ref="' + p.id + '" aria-label="Więcej: ' + esc(p.name) + '" aria-haspopup="menu">' + icon('more') + '</button></header>';
    if (!p.models.length) {
      return '<article class="p26-card" data-ml="' + p.id + '">' + head + '<div class="p26-empty">' + icon('hourglass') + '<span><b>Brak modeli</b><span>' + esc(p.note) + '</span></span></div>' + dataStrip(p) + '</article>';
    }
    var top = '<div class="p26-top">' +
      (pr ? '<button class="p26-prod" type="button" data-p26-model="' + p.id + ':' + pr.v + '"><div class="pj-sec-title">' + icon('rocket') + 'W produkcji · ' + pr.v + '<span class="pj-spacer"></span><span class="pj-muted p26-since">od ' + F.date(pr.since) + '</span></div>' +
        '<div class="p26-big"><b>' + num(pr.m.f1) + '</b><span>F1 na zbiorze walidacyjnym</span></div><div class="p26-metrics">' + metricCells(pr.m) + '</div><div class="p26-deploy">' + icon('workflow') + esc(pr.deploy) + '</div></button>' : '') +
      (tr ? '<button class="p26-train" type="button" data-p26-model="' + p.id + ':' + tr.v + '"><div class="pj-sec-title">' + icon('activity') + 'Trening ' + tr.v + '<span class="pj-spacer"></span><span class="pj-muted p26-since">' + esc(tr.node) + ' · ' + esc(tr.gpu) + '</span></div>' +
        '<div class="p26-trainrow"><div class="p26-big"><b>' + tr.epoch + '<small>/' + tr.epochs + '</small></b><span>epoka · strata ' + num(tr.loss[tr.loss.length - 1], 3) + '</span></div>' + sparkline(tr.loss, tr.epochs) + '</div>' +
        '<div class="pj-progress p26-prog"><i style="--p:' + tr.epoch / tr.epochs + '"></i></div><div class="p26-deploy">' + icon('clock') + (tr.epoch >= tr.epochs ? 'zakończony, czeka na ocenę człowieka' : 'zostało ok. ' + Math.max(1, Math.round((tr.epochs - tr.epoch) * 0.9)) + ' min · uruchomił ' + esc(D.person(tr.by).name)) + '</div></button>' : '') + '</div>';
    return '<article class="p26-card" data-ml="' + p.id + '">' + head + top +
      '<section class="p26-vers"><div class="pj-sec-title">' + icon('layers') + 'Wersje modelu<span class="n">' + p.models.length + '</span></div>' + p.models.map(function (m) { return versionRow(p, m); }).join('') + '</section>' +
      dataStrip(p, approved) + '</article>';
  }
  function dataStrip(p, approved) {
    var ins = p.data.filter(function (d) { return d.dir === 'in'; });
    return '<footer class="p26-foot"><span class="p26-foot-l">' + icon('database') + 'Dane</span>' + ins.map(function (d) { var x = D.item(d.item); return '<button class="pj-fchip" type="button" data-entity="item:' + d.item + '" data-peek="item:' + d.item + '">' + esc(x.name) + '</button>'; }).join('') +
      (approved ? '<span class="pj-muted p26-foot-n">do treningu tylko zatwierdzone etykiety: ' + F.int(approved.labels[0]) + ' z ' + F.int(approved.labels[1]) + '</span>' : '') +
      '<span class="pj-spacer"></span><button class="pj-link p26-foot-n" type="button" data-p26-goto="uprawnienia">' + icon('users', 'icon-sm') + granted().length + ' ' + PJ.plural(granted().length, 'osoba', 'osoby', 'osób') + ' z dostępem · zsynchronizowano ' + F.timeOrDt(p.synced) + '</button></footer>';
  }
  function renderProjects() {
    var h = host('projekty');
    h.innerHTML = '<div class="p26-inner">' + (ML.length ? ML.map(cardHtml).join('') : '<div class="pj-empty">' + icon('brain') + '<b>Brak powiązanych projektów ML</b><span>Podepnij istniejący projekt ML Studio albo utwórz nowy; dane i uprawnienia przyjdą z tego projektu.</span><div class="pj-actions"><button class="btn btn-primary btn-sm" type="button" data-p26="attach">' + icon('link') + 'Podepnij projekt ML</button></div></div>') +
      '<p class="p26-rule">' + icon('info') + 'Trening i modele żyją w ML Studio. Tu widać, co z nich wynika dla projektu: model w produkcji, dane, które do nich płyną, i kto ma dostęp. Decyzję o przejściu wersji do produkcji podejmuje człowiek.</p></div>';
    PJ.hydrate(h);
  }

  // =============================================================================
  // Model panel: Metryki / Dane / Historia
  // =============================================================================
  function modelCtx(p, v) {
    var m = p.models.filter(function (x) { return x.v === v; })[0];
    if (!m) return;
    var prev = p.models.filter(function (x) { return x.m && x !== m; });
    PJ.ctx({
      type: 'Model · ' + p.name, icon: 'brain', key: m.v, title: m.algo, sub: PJ.st(MST[m.state][0], MST[m.state][1]) + ' · ' + esc(p.kind),
      menu: function () { return modelMenu(p, m); },
      tabs: [
        { id: 'metryki', label: 'Metryki', render: function () {
          if (!m.m) return '<div class="pj-box is-agent"><div class="pj-box-title">' + icon('activity') + 'Trening w toku: epoka ' + m.epoch + ' z ' + m.epochs + '</div><div class="pj-progress" style="margin-top:8px"><i style="--p:' + m.epoch / m.epochs + '"></i></div>' +
            '<div class="pj-box-text">Metryki powstaną po walidacji na zbiorze z migawki ' + esc(m.snapshot) + '. Strata ' + num(m.loss[m.loss.length - 1], 3) + '.</div></div>' + sparkline(m.loss, m.epochs) +
            '<dl class="pj-props"><dt>Węzeł</dt><dd>' + esc(m.node) + ' · ' + esc(m.gpu) + '</dd><dt>Uruchomił</dt><dd>' + PJ.who(m.by) + '</dd><dt>Start</dt><dd>' + F.dt(m.started) + '</dd></dl>';
          var cmp = prev.filter(function (x) { return x !== m; });
          return '<div class="pj-kpis p26-kpis">' + [['F1', num(m.m.f1)], ['Precyzja', num(m.m.p)], ['Czułość', num(m.m.r)], ['AUC-PR', num(m.m.aucpr)], ['Fałszywe alarmy', num(m.m.fa, 1), 'na dobę']].map(function (k) { return '<div class="pj-kpi"><span class="pj-kpi-label">' + k[0] + '</span><span class="pj-kpi-value">' + k[1] + '</span>' + (k[2] ? '<span class="pj-kpi-sub">' + k[2] + '</span>' : '') + '</div>'; }).join('') + '</div>' +
            (cmp.length ? '<section><div class="pj-sec-title">' + icon('diff') + 'Porównanie wersji</div><table class="pj-matrix"><thead><tr><th>Wersja</th><th>F1</th><th>Precyzja</th><th>Czułość</th><th>Alarmy/dobę</th></tr></thead><tbody>' +
              [m].concat(cmp).map(function (x) { return '<tr' + (x === m ? ' class="p26-cur"' : '') + '><td class="pj-key">' + x.v + '</td><td>' + num(x.m.f1) + '</td><td>' + num(x.m.p) + '</td><td>' + num(x.m.r) + '</td><td>' + num(x.m.fa, 1) + '</td></tr>'; }).join('') + '</tbody></table></section>' : '') +
            '<div class="pj-muted p26-note">Zbiór walidacyjny: 20% okien z migawki ' + esc(m.snapshot) + ', wyłącznie etykiety zatwierdzone przez człowieka.</div>';
        } },
        { id: 'dane', label: 'Dane', n: p.data.length, render: function () {
          return '<div class="pj-muted p26-note">Elementy z modułu Dane tego projektu. Poufne elementy nie wychodzą do ML Studio.</div><div>' + p.data.map(function (d) { return PJ.rowHtml('item:' + d.item, { why: (d.dir === 'out' ? 'z ML Studio: ' : '') + d.role + (d.snap ? ' · migawka ' + d.snap : '') }); }).join('') + '</div>';
        } },
        { id: 'historia', label: 'Historia', render: function () {
          var ev = m.state === 'trening' ? [[m.started, 'trening uruchomiony na ' + m.node, m.by], ['2026-12-02T06:00', 'migawka danych ' + m.snapshot + ' z modułu Dane', null]]
            : [[m.trained, 'trening zakończony, walidacja F1 ' + num(m.m.f1), m.by]].concat(m.state === 'produkcja' ? [[m.since + 'T09:00', 'decyzja: produkcja (porównanie z poprzednią wersją)', m.decided], [m.since + 'T09:20', 'wdrożony: ' + m.deploy, 'jw']] : m.state === 'archiwalny' ? [['2026-11-18T09:00', 'zastąpiony przez v2', 'pz']] : []);
          return '<div>' + ev.map(function (x) { return '<div class="pj-row p26-hist">' + (x[2] ? PJ.avatar(x[2], { size: 'sm' }) : '<span class="pj-av is-none is-sm">' + icon('refresh') + '</span>') + '<span class="cell-2"><span class="cell-title">' + esc(x[1]) + '</span><span class="cell-sub">' + F.dt(x[0]) + (x[2] ? ' · ' + esc(D.person(x[2]).name) : ' · automat') + '</span></span></div>'; }).join('') + '</div>';
        } }
      ]
    });
  }
  function modelMenu(p, m) {
    return [{ header: p.name + ' · ' + m.v },
      { label: 'Otwórz w ML Studio', icon: 'external', run: function () { openMl(p); } },
      m.state === 'trening' ? { label: 'Przerwij trening', icon: 'stop', disabled: 'Przerywa uruchamiający (' + D.person(m.by).name + ') albo właściciel projektu ML w ML Studio' } : null,
      m.state === 'archiwalny' ? { label: 'Porównaj z v2', icon: 'diff', run: function () { modelCtx(p, 'v2'); } } : null,
      { label: 'Kopiuj identyfikator modelu', icon: 'copy', run: function () { PJ.copy(p.mlId + '/' + m.v, 'Identyfikator modelu skopiowany'); } }].filter(Boolean);
  }
  function openMl(p) { PJ.toast('ML Studio: ' + p.name + ' otwiera się w nowej karcie przeglądarki (ekran platformy, poza zestawem)', { tone: 'info', icon: 'external' }); }

  // =============================================================================
  // View 2: training data (PJ.table)
  // =============================================================================
  var tData = null;
  function dataRows() {
    var out = [];
    ML.forEach(function (p) { p.data.forEach(function (d) { out.push({ id: p.id + ':' + d.item, ml: p, d: d, it: D.item(d.item) }); }); });
    return out;
  }
  function buildData() {
    tData = PJ.table(host('dane'), {
      name: 'ml-dane', label: 'Dane treningowe', rows: dataRows(),
      columns: [
        { key: 'name', label: 'Element danych', flex: 200, ideal: 280, grow: 3, priority: 1, sort: function (r) { return r.it.name; }, render: function (r) {
          var ty = D.itemTypes[r.it.type] || D.itemTypes.file;
          return '<span class="cell-ico" data-it="' + r.it.type + '">' + icon(ty.icon) + '</span><span class="cell-2"><span class="cell-title" data-peek="item:' + r.it.id + '">' + esc(r.it.name) + '</span><span class="cell-sub">' + esc(r.d.role) + '</span></span>';
        } },
        { key: 'ml', label: 'Projekt ML', width: 200, priority: 2, sort: function (r) { return r.ml.name; }, render: function (r) { return '<span class="p26-small p26-ell">' + esc(r.ml.name) + '</span>'; } },
        { key: 'dir', label: 'Kierunek', width: 146, priority: 1, sort: function (r) { return r.d.dir; }, render: function (r) { return r.d.dir === 'in' ? PJ.st('info', 'do ML Studio', 'arrow-r') : PJ.st('accent', 'wynik z ML', 'arrow-l'); } },
        { key: 'size', label: 'Zakres', width: 170, priority: 3, sort: function (r) { return r.d.rows || (r.d.labels ? r.d.labels[0] : 0); }, render: function (r) {
          return r.d.rows ? '<span class="p26-small">' + F.int(r.d.rows) + ' wierszy</span>' : r.d.labels ? '<span class="cell-2"><span class="cell-title p26-small">' + F.int(r.d.labels[0]) + ' z ' + F.int(r.d.labels[1]) + ' etykiet</span><span class="cell-sub">tylko zatwierdzone idą do treningu</span></span>' : '<span class="pj-muted">-</span>';
        } },
        { key: 'snap', label: 'Migawka', width: 130, priority: 2, sort: function (r) { return r.d.snap || ''; }, render: function (r) { return r.d.wait ? PJ.st('warn', r.d.snap) : r.d.snap ? '<span class="p26-small">' + esc(r.d.snap) + '</span>' : '<span class="pj-muted">po treningu</span>'; } },
        { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p26-data" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (r) { return r.it.name + ' ' + r.d.role + ' ' + r.ml.name; },
      onOpen: function (r) { PJ.showEntity('item:' + r.it.id); },
      onEnter: function (r) { PJ.openTab({ ref: 'item:' + r.it.id }); },
      foot: function (v, all) { var ins = all.filter(function (r) { return r.d.dir === 'in'; }).length; return '<span><b>' + all.length + '</b> powiązań</span><span class="pj-sep-dot"></span><span>' + ins + ' do ML Studio</span><span class="pj-sep-dot"></span><span>' + (all.length - ins) + ' wyników z powrotem w Danych</span><span class="pj-spacer"></span><span class="pj-muted">migawki co dobę o 06:00 i przed każdym treningiem</span>'; },
      empty: function () { return '<div class="pj-empty">' + icon('database') + '<b>Brak danych treningowych</b></div>'; }
    });
  }
  PJ.registerMenu('p26-data', function (anchor, id) {
    var r = tData.row(id);
    if (!r) return [];
    return [{ header: r.it.name }, { label: 'Pokaż element', icon: 'database', run: function () { PJ.showEntity('item:' + r.it.id); } }, { label: 'Otwórz w karcie', icon: 'external', run: function () { PJ.openTab({ ref: 'item:' + r.it.id }); } },
      r.d.dir === 'in' ? { label: 'Zrób migawkę teraz', icon: 'refresh', run: function () { var before = r.d.snap; r.d.snap = '03.12 10:30'; tData.update(id); PJ.toast('Migawka ' + r.it.name + ' przekazana do ' + r.ml.name, { undo: function () { r.d.snap = before; tData.update(id); } }); } } : null,
      { sep: true },
      { label: 'Odłącz od projektu ML', icon: 'x-circle', danger: true, run: function () {
        var list = r.ml.data, at = list.indexOf(r.d);
        list.splice(at, 1); tData.setRows(dataRows()); renderProjects();
        PJ.toast(r.it.name + ' nie płynie już do ' + r.ml.name + '; przekazane migawki zostają w ML Studio', { undo: function () { list.splice(at, 0, r.d); tData.setRows(dataRows()); renderProjects(); } });
      } }].filter(Boolean);
  });

  // =============================================================================
  // View 3: permissions (one-way project -> ML Studio)
  // =============================================================================
  function memberRole(m) { return m.agent ? 'none' : m.manual ? m.manual.role : mapOf(m.fn); }
  function renderPerms() {
    var h = host('uprawnienia'), fns = MAP.map(function (x) { return x[0]; });
    h.innerHTML = '<div class="p26-inner p26-perm">' +
      '<div class="p26-rulebox">' + icon('shield-check') + '<div><b>Jednokierunkowo: funkcje w projekcie wyznaczają role w ML Studio.</b><span>Powiązanie działa jako właściciel projektów ML i zapamiętuje, co nadało; odbiera tylko te role. Dostęp nadany ręcznie w ML Studio zostaje bez zmian. Agenci i dostęp poufny nie przechodzą do ML Studio.</span></div>' +
        '<button class="btn btn-sm" type="button" data-p26="sync">' + icon('refresh') + 'Synchronizuj teraz</button></div>' +
      '<div class="p26-cols"><section><div class="pj-sec-title">' + icon('sliders') + 'Mapowanie funkcji</div><div class="p26-box"><table class="pj-matrix"><thead><tr><th>Funkcja w projekcie</th><th>Osób</th><th>Rola w ML Studio</th></tr></thead><tbody>' +
        fns.map(function (fn) {
          var n = MEMBERS.filter(function (m) { return m.fn === fn; }).length;
          return '<tr><td><b>' + esc(fn) + '</b></td><td class="pj-num">' + n + '</td><td><select class="select p26-sel" data-p26-map="' + esc(fn) + '" aria-label="Rola w ML Studio dla funkcji ' + esc(fn) + '">' + ['ed', 'view', 'none'].map(function (r) { return '<option value="' + r + '"' + (mapOf(fn) === r ? ' selected' : '') + '>' + ROLES[r] + '</option>'; }).join('') + '</select></td></tr>';
        }).join('') + '<tr class="is-locked"><td><b>Agenci</b></td><td class="pj-num">' + MEMBERS.filter(function (m) { return m.agent; }).length + '</td><td><span class="pj-muted">' + icon('lock', 'icon-sm') + ' brak dostępu (stałe)</span></td></tr></tbody></table></div></section>' +
      '<section><div class="pj-sec-title">' + icon('users') + 'Członkowie i ich rola w ML Studio<span class="pj-spacer"></span><span class="pj-muted p26-since">zsynchronizowano ' + F.timeOrDt(ML[0] ? ML[0].synced : NOW) + '</span></div><div class="p26-box">' +
        MEMBERS.map(function (m) {
          var r = memberRole(m), p = D.person(m.who);
          return '<div class="pj-row p26-mem">' + PJ.avatar(m.who, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub">' + esc(m.fn) + (m.note ? ' · ' + esc(m.note) : '') + '</span></span>' +
            '<span class="p26-mem-r">' + (r === 'none' ? PJ.st('muted', ROLES.none) : PJ.st(r === 'ed' ? 'ok' : 'info', ROLES[r])) + '<small>' + (m.agent ? 'agent: nigdy' : m.manual ? 'nadane ręcznie w ML Studio (' + esc(D.person(m.manual.by).initials) + ', ' + F.date(m.manual.at) + ')' : r === 'none' ? 'brak' : 'z powiązania') + '</small></span></div>';
        }).join('') + '</div></section></div></div>';
    PJ.hydrate(h);
  }
  host('uprawnienia').addEventListener('change', function (e) {
    var s = e.target.closest('[data-p26-map]');
    if (!s) return;
    var fn = s.getAttribute('data-p26-map'), row = MAP.filter(function (x) { return x[0] === fn; })[0], before = row[1];
    row[1] = s.value;
    var who = MEMBERS.filter(function (m) { return m.fn === fn && !m.manual && !m.agent; }).map(function (m) { return D.person(m.who).initials; });
    renderPerms(); renderProjects();
    PJ.toast(fn + ' → ' + ROLES[s.value] + ' w ' + ML.length + ' ' + PJ.plural(ML.length, 'projekcie', 'projektach', 'projektach') + ' ML' + (who.length ? ' (' + who.join(', ') + ')' : ''), { undo: function () { row[1] = before; renderPerms(); renderProjects(); } });
  });

  // =============================================================================
  // Attach (podepnij) and detach (odepnij)
  // =============================================================================
  function attachWindow(preset) {
    if (!hasModule(PJ.project())) return;
    preset = preset || {};
    var st = { mode: preset.mode || 'existing', pick: preset.pick || null, name: 'Prognoza zużycia energii', kind: KINDS[1], data: [it(1), it(5)], map: {} };
    MAP.forEach(function (x) { st.map[x[0]] = x[1]; });
    var linked = ML.map(function (p) { return p.id; }), ready = items.filter(function (x) { return D.stateGroup[x.state] === 'ready'; });
    var w = PJ.window({ title: 'Podepnij projekt ML', icon: 'brain', size: 'lg', body: '<div class="p26-att" data-p26-att></div>',
      foot: '<span class="p26-att-foot">Uprawnienia zsynchronizują się od razu; dane płyną jako migawki.</span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p26-att-ok>' + icon('link') + 'Podepnij</button>',
      onOpen: function (bd) {
        var h = bd.querySelector('[data-p26-att]'), ok = bd.querySelector('[data-p26-att-ok]');
        function draw() {
          h.innerHTML = '<section><div class="pj-sec-title">' + icon('brain') + '1. Projekt ML Studio</div><div class="p26-modes">' +
              '<label class="pj-option"><input type="radio" name="mode" value="existing"' + (st.mode === 'existing' ? ' checked' : '') + '><span><b>Istniejący projekt</b><span>Projekt z ML Studio, do którego masz dostęp właściciela.</span></span></label>' +
              '<label class="pj-option"><input type="radio" name="mode" value="new"' + (st.mode === 'new' ? ' checked' : '') + '><span><b>Nowy projekt ML</b><span>Powstanie w ML Studio z właścicielem: powiązanie tego projektu.</span></span></label></div>' +
            (st.mode === 'existing' ? '<div class="p26-list">' + CATALOG.map(function (c) {
                var here = linked.indexOf(c.id) >= 0;
                return '<label class="p26-opt' + (here ? ' is-here' : '') + '"><input type="radio" name="pick" value="' + c.id + '"' + (st.pick === c.id ? ' checked' : '') + (here ? ' disabled' : '') + '><span class="cell-2"><span class="cell-title">' + esc(c.name) + '</span><span class="cell-sub">' + esc(c.kind) + ' · właściciel ' + esc(D.person(c.owner).name) + ' · ' + c.models + ' ' + PJ.plural(c.models, 'model', 'modele', 'modeli') + '</span></span><span class="pj-muted">' + (here ? 'już powiązany' : '') + '</span></label>';
              }).join('') + '</div>'
              : '<div class="pj-form"><label for="p26-name">Nazwa</label><input class="input" id="p26-name" name="name" value="' + esc(st.name) + '" autocomplete="off"><label for="p26-kind">Typ modelu</label><select class="select" id="p26-kind" name="kind">' + KINDS.map(function (k) { return '<option' + (k === st.kind ? ' selected' : '') + '>' + esc(k) + '</option>'; }).join('') + '</select></div>') + '</section>' +
            '<section><div class="pj-sec-title">' + icon('database') + '2. Dane treningowe z modułu Dane</div><div class="p26-checks">' + ready.map(function (x) {
                var ty = D.itemTypes[x.type] || D.itemTypes.file;
                return '<label class="p26-check' + (x.conf ? ' is-off' : '') + '"><input type="checkbox" value="' + x.id + '"' + (st.data.indexOf(x.id) >= 0 ? ' checked' : '') + (x.conf ? ' disabled' : '') + '>' + icon(ty.icon) + '<span data-peek="item:' + x.id + '">' + esc(x.name) + '</span>' + (x.conf ? '<small>poufne: nie wychodzi do ML Studio</small>' : '') + '</label>';
              }).join('') + '</div><div class="pj-muted p26-note">Do ML Studio płyną migawki; etykiety trafiają do treningu tylko po zatwierdzeniu przez człowieka.</div></section>' +
            '<section><div class="pj-sec-title">' + icon('users') + '3. Uprawnienia projekt → ML Studio</div><table class="pj-matrix p26-maptab"><tbody>' + MAP.map(function (x) {
                return '<tr><td><b>' + esc(x[0]) + '</b></td><td>' + icon('arrow-r', 'icon-sm') + '</td><td><select class="select p26-sel" data-att-map="' + esc(x[0]) + '" aria-label="Rola w ML Studio dla funkcji ' + esc(x[0]) + '">' + ['ed', 'view', 'none'].map(function (r) { return '<option value="' + r + '"' + (st.map[x[0]] === r ? ' selected' : '') + '>' + ROLES[r] + '</option>'; }).join('') + '</select></td></tr>';
              }).join('') + '<tr><td><b>Agenci</b></td><td>' + icon('arrow-r', 'icon-sm') + '</td><td class="pj-muted">brak dostępu (stałe)</td></tr></tbody></table></section>';
          ok.disabled = st.mode === 'existing' && !st.pick;
          PJ.hydrate(h);
        }
        draw();
        h.addEventListener('change', function (e) {
          var t = e.target;
          if (t.name === 'mode') { st.mode = t.value; draw(); }
          else if (t.name === 'pick') { st.pick = t.value; ok.disabled = false; }
          else if (t.name === 'kind') st.kind = t.value;
          else if (t.type === 'checkbox') { if (t.checked) st.data.push(t.value); else st.data = st.data.filter(function (x) { return x !== t.value; }); }
          else if (t.hasAttribute('data-att-map')) st.map[t.getAttribute('data-att-map')] = t.value;
        });
        h.addEventListener('input', function (e) { if (e.target.name === 'name') st.name = e.target.value; });
        ok.addEventListener('click', function () {
          var c = st.mode === 'existing' ? CATALOG.filter(function (x) { return x.id === st.pick; })[0] : { id: 'mls-new-' + ML.length, mlId: 'mls-c7d' + ML.length, name: st.name.trim() || 'Nowy projekt ML', kind: st.kind, owner: D.me, models: 0 };
          if (!c) return;
          w.close();
          var before = MAP.map(function (x) { return x[1]; });
          MAP.forEach(function (x) { x[1] = st.map[x[0]]; });
          var p = { id: c.id, name: c.name, kind: c.kind, mlId: c.mlId, since: '2026-12-03', by: D.me, synced: NOW,
            models: c.id === 'mls-hvac' ? [{ v: 'v2', state: 'produkcja', since: '2026-10-20', trained: '2026-10-15T12:00', by: 'mk', node: 'atlas', snapshot: '14.10 06:00', algo: 'gradient boosting na cechach HVAC', deploy: 'przepływ „Alarmy HVAC” na węźle helios', decided: 'mk', m: { f1: 0.84, p: 0.88, r: 0.8, aucpr: 0.89, fa: 2.1 } }] : [],
            note: 'Nowy projekt w ML Studio: dodaj zbiór i uruchom pierwszy trening.', data: st.data.map(function (id) { return { item: id, role: 'udostępnione przy podpięciu', snap: '03.12 10:30', dir: 'in' }; }) };
          ML.push(p);
          renderAll();
          showView('projekty');
          var n = granted().length;
          PJ.toast('Podpięto ' + c.name + ': ' + st.data.length + ' ' + PJ.plural(st.data.length, 'element danych', 'elementy danych', 'elementów danych') + ', role nadane ' + n + ' ' + PJ.plural(n, 'osobie', 'osobom', 'osobom'), { icon: 'link', undo: function () { ML.splice(ML.indexOf(p), 1); MAP.forEach(function (x, i) { x[1] = before[i]; }); renderAll(); } });
        });
      } });
    return w;
  }
  function detachWindow(p) {
    var tr = training(p), pr = prod(p), ins = p.data.filter(function (d) { return d.dir === 'in'; }), g = granted();
    var blocks = tr ? ['Trwa trening ' + tr.v + ' (epoka ' + tr.epoch + ' z ' + tr.epochs + ') na danych z tego projektu. Poczekaj na koniec albo przerwij trening w ML Studio.'] : [];
    return PJ.impactWindow({
      title: 'Odepnij projekt ML', windowIcon: 'x-circle', icon: 'brain', name: p.name, kicker: esc(p.kind) + ' · ML Studio ' + p.mlId + ' · od ' + F.date(p.since),
      blocks: blocks, blockTitle: 'Odpięcie zablokowane', blockTip: 'Trening w toku', goneTitle: 'Co zniknie', goneIcon: 'x-circle',
      gone: [['users', g.length + ' ' + PJ.plural(g.length, 'rola nadana', 'role nadane', 'ról nadanych') + ' przez powiązanie', g.map(function (m) { return D.person(m.who).initials; }).join(', ') + ' stracą dostęp do tego projektu ML'],
        ['database', ins.length + ' ' + PJ.plural(ins.length, 'strumień danych', 'strumienie danych', 'strumieni danych'), 'nowe migawki z modułu Dane przestaną płynąć'],
        ['file-text', 'raporty z ML Studio', 'wyniki treningów przestaną wracać do Danych']],
      stays: [['brain', p.models.length ? 'projekt ML i ' + p.models.length + ' ' + PJ.plural(p.models.length, 'model', 'modele', 'modeli') : 'projekt ML w ML Studio', 'w ML Studio nic nie usuwamy' + (pr ? '; ' + pr.v + ' działa dalej w produkcji' : '')],
        ['archive', 'przekazane migawki danych', 'zostają w ML Studio jako zbiory treningowe'],
        ['user', 'dostęp nadany ręcznie w ML Studio', esc(MEMBERS.filter(function (m) { return m.manual; }).map(function (m) { return D.person(m.who).name; }).join(', ')) + ' (powiązanie go nie nadało, więc nie odbiera)']],
      undo: 'Odpięcie cofniesz przyciskiem „Cofnij” albo podpinając projekt ponownie; mapowanie funkcji zostaje w ustawieniach modułu.',
      confirm: 'Odepnij', confirmIcon: 'x-circle',
      onConfirm: function () {
        var at = ML.indexOf(p);
        ML.splice(at, 1); renderAll(); PJ.ctx(null);
        PJ.toast('Odpięto ' + p.name + '; ' + g.length + ' ' + PJ.plural(g.length, 'rola odebrana', 'role odebrane', 'ról odebranych') + ', model i dane zostają w ML Studio', { icon: 'x-circle', undo: function () { ML.splice(at, 0, p); renderAll(); } });
      }
    });
  }
  PJ.registerMenu('p26-ml', function (anchor, id) {
    var p = mlById(id);
    if (!p) return [];
    return [{ header: p.name }, { label: 'Otwórz w ML Studio', icon: 'external', run: function () { openMl(p); } },
      { label: 'Synchronizuj uprawnienia', icon: 'refresh', run: function () { syncNow(); } },
      { label: 'Dane treningowe', icon: 'database', run: function () { showView('dane'); } },
      { label: 'Kopiuj identyfikator', icon: 'copy', run: function () { PJ.copy(p.mlId, 'Identyfikator projektu ML skopiowany'); } },
      { sep: true }, { label: 'Odepnij od projektu', icon: 'x-circle', danger: true, run: function () { detachWindow(p); } }];
  });
  function syncNow() { var before = ML.map(function (p) { return p.synced; }); ML.forEach(function (p) { p.synced = NOW; }); renderAll(); PJ.toast('Uprawnienia zsynchronizowane: ' + granted().length + ' ' + PJ.plural(granted().length, 'osoba', 'osoby', 'osób') + ', bez zmian', { icon: 'refresh', undo: function () { ML.forEach(function (p, i) { p.synced = before[i]; }); renderAll(); } }); }

  // =============================================================================
  // Views, the live training, clicks, project switch
  // =============================================================================
  var VIEWS = ['projekty', 'dane', 'uprawnienia'];
  var view = VIEWS.indexOf(sc.param('widok')) >= 0 ? sc.param('widok') : PJ.ui.get('view', 'projekty');
  if (VIEWS.indexOf(view) < 0) view = 'projekty';
  function showView(v) {
    view = v;
    PJ.ui.set('view', v);
    q('views').querySelectorAll('[data-view]').forEach(function (b) { var on = b.getAttribute('data-view') === v; b.classList.toggle('active', on); b.setAttribute('aria-pressed', String(on)); });
    VIEWS.forEach(function (k) { host(k).hidden = k !== v; });
    q('searchbox').hidden = v !== 'dane';
    if (v === 'dane' && tData) tData.fit();
  }
  function renderAll() { renderProjects(); renderPerms(); if (tData) tData.setRows(dataRows()); }
  var timer = 0;
  function tick() {
    var p = ML[0], tr = p && training(p);
    if (!tr) { clearInterval(timer); return; }
    if (tr.epoch >= tr.epochs) {
      clearInterval(timer);
      tr.state = 'ocena'; tr.trained = NOW; tr.m = { f1: 0.91, p: 0.92, r: 0.9, aucpr: 0.95, fa: 0.9 };
      renderProjects();
      PJ.toast('Trening ' + tr.v + ' zakończony: F1 0,91 (produkcja v2: 0,89). Decyzję o produkcji podejmuje człowiek w ML Studio.', { icon: 'brain', duration: 8000 });
      return;
    }
    tr.epoch++; tr.loss.push(Math.max(0.21, tr.loss[tr.loss.length - 1] * 0.982));
    var card = doc.querySelector('[data-ml="' + p.id + '"]');
    if (card && !card.matches(':hover')) renderProjects();
  }
  q('views').addEventListener('click', function (e) { var b = e.target.closest('[data-view]'); if (b) showView(b.getAttribute('data-view')); });
  doc.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-p26="attach"], [data-p26="sync"]'))) {
      var w = b.getAttribute('data-p26');
      if (w === 'attach' && b.getAttribute('aria-disabled') !== 'true') attachWindow();
      else if (w === 'sync') syncNow();
      return;
    }
    if ((b = e.target.closest('[data-p26-model]'))) { var k = b.getAttribute('data-p26-model').split(':'); modelCtx(mlById(k[0]), k[1]); return; }
    if ((b = e.target.closest('[data-p26-open]'))) { openMl(mlById(b.getAttribute('data-p26-open'))); return; }
    if ((b = e.target.closest('[data-p26-goto]'))) { showView(b.getAttribute('data-p26-goto')); return; }
  });
  var emptyEl = null;
  function renderProject() {
    var p = PJ.project(), on = hasModule(p), btn = q('attach');
    if (emptyEl) { emptyEl.remove(); emptyEl = null; }
    if (on) { btn.removeAttribute('aria-disabled'); btn.removeAttribute('data-tip'); } else { btn.setAttribute('aria-disabled', 'true'); btn.setAttribute('data-tip', 'Moduł ML Studio jest wyłączony w tym projekcie'); }
    q('views').hidden = !on;
    if (!on) {
      VIEWS.forEach(function (k) { host(k).hidden = true; });
      q('searchbox').hidden = true;
      emptyEl = PJ.el('<div class="p26-off"><div class="pj-empty">' + icon('brain') + '<b>ML Studio nie jest włączone w projekcie ' + esc(p.name) + '</b><span>Moduł jest domyślnie wyłączony poza projektem ML. Po włączeniu podepniesz projekt ML Studio, a dane i uprawnienia przyjdą z ' + esc(p.name) + '.</span>' +
        '<div class="pj-actions"><a class="btn btn-primary btn-sm" href="p04-ustawienia.html?scene=ml' + (p.id === 'nextapp' ? '' : '&amp;projekt=' + p.id) + '">' + icon('settings') + 'Włącz w Ustawieniach projektu</a><a class="btn btn-sm" href="p26-ml.html?projekt=' + PID + '">' + icon('brain') + 'Detekcja anomalii zasilania</a></div></div></div>');
      q('body').appendChild(emptyEl);
      return;
    }
    showView(view);
  }
  PJ.on('project', function () { PJ.ctx(null); renderProject(); });
  PJ.command('ml.attach', { title: 'Podepnij projekt ML', icon: 'brain', run: function () { attachWindow(); } });

  // =============================================================================
  // Start and scenes
  // =============================================================================
  buildData();
  renderAll();
  renderProject();
  if (!reduce && hasModule(PJ.project())) timer = setInterval(tick, 4000);
  if (sc.scene === 'podepnij') attachWindow({ pick: 'mls-hvac' });
  else if (sc.scene === 'odepnij') { var lp = mlById('mls-load'); if (lp) detachWindow(lp); }
})();
