// ===== File: p33.js - P33 Finanse: baseline budget from the frozen offer, costs and invoices from Rozliczenia, time valued at internal rates, margin plan versus actual, invoice schedule from the contract =====
// Data: PJ_DATA.budgets, kept in step with the invoices of Rozliczenia by billing-model.js. A project from a handover knows only the accepted
// amount: its cost and margin stay in Sprzedaż, so nothing here is compared with a planned cost. Changes are made in R01 Rozliczenia; the one
// thing the project manager does here is the acceptance of a stage, after which its invoice may go out.
// Scenes: domyslna (overview) | koszty (costs and valued time) | faktury (invoices and schedule) | bez-rozliczen (no Rozliczenia: dimmed).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, RB = window.RB, doc = document;
  var sc = PJ.scene();

  // the scene shows an organisation without the application Rozliczenia: the module is dimmed with its reason (in the panel too)
  if (sc.scene === 'bez-rozliczen') D.apps.Rozliczenia = false;
  var pid = PJ.project().id;
  if (['koszty', 'faktury', 'bez-rozliczen'].indexOf(sc.scene) >= 0) pid = 'wd';
  PJ.setProject(pid);

  var bar = doc.querySelector('[data-p33="toolbar"]'), body = doc.querySelector('[data-p33="body"]');

  // =============================================================================
  // Model
  // =============================================================================
  var VIEWS = [['przeglad', 'Przegląd', 'chart'], ['koszty', 'Koszty i czas', 'receipt'], ['faktury', 'Faktury', 'file-text']];
  var view = sc.scene === 'koszty' ? 'koszty' : sc.scene === 'faktury' ? 'faktury' : 'przeglad';
  // internal rates per function (zł/h) and hours booked on WD: PJ_DATA.budgets.wd.time; the sum equals the "czas" cost line
  var KIND = { czas: ['timer', 'Czas pracy', 'info'], koszt: ['receipt', 'Koszt', 'muted'], faktura: ['file-text', 'Faktura zakupowa', 'accent'] };
  var activeKey = null;

  function money(n) { return F.int(n) + ' zł'; }
  // amounts agreed with the client are for people with that insight; the others see the stages and the costs of the project
  function sees() { return RB.seesMoney(D.me, project().id); }
  function bill(q) { return 'r01-rozliczenia.html?' + q + '&jako=' + D.me; }
  var TONE = { 'zapłacona': 'ok', 'po terminie': 'bad', 'wystawiona': 'info', 'do wystawienia': 'accent', 'zaplanowana': 'muted' };
  function st(s) { return PJ.st(TONE[s] || 'muted', s); }
  function pct(n) { return (Math.round(n * 10) / 10).toString().replace('.', ',') + '%'; }
  function toast(t, o) { return PJ.toast(t, o); }
  function project() { return PJ.project(); }
  function budget() { return D.budgets[project().id] || null; }
  function appOn() { return !!D.apps.Rozliczenia; }
  function kindOf(c) { return c[1] === 'czas' ? 'czas' : c[1] === 'koszt' ? 'koszt' : 'faktura'; }
  function docOf(c) { return kindOf(c) === 'faktura' ? c[1].replace(/^faktura /, '') : kindOf(c) === 'czas' ? 'ewidencja czasu (Czas pracy)' : 'dokument kosztowy'; }
  function timeRows() { return (budget().time || []).map(function (t) { return { who: t.who, fn: t.fn, h: t.hours, rate: t.rate, sum: t.hours * t.rate }; }); }
  // plan versus actual: the baseline is the frozen offer, the forecast scales the cost to date by the progress of the scope
  function numbers(b) {
    var plan = b.baseline, inv = invoices(b), m = RB.money(b.project), sum = function (f) { return inv.filter(f).reduce(function (a, i) { return a + i.amount; }, 0); };
    // issued and paid come from Rozliczenia with their corrections, so R01 and P34 cannot say another sum; the plan stays what the offer said
    var out = { plan: plan, costPlan: plan.cost !== null, next: inv.filter(function (i) { return !i.sale; })[0] || null, invoiced: m.invoiced, paid: m.paid, scheduled: b.invoices.reduce(function (a, r) { return a + r[3]; }, 0), left: sum(function (i) { return !i.sale; }) };
    if (!out.costPlan) return out;
    var atProgress = Math.round(plan.cost * b.progress), forecast = Math.round(b.spent / b.progress);
    return Object.assign(out, { planMargin: plan.revenue - plan.cost, planPct: (plan.revenue - plan.cost) / plan.revenue * 100, atProgress: atProgress, over: b.spent - atProgress, forecast: forecast, fMargin: plan.revenue - forecast, fPct: (plan.revenue - forecast) / plan.revenue * 100 });
  }
  // no = the number of an issued invoice, slot = its place in the plan, sale = the record of Rozliczenia
  // amount = what it is worth now, plan = what the offer said; an invoice issued outside the plan stands at the end
  function invoices(b) {
    var l = b.invoices.map(function (r, i) { var s = r[7] && RB.sale(r[7]); return { i: i, no: r[0], date: r[1], what: r[2], amount: s ? RB.realNet(s) : r[3], plan: r[3], state: r[4], sale: r[7] || '', slot: b.project + ':' + i }; });
    return l.concat(RB.M.sales.filter(function (s) { return s.project === b.project && !s.fix && (s.slot || '').indexOf(b.project + ':') !== 0; }).map(function (s, k) { return { i: l.length + k, no: s.no, date: s.issued, what: s.lines[0].what, amount: RB.realNet(s), plan: null, state: RB.saleState(s), sale: s.id, slot: '' }; }));
  }
  function changed(x) { return x.plan !== null && x.plan !== x.amount ? '<small class="p33-was">w planie ' + money(x.plan) + ', po korekcie</small>' : ''; }
  function schedule(b) {
    var inv = invoices(b).filter(function (x) { return x.slot; }); if (b.handed) return inv.map(function (x) { var a = (RB.M.done || {})[x.slot], m = (D.plan(b.project) || { milestones: [] }).milestones.filter(function (y) { return y.title === x.what; })[0]; return { ms: { id: m ? m.id : '', title: x.what, date: b.invoices[x.i][6] || x.date, state: x.sale || a ? 'odebrany' : 'planowany', done: !!(x.sale || a) }, inv: x }; });
    var ct = D.contract(project().contract), ms = ct && ct.implementation ? ct.implementation.milestones : [];
    return ms.map(function (id, i) { var m = D.deployment.milestones.filter(function (y) { return y.id === id; })[0]; return { ms: m && Object.assign({}, m, { done: m.state === 'dotrzymany' }), inv: inv[i] || null }; }).filter(function (x) { return x.ms; });
  }
  // the project manager confirms the acceptance; finance sees it, but does not answer for the client
  function canAccept(x) { return x && x.state === 'zaplanowana' && project().pm === D.me; }

  // =============================================================================
  // Toolbar
  // =============================================================================
  function toolbar() {
    var p = project(), b = budget(), off = !appOn();
    if (p.modules.indexOf('finanse') < 0 || !b) { bar.innerHTML = '<span class="pj-toolbar-title">Finanse</span><span class="pj-toolbar-meta">' + (p.modules.indexOf('finanse') < 0 ? 'moduł wyłączony w projekcie ' + esc(p.name) : 'brak budżetu bazowego w projekcie ' + esc(p.name)) + '</span>'; return; }
    var tip = 'Wymaga aplikacji Rozliczenia';
    bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok">' + VIEWS.map(function (v) { if (!sees() && v[0] === 'faktury') return ''; return '<button type="button" data-p33-view="' + v[0] + '"' + (view === v[0] && !off ? ' class="active"' : '') + (off ? ' aria-disabled="true" data-tip="' + tip + '"' : '') + '>' + icon(v[2]) + '<span class="p33-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>' +
      (sees() ? '<span class="pj-toolbar-meta p33-meta">' + icon('lock', 'icon-sm') + 'budżet bazowy: ' + esc(b.baseline.from) + '</span>' : '') + '<span class="pj-toolbar-spacer"></span>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-p33-export' + (off ? ' aria-disabled="true" data-tip="' + tip + '"' : '') + '>' + icon('download') + '<span class="pj-btn-text">Zestawienie</span></button>' +
      '<button class="btn btn-sm' + (off ? ' btn-ghost' : '') + '" type="button" data-p33-app' + (off ? ' aria-disabled="true" data-tip="' + tip + '"' : '') + '>' + icon('external') + '<span class="pj-btn-text">Otwórz w Rozliczeniach</span></button>';
  }

  // =============================================================================
  // Views
  // =============================================================================
  function render() {
    var p = project(), b = budget();
    toolbar();
    if (p.modules.indexOf('finanse') < 0) {
      body.innerHTML = '<div class="pj-empty">' + icon('wallet') + '<b>Moduł Finanse jest wyłączony</b><span>Projekt ' + esc(p.fullName) + ' nie pokazuje danych Rozliczeń. ' + (D.project('wd') ? 'Finanse pokazujemy w zestawie na podprojekcie Realizacja - wdrożenie DCIM.' : '') + '</span><div class="pj-actions"><a class="btn btn-sm" href="p33-finanse.html?projekt=wd" data-same-tab>' + icon('wallet') + 'Realizacja - wdrożenie DCIM</a><a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>';
      return;
    }
    if (!b) { body.innerHTML = '<div class="pj-empty">' + icon('wallet') + '<b>Brak budżetu bazowego</b><span>Budżet powstaje, gdy projekt dostaje przyjętą ofertę w przekazaniu ze sprzedaży. Faktury i koszty projektu bez budżetu są w Rozliczeniach.</span><div class="pj-actions"><a class="btn btn-sm" href="' + bill('widok=projekty') + '">' + icon('external') + 'Rozliczenia</a></div></div>'; return; }
    if (!appOn()) { body.innerHTML = dimmedHtml(); return; }
    var n = numbers(b); if (!sees() && view === 'faktury') view = 'przeglad';
    var was = body.querySelector('.p33-scroll'), top = was ? was.scrollTop : 0;
    body.innerHTML = '<div class="p33-scroll"><div class="p33-page">' + (view === 'koszty' ? costsHtml(b, n) : view === 'faktury' ? invoicesHtml(b, n) : overviewHtml(b, n)) + '</div></div>';
    body.querySelector('.p33-scroll').scrollTop = top;
    PJ.hydrate(body);
    markScene();
  }
  function kpi(cls, ic, l, v, sub, tip) { return '<div class="pj-kpi' + cls + '"' + (tip ? ' data-tip="' + tip + '"' : '') + '><span class="pj-kpi-label">' + icon(ic) + l + '</span><span class="pj-kpi-value">' + v + '</span><span class="pj-kpi-sub">' + sub + '</span></div>'; }
  function kpis(b, n) {
    var zl = function (v) { return F.int(v) + ' <small>zł</small>'; };
    return '<div class="pj-kpis p33-kpis">' + kpi('', 'lock', 'Budżet bazowy', zl(n.plan.revenue), n.costPlan ? 'przychód z zamrożonej oferty' : esc(b.baseline.from)) +
      (n.costPlan ? kpi(n.over > 0 ? ' is-warn' : '', 'receipt', 'Koszty do dziś', zl(b.spent), Math.round(b.progress * 100) + '% zakresu · plan na ten etap ' + money(n.atProgress), 'Godziny z Czasu pracy (zatwierdzone) wycenione stawką, plus koszty z Rozliczeń') +
        kpi(n.fPct < n.planPct ? ' is-warn' : ' is-ok', 'trending-up', 'Marża: plan → prognoza', '<small>' + pct(n.planPct) + ' → </small>' + pct(n.fPct), money(n.fMargin) + ' zamiast ' + money(n.planMargin))
        : kpi('', 'receipt', 'Koszty do dziś', zl(b.spent), b.costs.length ? 'z Rozliczeń i Czasu pracy' : 'jeszcze nic nie zaksięgowano')) +
      kpi('', 'file-text', 'Zafakturowano', zl(n.invoiced), 'z ' + money(n.scheduled) + ' w planie') +
      (n.costPlan ? '' : kpi('', 'calendar', 'Następna faktura', n.next ? zl(n.next.amount) : '-', n.next ? esc(n.next.what) + ', ' + F.date(n.next.date) : 'wszystko wystawione')) + '</div>';
  }
  function bar2(label, v, max, cls, sub) { return '<div class="p33-bar"><span class="p33-bar-l">' + esc(label) + '</span><span class="p33-bar-track"><i class="' + (cls || '') + '" style="--p:' + Math.min(1, v / max).toFixed(4) + '"></i></span><span class="p33-bar-v">' + money(v) + (sub ? '<small>' + sub + '</small>' : '') + '</span></div>'; }
  function overviewHtml(b, n) {
    if (!sees()) return '<div class="pj-kpis p33-kpis">' + kpi('', 'receipt', 'Koszty do dziś', F.int(b.spent) + ' <small>zł</small>', b.costs.length ? 'z Rozliczeń i Czasu pracy' : 'jeszcze nic nie zaksięgowano') + kpi('', 'milestone', 'Najbliższy etap', n.next ? F.date(n.next.date) : '-', n.next ? esc(n.next.what) : 'wszystkie odebrane') + '</div>' + scheduleHtml(b) + (b.costs.length ? costTable(b, n) : '');
    if (!n.costPlan) return kpis(b, n) + scheduleHtml(b) + (b.costs.length ? costTable(b, n) : '');
    var max = Math.max(n.forecast, n.plan.cost, n.plan.revenue);
    var byKind = {};
    b.costs.forEach(function (c) { byKind[c[0]] = c[2]; });
    var colors = ['var(--info)', 'var(--accent-2)', 'var(--warning)', 'var(--text-3)'];
    return kpis(b, n) +
      '<div class="p33-grid"><section class="p33-card"><header>' + icon('chart') + '<b>Plan kontra wykonanie</b><span class="pj-spacer"></span><span class="pj-muted p33-small">postęp zakresu ' + Math.round(b.progress * 100) + '%</span></header>' +
      '<div class="p33-bars">' + bar2('Przychód (plan)', n.plan.revenue, max, 'is-rev') + bar2('Koszt planowany', n.plan.cost, max, 'is-plan') + bar2('Plan na ' + Math.round(b.progress * 100) + '% zakresu', n.atProgress, max, 'is-plan is-soft') +
      bar2('Koszt do dziś', b.spent, max, n.over > 0 ? 'is-warn' : 'is-ok', n.over > 0 ? '+' + money(n.over) + ' (' + pct(n.over / n.atProgress * 100) + ')' : '') + bar2('Prognoza kosztu', n.forecast, max, 'is-fc', '+' + money(n.forecast - n.plan.cost) + ' do planu') + '</div>' +
      '<div class="pj-muted p33-small p33-why">' + icon('info') + 'Prognoza = koszt do dziś podzielony przez postęp zakresu. Migracja danych jest opóźniona o ' + D.deployment.delay.days + ' dni rob. (' + esc(D.deployment.delay.cause) + ').</div></section>' +
      '<section class="p33-card"><header>' + icon('lock') + '<b>Budżet bazowy</b><span class="pj-spacer"></span><span class="st muted">zamrożony</span></header>' +
      '<dl class="pj-props"><dt>Źródło</dt><dd>' + esc(b.baseline.from) + '</dd><dt>Przychód</dt><dd>' + money(n.plan.revenue) + '</dd><dt>Koszt</dt><dd>' + money(n.plan.cost) + '</dd><dt>Marża</dt><dd>' + money(n.planMargin) + ' · ' + pct(n.planPct) + '</dd><dt>Umowa</dt><dd><span class="pj-link" data-peek="contract:' + esc(project().contract) + '" tabindex="0">' + esc(project().contract) + '</span> · część wdrożeniowa</dd></dl>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p33-offer>' + icon('external') + 'Oferta w Sprzedaży</button></div>' +
      '<div class="p33-kinds"><div class="pj-sec-title">' + icon('receipt') + 'Koszty według pozycji</div><div class="p33-stack">' + b.costs.map(function (c, i) { return '<i style="flex:' + c[2] + ';background:' + colors[i % colors.length] + '" data-tip="' + esc(c[0] + ': ' + money(c[2])) + '"></i>'; }).join('') + '</div>' +
      '<div class="p33-legend">' + b.costs.map(function (c, i) { return '<span><i style="background:' + colors[i % colors.length] + '"></i>' + esc(c[0].replace(/ \(.*\)$/, '')) + ' <b>' + money(c[2]) + '</b></span>'; }).join('') + '</div></div></section></div>' +
      scheduleHtml(b);
  }
  function scheduleHtml(b) {
    var rows = schedule(b);
    return '<section class="p33-card"><header>' + icon('calendar') + '<b>' + (sees() ? 'Harmonogram faktur' : 'Etapy') + '</b><span class="pj-spacer"></span><span class="pj-muted p33-small">' + (b.handed ? 'etapy z przyjętej oferty' : 'kamienie odbioru części wdrożeniowej ' + esc(project().contract)) + '</span></header><ol class="p33-sched">' + rows.map(function (r) {
      var ms = r.ms, inv = r.inv;
      return '<li class="p33-step' + (ms.done ? ' is-done' : '') + '"><span class="p33-step-dot">' + icon(ms.done ? 'check' : 'milestone') + '</span><div class="p33-step-b"><span class="p33-step-t"' + (ms.id ? ' data-peek="milestone:' + ms.id + '"' : '') + '>' + esc(ms.title) + '</span><span class="pj-muted">' + F.date(ms.date) + ' · ' + esc(ms.state) + '</span>' +
        (inv && (sees() || inv.state !== 'zaplanowana') ? '<button class="p33-inv" type="button" data-p33-inv="' + inv.i + '">' + (sees() ? '<b>' + money(inv.amount) + '</b>' + changed(inv) : '') + (inv.no ? '<span>' + esc(inv.no) + ' · ' + F.date(inv.date) + '</span>' : '') + st(inv.state) + '</button>' : '') + (canAccept(inv) && rows.filter(function (x) { return canAccept(x.inv); })[0] === r ? '<button class="btn btn-sm" type="button" data-p33-accept="' + inv.i + '">' + icon('check') + 'Potwierdź odbiór</button>' : '') + '</div></li>';
    }).join('') + '</ol></section>';
  }
  function costTable(b, n) {
    var rows = b.costs.map(function (c, i) {
      var k = KIND[kindOf(c)];
      return '<tr class="p33-row' + (activeKey === 'c' + i ? ' is-active' : '') + '" data-p33-cost="' + i + '" tabindex="0"><td><span class="cell-2"><span class="cell-title">' + esc(c[0]) + '</span><span class="cell-sub">' + esc(docOf(c)) + '</span></span></td><td>' + PJ.st(k[2], k[1], k[0]) + '</td><td class="is-num"><b>' + money(c[2]) + '</b></td><td class="is-num">' + pct(c[2] / b.spent * 100) + '</td>' +
        '<td class="is-act"><button class="pj-icon-btn is-sm" type="button" data-menu="p33-cost" data-ref="' + i + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></td></tr>';
    }).join('');
    if (!rows) return '<div class="pj-empty">' + icon('receipt') + '<b>Projekt nie ma jeszcze kosztów</b><span>Pojawią się tu godziny z Czasu pracy i faktury rozdzielone na ten projekt w Rozliczeniach.</span></div>';
    return '<section class="p33-card"><header>' + icon('receipt') + '<b>Koszty rozksięgowane na projekt</b><span class="pj-spacer"></span><span class="pj-muted p33-small">obiekt rozliczenia: ' + esc(project().fullName) + '</span></header>' +
      '<table class="pj-matrix p33-table"><thead><tr><th>Pozycja</th><th>Rodzaj</th><th class="is-num">Kwota</th><th class="is-num">Udział</th><th></th></tr></thead><tbody>' + rows + '</tbody>' +
      '<tfoot><tr><td>Razem do dziś</td><td></td><td class="is-num"><b>' + money(b.spent) + '</b></td><td class="is-num">100%</td><td></td></tr></tfoot></table>' +
      (n.costPlan && sees() ? '<div class="pj-muted p33-small p33-why">' + icon('info') + 'Plan kosztów z oferty: ' + money(n.plan.cost) + '; na ' + Math.round(b.progress * 100) + '% zakresu wypada ' + money(n.atProgress) + ', wykonanie ' + money(b.spent) + '.</div>' : '') + '</section>';
  }
  function costsHtml(b, n) {
    var t = timeRows(), tSum = t.reduce(function (a, r) { return a + r.sum; }, 0), tH = t.reduce(function (a, r) { return a + r.h; }, 0);
    return costTable(b, n) + (!t.length ? '' :
      '<section class="p33-card"><header>' + icon('timer') + '<b>Czas pracy wyceniony stawką</b><span class="pj-spacer"></span><a class="pj-link p33-small" href="p24-czas.html?projekt=' + project().id + '">Ewidencja w Czasie pracy</a></header>' +
      '<table class="pj-matrix p33-table"><thead><tr><th>Osoba</th><th>Funkcja</th><th class="is-num">Godziny</th><th class="is-num">Stawka wewnętrzna</th><th class="is-num">Kwota</th></tr></thead><tbody>' + t.map(function (r) {
        return '<tr><td>' + PJ.who(r.who) + '</td><td class="pj-muted">' + esc(r.fn) + '</td><td class="is-num">' + r.h + ' h</td><td class="is-num">' + money(r.rate) + '/h</td><td class="is-num"><b>' + money(r.sum) + '</b></td></tr>';
      }).join('') + '</tbody><tfoot><tr><td>Razem</td><td></td><td class="is-num">' + tH + ' h</td><td></td><td class="is-num"><b>' + money(tSum) + '</b></td></tr></tfoot></table>' +
      '<div class="pj-muted p33-small p33-why">' + icon('lock') + 'Stawki wewnętrzne widzą funkcje z dostępem do finansów; czas pochodzi z zatwierdzonych tygodni, bez porównywania osób.</div></section>');
  }
  function invoicesHtml(b, n) {
    var inv = invoices(b);
    return '<div class="p33-mini"><div><span class="pj-kpi-label">W harmonogramie</span><b>' + money(n.scheduled) + '</b></div><div><span class="pj-kpi-label">Zafakturowano</span><b>' + money(n.invoiced) + '</b></div><div><span class="pj-kpi-label">Zapłacono</span><b>' + money(n.paid) + '</b></div><div><span class="pj-kpi-label">Do zafakturowania</span><b>' + money(n.left) + '</b></div></div>' +
      '<section class="p33-card"><header>' + icon('file-text') + '<b>Faktury sprzedaży</b><span class="pj-spacer"></span><span class="pj-muted p33-small">z Rozliczeń, według kamieni odbioru</span></header>' +
      '<table class="pj-matrix p33-table"><thead><tr><th>Za co</th><th>Numer</th><th>Data</th><th class="is-num">Kwota netto</th><th>Stan</th><th></th></tr></thead><tbody>' + inv.map(function (r) {
        return '<tr class="p33-row' + (activeKey === 'i' + r.i ? ' is-active' : '') + '" data-p33-inv="' + r.i + '" tabindex="0"><td>' + esc(r.what) + '</td><td class="pj-key">' + (esc(r.no) || '<span class="pj-muted">jeszcze nie</span>') + '</td><td>' + F.date(r.date) + '</td><td class="is-num"><b>' + money(r.amount) + '</b>' + changed(r) + '</td><td>' + st(r.state) + '</td>' +
          '<td class="is-act"><button class="pj-icon-btn is-sm" type="button" data-menu="p33-inv" data-ref="' + r.i + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></td></tr>';
      }).join('') + '</tbody></table></section>' + scheduleHtml(b);
  }
  // no Rozliczenia: the module keeps its place, dimmed, with the reason and the way out; no numbers of a missing application
  function dimmedHtml() {
    var sk = '<div class="p33-skel"><div class="p33-skel-row">' + [1, 2, 3, 4].map(function () { return '<i class="p33-skel-kpi"></i>'; }).join('') + '</div><div class="p33-skel-row"><i class="p33-skel-card"></i><i class="p33-skel-card"></i></div><i class="p33-skel-wide"></i></div>';
    return '<div class="p33-dim"><div class="p33-dim-bg" aria-hidden="true">' + sk + '</div><div class="p33-dim-box pj-float"><span class="p33-dim-ico">' + icon('lock') + '</span><b>Wymaga aplikacji Rozliczenia</b>' +
      '<p>Finanse pokazują koszty, faktury i czas wyceniony stawką z aplikacji Rozliczenia. W tej organizacji aplikacja nie jest zainstalowana, więc moduł jest przygaszony. Budżet bazowy (' + esc(budget().baseline.from) + ') zostaje w Sprzedaży, a czas pracy w module Czas pracy.</p>' +
      '<div class="pj-actions"><button class="btn btn-sm btn-primary" type="button" data-p33-ask>' + icon('send') + 'Poproś administratora o Rozliczenia</button><a class="btn btn-sm" href="p24-czas.html?projekt=' + project().id + '">' + icon('timer') + 'Czas pracy</a><a class="btn btn-sm" href="p04-ustawienia.html?projekt=' + project().id + '">' + icon('settings') + 'Moduły projektu</a></div></div></div>';
  }

  // =============================================================================
  // Context panel: a cost line (the time line with its split) or an invoice
  // =============================================================================
  function costCtx(i) {
    var b = budget(), c = b.costs[i], k = KIND[kindOf(c)];
    activeKey = 'c' + i;
    mark();
    PJ.ctx({ type: 'Koszt (Rozliczenia)', icon: k[0], title: c[0], sub: PJ.st(k[2], k[1]) + '<span>' + money(c[2]) + '</span>', menu: function () { return costMenu(i); },
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        var out = '<dl class="pj-props"><dt>Kwota</dt><dd><b>' + money(c[2]) + '</b> · ' + pct(c[2] / b.spent * 100) + ' kosztów</dd><dt>Dokument</dt><dd>' + esc(docOf(c)) + '</dd><dt>Rozksięgowane na</dt><dd>' + esc(project().fullName) + ' (projekt)</dd><dt>Źródło</dt><dd>aplikacja Rozliczenia</dd></dl>';
        if (kindOf(c) === 'czas') out += '<section><div class="pj-sec-title">' + icon('timer') + 'Wycena stawką</div>' + timeRows().map(function (r) { return '<div class="pj-row p33-trow">' + PJ.avatar(r.who, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.person(r.who).name) + '</span><span class="cell-sub">' + esc(r.fn) + ' · ' + r.h + ' h × ' + money(r.rate) + '</span></span><b class="pj-num">' + money(r.sum) + '</b></div>'; }).join('') + '</section>';
        return out + '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p33-open="' + i + '">' + icon('external') + 'Otwórz w Rozliczeniach</button></div>';
      } }] });
  }
  function invCtx(i) {
    var b = budget(), r = invoices(b)[i], s = schedule(b).filter(function (x) { return x.inv && x.inv.i === i; })[0], ct = project().contract, co = ct && D.contract(ct) ? D.company(D.contract(ct).commercial.buyer) : D.company('company:' + project().clientId), acc = (RB.M.done || {})[r.slot];
    activeKey = 'i' + i;
    mark();
    PJ.ctx({ type: r.no ? 'Faktura sprzedaży (Rozliczenia)' : 'Planowana faktura', icon: 'file-text', key: r.no || undefined, title: r.what, sub: st(r.state) + (sees() ? '<span>' + money(r.amount) + '</span>' : ''), menu: function () { return invMenu(i); },
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        return '<dl class="pj-props">' + (r.no ? '<dt>Numer</dt><dd class="pj-key">' + esc(r.no) + '</dd>' : '') + '<dt>' + (r.no ? 'Wystawiona' : 'Data w planie') + '</dt><dd>' + F.date(r.date) + '</dd>' + (sees() ? '<dt>Kwota netto</dt><dd><b>' + money(r.amount) + '</b> ' + changed(r) + '</dd>' : '') + '<dt>Zamawiający</dt><dd>' + esc(co ? co.name : '') + '</dd>' + (ct ? '<dt>Umowa</dt><dd>' + esc(ct) + '</dd>' : '') + (acc ? '<dt>Odbiór</dt><dd>' + F.date(acc[0]) + ', ' + esc(D.person(acc[1]).name) + '</dd>' : '') + '</dl>' +
          (s && s.ms.id ? '<section><div class="pj-sec-title">' + icon('milestone') + 'Kamień odbioru</div>' + PJ.rowHtml('milestone:' + s.ms.id) + '</section>' : '') +
          '<div class="pj-actions">' + (canAccept(r) ? '<button class="btn btn-sm btn-primary" type="button" data-p33-accept="' + i + '">' + icon('check') + 'Potwierdź odbiór</button>' : '') + (r.sale && !sees() ? '' : '<button class="btn btn-sm" type="button" data-p33-openinv="' + i + '">' + icon('external') + 'Otwórz w Rozliczeniach</button>') + '</div>';
      } }] });
  }
  function accept(i) {
    var r = invoices(budget())[i];
    PJ.window({ title: 'Etap odebrany', icon: 'milestone', size: 'sm', body: '<p>' + esc(r.what) + (sees() ? ', ' + money(r.amount) + ' netto' : '') + '. Księgowość dostanie fakturę do wystawienia.</p>', foot: '<span class="pj-spacer"></span><button class="btn btn-secondary" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>Potwierdź odbiór</button>',
      onOpen: function (el) { el.querySelector('[data-ok]').addEventListener('click', function () { el.querySelector('[data-window-close]').click(); RB.accept(r.slot, true, D.me); redraw(i); toast('Odbiór potwierdzony. Faktura czeka w księgowości.', { undo: function () { RB.accept(r.slot, false); redraw(i); } }); }); } });
  }
  function redraw(i) { var on = activeKey === 'i' + i; render(); if (on) invCtx(i); }
  function openCost(i) { var c = budget().costs[i]; location.href = c[3] ? bill('koszt=' + c[3]) : kindOf(c) === 'czas' ? 'p24-czas.html?projekt=' + project().id : bill('widok=projekty&projekt=' + project().id); }
  function openInv(i) { var r = invoices(budget())[i]; location.href = bill(r.sale ? 'faktura=' + r.sale : 'plan=' + r.slot); }
  function mark() { body.querySelectorAll('.p33-row').forEach(function (r) { var k = r.hasAttribute('data-p33-cost') ? 'c' + r.getAttribute('data-p33-cost') : 'i' + r.getAttribute('data-p33-inv'); r.classList.toggle('is-active', k === activeKey); }); }

  // =============================================================================
  // Actions of Rozliczenia, menus, events
  // =============================================================================
  function costMenu(i) {
    var c = budget().costs[i];
    return [{ label: 'Pokaż w panelu', icon: 'panel-right', run: function () { costCtx(i); } }, { label: kindOf(c) === 'czas' ? 'Ewidencja w Czasie pracy' : 'Otwórz w Rozliczeniach', icon: kindOf(c) === 'czas' ? 'timer' : 'external', run: function () { openCost(i); } }];
  }
  function invMenu(i) {
    var r = invoices(budget())[i];
    return [{ label: 'Pokaż w panelu', icon: 'panel-right', run: function () { invCtx(i); } }, r.sale && !sees() ? null : { label: 'Otwórz w Rozliczeniach', icon: 'external', run: function () { openInv(i); } },
      r.no ? { label: 'Kopiuj numer', icon: 'copy', run: function () { PJ.copy(r.no, 'Numer faktury skopiowany'); } } : canAccept(r) ? { label: 'Potwierdź odbiór…', icon: 'check', run: function () { accept(i); } } : null].filter(Boolean);
  }
  PJ.registerMenu('p33-cost', function (a, ref) { return costMenu(+ref); });
  PJ.registerMenu('p33-inv', function (a, ref) { return invMenu(+ref); });
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p33-view]'))) { view = n.getAttribute('data-p33-view'); activeKey = null; render(); return; }
    if ((n = t.closest('[data-p33-app]'))) { location.href = bill('widok=projekty&projekt=' + project().id); return; }
    if ((n = t.closest('[data-p33-open]'))) { openCost(+n.getAttribute('data-p33-open')); return; }
    if ((n = t.closest('[data-p33-openinv]'))) { openInv(+n.getAttribute('data-p33-openinv')); return; }
    if ((n = t.closest('[data-p33-accept]'))) { accept(+n.getAttribute('data-p33-accept')); return; }
    if ((n = t.closest('[data-p33-export]'))) { toast('Zestawienie finansów ' + project().fullName + ' (PDF i CSV) przygotowane do pobrania', { icon: 'download' }); return; }
    if ((n = t.closest('[data-p33-offer]'))) { var bd = D.deals.filter(function (d) { return d.project === project().id; })[0]; if (bd) { location.href = 'p37-szansa.html?szansa=' + bd.id; return; } toast('Sprzedaż: oferta zamrożona jako budżet bazowy (' + budget().baseline.from + ')', { tone: 'info', icon: 'external' }); return; }
    if ((n = t.closest('[data-p33-ask]'))) { toast('Prośba o aplikację Rozliczenia wysłana do administratorów organizacji (Skrzynka)', { icon: 'send', undo: function () {} }); return; }
    if (t.closest('[data-menu], .pj-link, a')) return;
    if ((n = t.closest('[data-p33-cost]'))) { costCtx(+n.getAttribute('data-p33-cost')); return; }
    if ((n = t.closest('[data-p33-inv]'))) { invCtx(+n.getAttribute('data-p33-inv')); }
  });
  body.addEventListener('keydown', function (e) {
    var r = e.target.closest && e.target.closest('.p33-row');
    if (!r || e.target !== r || (e.key !== 'Enter' && e.key !== ' ')) return;
    e.preventDefault();
    if (r.hasAttribute('data-p33-cost')) costCtx(+r.getAttribute('data-p33-cost')); else invCtx(+r.getAttribute('data-p33-inv'));
  });
  PJ.on('ctx', function (v) { if (!v) { activeKey = null; mark(); } });
  function markScene() {
    var s = sc.scene === 'bez-rozliczen' ? 'bez-rozliczen' : view === 'koszty' ? 'koszty' : view === 'faktury' ? 'faktury' : 'domyslna';
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === s); });
  }

  RB.onOther(render);
  render();
  markScene();
})();
