// ===== File: p15.js - P15 SLA: dashboard of all client tickets, ticket EC-118 in a tab, the November SLA report, registration and closing of tickets =====
// Scenes: domyslna (dashboard), zgloszenie (EC-118), raport (report to approve), nowe (the coordinator RK registers a ticket from an
// e-mail of Tomasz Grabowski: draft from the message, reporter from the persons of the company on the contract (Kontakty), P1-P4
// from the impact x urgency matrix, the clock starts at acceptance, the e-mail is saved as an activity), zamknij (EC-116: reason and
// client acceptance, also silent acceptance after the days of the procedure; a ticket is never deleted, it can be reopened).
// Numbers come from PJ_DATA (tickets, facts, slaReport, plans, contracts). The client has no TentaFlow account: updates go by e-mail,
// the report as PDF. The diagram is the shared viewer of pj.js (PJ.diagramView).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var body = doc.querySelector('[data-p15="body"]'), tool = doc.querySelector('[data-p15="tool"]');
  var CHANNEL = { email: 'e-mail', telefon: 'telefon', monitoring: 'monitoring' };
  var dashRender = null, countsLive = false;
  // Module "Umowa i SLA" of a client project (?projekt=ec|wm|sw|...): only the tickets of that project, a parent with its
  // subprojects ("z podprojektami"). Without the parameter this is the SLA dashboard of the organisation (all clients).
  var scopeP = sc.param('projekt') ? D.project(sc.param('projekt')) : null;
  if (scopeP && scopeP.type === 'produkt') scopeP = null;
  if (scopeP && PJ.project().id !== scopeP.id) PJ.setProject(scopeP.id);
  // A client parent (template klient) has no SLA module: the screen says where the module lives instead of showing another project's tickets
  var noModule = !!scopeP && scopeP.modules.indexOf('sla') < 0;
  if (scopeP) PJ.setNav(noModule ? 'mod:none' : 'mod:sla');
  var withChildren = !!(scopeP && scopeP.children.length);
  var TICKETS = scopeP ? D.ticketsOf(scopeP.id, true) : D.tickets;
  function openList() { return TICKETS.filter(function (t) { return !t.__closed; }); }
  function countOf(risk) { return openList().filter(function (t) { return !risk || t.risk === risk; }).length; }
  var GROUPS = [
    ['zagrozone', 'Zagrożone', 'warn', 'sla.atRisk', 'najbliższy termin u góry'],
    ['przekroczone', 'Przekroczone', 'bad', 'sla.breached', 'eskalacja wysłana e-mailem'],
    ['pauza', 'W pauzie', 'muted', 'sla.paused', 'z powodem i stroną pauzy'],
    ['ok', 'W terminie', 'ok', 'sla.ok', '']
  ];
  function clockShort(def) {
    if (!def) return '<span class="pj-muted">-</span>';
    var c = D.time.clock(def);
    var txt = c.status === 'na' ? 'nie dotyczy' : c.status === 'met' ? 'dotrzymane' : c.status === 'pause' ? 'pauza' : c.status === 'bad' && c.overdue !== undefined ? '+' + F.dur(c.overdue, '24/7') : F.dur(c.left, c.cal);
    return '<span class="p15-ck">' + PJ.clock(def, { textless: true }) + '<span class="p15-ct is-' + c.status + '">' + esc(txt) + '</span></span>';
  }
  function nextDue(t) {
    var list = ['reaction', 'workaround', 'resolve'].map(function (k) { return t.clocks[k]; }).filter(function (c) { return c && !c.na && !c.met && c.due; });
    return list.length ? list.map(function (c) { return c.due; }).sort()[0] : '9999';
  }
  function emailWindow(o) {
    var w = PJ.window({ title: o.title, icon: 'mail', size: 'lg', body: '<div class="pj-form p15-mail"><label>Do</label><div class="p15-mail-to">' + o.to.map(function (x) { return '<span class="pj-label">' + esc(x) + '</span>'; }).join('') + '</div>' +
      '<label>Temat</label><input class="input" name="subject" value="' + esc(o.subject) + '"><label>Treść</label><textarea class="textarea" name="text" rows="9">' + esc(o.text) + '</textarea>' +
      (o.attach ? '<label>Załącznik</label><div><span class="pj-label">' + icon('file-pdf', 'icon-sm') + ' ' + esc(o.attach) + '</span></div>' : '') +
      '<span class="pj-form-hint">Klient nie ma konta w TentaFlow: wiadomość idzie z adresu serwisowego i trafia do historii zgłoszenia.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p15="send">' + icon('send') + 'Wyślij</button>',
      onOpen: function (bd) { bd.querySelector('[data-p15="send"]').addEventListener('click', function () { w.close(); PJ.toast(o.done, { undo: function () {} }); if (o.after) o.after(); }); } });
  }

  // =============================================================================
  // Dashboard
  // =============================================================================
  function dashboard() {
    var state = { group: null, f: {}, q: '' }, closedOpen = PJ.ui.get('closedOpen', false);
    tool.innerHTML = '<div class="pj-fchips" data-p15="chips" aria-label="Filtry"></div>' +
      '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p15="search" placeholder="Szukaj zgłoszenia" aria-label="Szukaj zgłoszenia" autocomplete="off" spellcheck="false"></label>' +
      '<span class="pj-toolbar-spacer"></span><span class="pj-toolbar-meta">stan na 03.12 10:30</span>' +
      '<button class="btn btn-primary" type="button" data-cmd="new.ticket">' + icon('plus') + '<span class="pj-btn-text">Zarejestruj zgłoszenie</span></button>';
    if (scopeP) PJ.slaViews(tool, 'zgloszenia');
    var f = D.facts.sla, r = D.slaReport;
    body.innerHTML = '<div class="p15"><div class="p15-top"><div class="pj-kpis p15-kpis">' + GROUPS.map(function (g) {
      return '<button class="pj-kpi is-' + (g[2] === 'muted' ? 'mute' : g[2]) + '" type="button" data-group="' + g[0] + '" aria-pressed="false"><span class="pj-kpi-label">' + PJ.st(g[2], g[1]) + '</span><span class="pj-kpi-value"' + (scopeP ? '' : ' data-bind="' + g[3] + '"') + ' data-count>' + countOf(g[0]) + '</span><span class="pj-kpi-sub">' + esc(g[4] || 'wszystkie cele w terminie') + '</span></button>';
    }).join('') + '<button class="pj-kpi p15-kpi-all" type="button" data-group="" aria-pressed="true"><span class="pj-kpi-label">' + icon('briefcase') + 'Otwarte razem</span><span class="pj-kpi-value"' + (scopeP ? '' : ' data-bind="sla.open"') + ' data-count>' + TICKETS.length + '</span><span class="pj-kpi-sub">' + (scopeP ? esc(scopeP.fullName) + (withChildren ? ' z podprojektami' : '') : '3 klientów') + ' · ' + TICKETS.filter(function (t) { return t.isNew; }).length + ' nowe do kwalifikacji</span></button></div>' +
      (scopeP && scopeP.clientId !== r.client ? '</div>' : '<a class="p15-report-hint" href="p15-sla.html?scene=raport">' + icon('file-text') + '<span><b>Raport SLA Energetyka za ' + esc(r.month) + '</b> czeka na zatwierdzenie: <b class="p15-bad" data-bind="report.pct">' + r.pct + '</b> zgłoszeń P1-P2 w terminie przy celu ' + r.target + ', kredyt <span data-bind="report.credit">' + r.credit + '</span>.</span>' + icon('arrow-r') + '</a></div>') +
      '<div class="p15-list" role="list" data-p15="list"></div></div>';
    var list = body.querySelector('[data-p15="list"]');
    function rowHtml(t) {
      var c = t.clocks, cl = D.client(t.client), pz = c.resolve && c.resolve.paused;
      var sub = esc(cl.short) + ' · ' + esc(CHANNEL[t.channel] || t.channel) + (pz ? ' · <span class="p15-pause">' + icon('pause', 'icon-sm') + esc(pz.reason) + ' (strona: ' + esc(pz.side) + ')</span>' : '') + (t.isNew ? ' · <span class="p15-new">nowe, ' + esc(t.pNote || '') + '</span>' : '') + (t.resolvedBy ? ' · rozwiązuje <span class="pj-key">' + t.resolvedBy + '</span>' : '') + (t.__silent ? ' · <span class="p15-new">zamknie się ' + F.dt(t.__silent.due) + ' (odbiór milczący)</span>' : '');
      return '<div class="p15-row" role="listitem button" tabindex="0" data-ticket="' + t.key + '" data-peek="ticket:' + t.key + '"><span class="p15-c-main">' + PJ.prio(t.p) + '<span class="cell-2"><span class="cell-title"><span class="pj-key">' + t.key + '</span> ' + esc(t.title) + '</span><span class="cell-sub">' + sub + '</span></span></span>' +
        '<span class="p15-c-ck">' + clockShort(c.reaction) + '</span><span class="p15-c-ck">' + clockShort(c.workaround) + '</span><span class="p15-c-ck">' + clockShort(c.resolve) + '</span>' +
        '<span class="p15-c-step">' + esc(PJ.stepLabel(t.proc, t.step)) + '</span><span class="p15-c-who">' + PJ.avatar(t.who, { size: 'sm' }) + '</span>' +
        '<span class="p15-c-more"><button class="pj-icon-btn is-sm" type="button" data-menu="p15-ticket" data-ref="ticket:' + t.key + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></span></div>';
    }
    function match(t) {
      if (state.group && t.risk !== state.group) return false;
      if (state.f.klient && t.client !== state.f.klient) return false;
      if (state.f.p && t.p !== state.f.p) return false;
      if (state.f.kanal && t.channel !== state.f.kanal) return false;
      var q = PJ.fold(state.q.trim());
      return !q || PJ.fold(t.key + ' ' + t.title + ' ' + D.client(t.client).short).indexOf(q) >= 0;
    }
    function render() {
      var active = list.querySelector('.p15-row.is-active'), act = active && active.getAttribute('data-ticket');
      var html = '<div class="p15-row p15-head" aria-hidden="true"><span class="p15-c-main">Zgłoszenie</span><span class="p15-c-ck">Reakcja</span><span class="p15-c-ck">Obejście</span><span class="p15-c-ck">Rozwiązanie</span><span class="p15-c-step">Krok</span><span class="p15-c-who">Kto</span><span class="p15-c-more"></span></div>', shown = 0;
      GROUPS.forEach(function (g) {
        var rows = openList().filter(function (t) { return t.risk === g[0]; }).filter(match).sort(function (a, b) { return nextDue(a) < nextDue(b) ? -1 : 1; });
        if (!rows.length) return;
        shown += rows.length;
        html += '<div class="p15-group" role="presentation">' + PJ.st(g[2], g[1]) + '<span class="p15-group-n">' + rows.length + '</span><span class="pj-muted">' + esc(g[4]) + '</span></div>' + rows.map(rowHtml).join('');
      });
      // closed in the last 7 days: no clocks any more, reopening instead of deleting (a ticket is SLA evidence)
      var closed = closedList().filter(function (c) { return (!scopeP || TICKETS.some(function (t) { return t.client === c.client; }) || c.client === scopeP.clientId) && (!state.f.klient || c.client === state.f.klient) && (!state.f.p || c.p === state.f.p) && (!state.group); });
      if (closed.length) html += '<button class="p15-group p15-closed-head" type="button" data-closed-toggle aria-expanded="' + closedOpen + '">' + icon('chevron-d') + PJ.st('muted', 'Zamknięte', 'check-circle') + '<span class="p15-group-n">' + closed.length + '</span><span class="pj-muted">ostatnie 7 dni · zgłoszenia nie usuwa się, można je otworzyć ponownie</span></button>' +
        (closedOpen ? closed.map(closedRowHtml).join('') : '');
      list.innerHTML = shown || closed.length ? html : '<div class="pj-empty">' + icon('gauge') + '<b>Nic nie pasuje do filtrów</b><span>Zmień filtry albo wyczyść wyszukiwanie.</span></div>';
      // the numbers of the groups follow closing and reopening (the first paint keeps the values bound to PJ_DATA)
      if (countsLive) {
        GROUPS.forEach(function (g) { var v = body.querySelector('[data-group="' + g[0] + '"] .pj-kpi-value'); if (v) v.textContent = countOf(g[0]); });
        // a closed ticket reopened from the list "Zamknięte" counts as open again
        var all = body.querySelector('[data-group=""] .pj-kpi-value'); if (all) all.textContent = openList().length + CLOSED.filter(function (c) { return c.__reopened; }).length;
      }
      if (act) { var n = list.querySelector('[data-ticket="' + act + '"]'); if (n) n.classList.add('is-active'); }
      body.querySelectorAll('[data-group]').forEach(function (b) { var on = (b.getAttribute('data-group') || null) === state.group; b.classList.toggle('is-on', on); b.setAttribute('aria-pressed', String(on)); });
      PJ.hydrate(list);
    }
    function open(n) {
      list.querySelectorAll('.p15-row.is-active').forEach(function (x) { x.classList.remove('is-active'); });
      n.classList.add('is-active');
      showTicket(n.getAttribute('data-ticket'));
    }
    list.addEventListener('click', function (e) {
      if (e.target.closest('[data-closed-toggle]')) { closedOpen = !closedOpen; PJ.ui.set('closedOpen', closedOpen); render(); return; }
      var ro = e.target.closest('[data-reopen]');
      if (ro) { reopenWindow(ro.getAttribute('data-reopen')); return; }
      if (e.target.closest('[data-menu]')) return;
      var cr = e.target.closest('.p15-crow');
      if (cr) { showClosed(cr.getAttribute('data-closed')); return; }
      var n = e.target.closest('.p15-row[data-ticket]'); if (n) open(n);
    });
    dashRender = render;
    list.addEventListener('keydown', function (e) {
      var n = e.target.closest && e.target.closest('.p15-row[data-ticket]');
      if (!n || e.target !== n) return;
      if (e.key === 'Enter') { e.preventDefault(); PJ.openTab({ ref: 'ticket:' + n.getAttribute('data-ticket') }); }
      else if (e.key === ' ') { e.preventDefault(); open(n); }
      else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        var all = Array.prototype.slice.call(list.querySelectorAll('.p15-row[data-ticket]')), i = all.indexOf(n) + (e.key === 'ArrowDown' ? 1 : -1);
        if (all[i]) { all[i].focus(); open(all[i]); }
      }
    });
    body.querySelector('.p15-kpis').addEventListener('click', function (e) { var b = e.target.closest('[data-group]'); if (!b) return; var g = b.getAttribute('data-group') || null; state.group = state.group === g ? null : g; render(); });
    doc.querySelector('[data-p15="search"]').addEventListener('input', function (e) { state.q = e.target.value; render(); });
    var cnt = function (fn) { return TICKETS.filter(fn).length; };
    PJ.filterChips(doc.querySelector('[data-p15="chips"]'), {
      name: 'sla', defs: [
        { key: 'klient', label: 'Klient', icon: 'building', pinned: true, options: D.clients.filter(function (c) { return !scopeP || c.id === scopeP.clientId; }).map(function (c) { return { v: c.id, label: c.short, count: cnt(function (t) { return t.client === c.id; }) }; }) },
        { key: 'p', label: 'Priorytet', icon: 'flag', pinned: true, options: ['P1', 'P2', 'P3', 'P4'].map(function (p) { return { v: p, label: p, count: cnt(function (t) { return t.p === p; }) }; }) },
        { key: 'kanal', label: 'Kanał', icon: 'mail', options: ['email', 'telefon', 'monitoring'].map(function (k) { return { v: k, label: CHANNEL[k], count: cnt(function (t) { return t.channel === k; }) }; }) }
      ],
      onChange: function (v) { state.f = v; render(); }
    });
    state.f = PJ.ui.get('filters', {}).sla || {};
    render();
  }

  // =============================================================================
  // EC-118 in a tab
  // =============================================================================
  function ticketScene() {
    var t = D.ticket('EC-118'), task = D.task(t.resolvedBy), cl = D.client(t.client), plan = D.plans[D.contract(cl.contract).plan];
    var tech = cl.contacts.filter(function (c) { return c.role === 'techniczny'; })[0];
    tool.innerHTML = '<a class="btn btn-ghost btn-sm" href="p15-sla.html">' + icon('arrow-l') + 'Pulpit SLA</a><span class="pj-toolbar-meta">' + esc(cl.name) + ' · <a class="pj-link" href="p14-umowy.html?umowa=' + esc(cl.contract) + '" data-tip="Umowa i plan SLA, z których liczą się zegary">' + esc(cl.contract) + ' · ' + esc(plan.name) + '</a> · kanał: ' + CHANNEL[t.channel] + '</span><span class="pj-toolbar-spacer"></span>' +
      '<button class="pj-icon-btn" type="button" data-menu="p15-ticket" data-ref="ticket:EC-118" aria-label="Więcej" data-tip="Więcej">' + icon('more') + '</button>' +
      '<button class="btn btn-primary" type="button" data-p15="update">' + icon('mail') + '<span class="pj-btn-text">Wyślij aktualizację e-mailem</span></button>';
    var c = t.clocks;
    function card(k, extra) {
      var def = c[k];
      return '<div class="p15-bigclock">' + '<span class="p15-bigclock-l">' + esc(def.label) + '</span>' + PJ.clock(def, { size: 'lg' }) + '<span class="p15-bigclock-sub">' + extra + '</span></div>';
    }
    body.innerHTML = '<div class="p15-t"><header class="p15-t-head"><div class="p15-t-kicker">' + PJ.prio(t.p) + '<span class="pj-key">' + t.key + '</span>' + PJ.st('warn', 'zagrożone') + '<span>' + esc(cl.short) + '</span><span class="pj-muted">zgłoszone ' + F.dt(t.reported) + ' · koordynator</span>' + PJ.who(t.coordinator, { size: 'sm' }) + '<span class="pj-muted">prowadzi</span>' + PJ.who(t.who, { size: 'sm' }) + '</div>' +
      '<h1>' + esc(t.title) + '</h1></header>' +
      '<div class="p15-t-top"><div class="p15-bigclocks">' +
      card('reaction', 'termin ' + F.dt(c.reaction.due) + '<br>w ' + esc(c.reaction.metIn) + ' · ' + esc(D.person(c.reaction.met.by).name)) +
      card('workaround', 'termin ' + F.dt(c.workaround.due) + '<br>' + esc(t.workaroundText)) +
      card('resolve', 'termin <b>' + F.dt(c.resolve.due) + '</b><br>zużyte ' + Math.round(D.time.clock(c.resolve).used * 100) + '% · pn-pt 8-18') + '</div>' +
      '<div class="pj-box is-warn p15-reco"><div class="pj-box-title">' + icon('alert') + 'Poprawka po terminie</div><div class="pj-box-text">' + esc(t.recommendation) + '. Pauza nie przysługuje: opóźnienie jest po naszej stronie.</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-window="poprawka">' + icon('rocket') + 'Zaplanuj poprawkę dla klienta</button><button class="btn btn-sm" type="button" data-p15="newdate">' + icon('mail') + 'Uzgodnij termin z klientem</button></div></div></div>' +
      '<section class="p15-axis-sec"><div class="pj-sec-title">' + icon('history') + 'Oś zdarzeń i zegar rozwiązania<span class="pj-spacer"></span><span class="p15-axis-legend"><i class="is-run"></i>zegar liczy (pn-pt 8-18)<i class="is-stop"></i>poza godzinami wsparcia: zegar stoi<i class="is-pause"></i>pauza klienta: brak w tym zgłoszeniu</span></div><div class="p15-axis" data-p15="axis"></div></section>' +
      '<div class="p15-t-grid"><section class="p15-fix"><div class="pj-sec-title">' + icon('link') + 'Rozwiązywane przez</div>' + PJ.rowHtml('task:' + task.key) +
      PJ.procHtml({ proc: task.proc, step: task.step, who: task.who, due: task.due, note: task.stepNote }) +
      '<table class="pj-matrix p15-bp"><thead><tr><th>Linia</th><th>Backport</th><th>Wydanie</th><th>U klienta</th></tr></thead><tbody>' +
      [['2.5', 'ok', 'scalone', '2.5.0', '15.12', 'test 2.5.0-rc.2'], ['2.4', 'info', 'w review · MR !481', '2.4.4', '10.12', 'produkcja 2.4.3'], ['2.3', 'muted', 'do zrobienia', '2.3.10', '11.12', '-']].map(function (r) {
        return '<tr><td class="pj-key">' + r[0] + '</td><td>' + PJ.st(r[1], r[2]) + '</td><td><button class="pj-link" type="button" data-entity="release:' + r[3] + '">' + r[3] + '</button> <span class="pj-muted">' + r[4] + '</span></td><td class="pj-muted">' + r[5] + '</td></tr>';
      }).join('') + '</tbody></table><div class="pj-panel-note">Energetyka ma na produkcji 2.4.3, więc poprawka dotrze w 2.4.4 (10.12), dwa dni po terminie rozwiązania.</div></section>' +
      '<section class="p15-proc"><div class="pj-sec-title">' + icon('workflow') + 'Procedura „Zgłoszenie klienta pod SLA” ' + esc(D.proc(t.proc).version) + '<span class="pj-spacer"></span><a class="pj-link" href="p13-procedury.html?scene=sla">Procedury</a></div><div class="p15-proc-dv" data-p15="dv"></div><div data-p15="legend"></div></section></div></div>';
    renderAxis(body.querySelector('[data-p15="axis"]'), t);
    var dv = PJ.diagramView(body.querySelector('[data-p15="dv"]'), t.proc, { step: t.step, deadline: 'Rozwiązanie · termin ' + F.dt(c.resolve.due) });
    var lg = body.querySelector('[data-p15="legend"]');
    lg.innerHTML = PJ.procLegendHtml(t.proc);
    PJ.bindProcLegend(lg, t.proc, dv);
    PJ.hydrate(body);
    tool.querySelector('[data-p15="update"]').addEventListener('click', function () {
      emailWindow({ title: 'Aktualizacja EC-118 dla klienta', to: [tech.name + ' <' + tech.email + '>'], subject: '[EC-118] Import danych z OPC - stan na 03.12',
        text: 'Dzień dobry,\n\npoprawka importu dużych arkuszy (NA-231) jest w przeglądzie kodu dla linii 2.4. Do czasu wydania prosimy korzystać z obejścia: import w paczkach po 50 tys. wierszy.\n\nPlanowane wydanie 2.4.4: 10.12. Zaproponujemy wcześniejsze wydanie poprawki dla Państwa instalacji i potwierdzimy termin do 04.12.\n\nPozdrawiamy,\nRobert Krawczyk, Solutio',
        done: 'E-mail wysłany do Tomasza Grabowskiego; zapisany w historii EC-118' });
    });
    body.querySelector('[data-p15="newdate"]').addEventListener('click', function () {
      var esc2 = cl.contacts.filter(function (x) { return x.role === 'eskalacyjny'; })[0];
      emailWindow({ title: 'Nowy termin rozwiązania EC-118', to: [esc2.name + ' <' + esc2.email + '>', tech.name + ' <' + tech.email + '>'], subject: '[EC-118] Propozycja terminu poprawki',
        text: 'Dzień dobry,\n\npoprawka EC-118 trafi do wersji 2.4.4 planowanej na 10.12, czyli po umownym terminie rozwiązania 08.12 08:50. Proponujemy wydanie poprawki dla Państwa instalacji 07.12 albo przyjęcie terminu 10.12.\n\nPrzekroczenie terminu zostanie ujęte w raporcie SLA za grudzień.\n\nAnna Kowalska, PM',
        done: 'Propozycja terminu wysłana do Energetyki (kontakt eskalacyjny i techniczny)' });
    });
  }
  // Axis 01.12 00:00 - 11.12 00:00: working windows of the client calendar, the resolution clock, events.
  function renderAxis(host, t) {
    var A = D.time.toMin('2026-12-01'), B = D.time.toMin('2026-12-11'), span = B - A, cal = D.calendars['pl-8-18'];
    var pct = function (iso) { return ((D.time.toMin(iso) - A) / span * 100).toFixed(3) + '%'; };
    var w = function (a, b) { return ((D.time.toMin(b) - D.time.toMin(a)) / span * 100).toFixed(3) + '%'; };
    var DAYS = ['nd', 'pn', 'wt', 'śr', 'czw', 'pt', 'sob'], days = '', segs = '';
    for (var d = 0; d < 10; d++) {
      var m = A + d * 1440, dt = new Date(m * 60000), iso = dt.toISOString().slice(0, 10), wd = dt.getUTCDay(), working = D.time.work(iso, new Date((m + 1440) * 60000).toISOString().slice(0, 10), 'pl-8-18') > 0;
      days += '<span class="p15-day' + (working ? '' : ' is-off') + '" style="left:' + (d * 10) + '%;width:10%"><b>' + DAYS[wd] + '</b> ' + F.date(iso) + '</span>';
      if (working) segs += '<i class="p15-win" style="left:' + ((d * 1440 + cal.from) / span * 100).toFixed(3) + '%;width:' + ((cal.to - cal.from) / span * 100).toFixed(3) + '%"></i>';
    }
    var start = t.reported, due = t.clocks.resolve.due, now = D.NOW, rel = '2026-12-10T12:00';
    // [time, label, tone, row, anchored at the end]
    var ev = [
      [t.reported, 'Zgłoszenie 08:50 · reakcja 09:04 (14 min)', 'ok', 0],
      [t.clocks.workaround.met.at, 'Obejście 15:20: paczki po 50 tys.', 'ok', 1],
      [now, 'Dziś 10:30 · NA-231 w code review', 'now', 2],
      ['2026-12-05T18:00', 'Termin wewnętrzny NA-231', 'info', 1],
      [due, 'Termin rozwiązania 08.12 08:50', 'bad', 0, true],
      [rel, 'Wydanie 2.4.4 · 10.12', 'warn', 2, true]
    ];
    host.innerHTML = '<div class="p15-ax-labels"><span class="is-days"></span><span>Zegar rozwiązania</span><span>Pauzy klienta</span><span>Zdarzenia</span></div>' +
      '<div class="p15-ax-main"><div class="p15-ax-days">' + days + '</div>' +
      '<div class="p15-ax-lane"><div class="p15-ax-track">' + segs +
      '<i class="p15-ax-clock" style="left:' + pct(start) + ';width:' + w(start, due) + '"></i><i class="p15-ax-used" style="left:' + pct(start) + ';width:' + w(start, now) + '" data-tip="Zużyte ' + Math.round(D.time.clock(t.clocks.resolve).used * 100) + '% czasu rozwiązania (dni rob. pn-pt 8-18)"></i>' +
      '<i class="p15-ax-late" style="left:' + pct(due) + ';width:' + w(due, rel) + '" data-tip="Poprawka w 2.4.4 wypada 2 dni po terminie rozwiązania"></i></div></div>' +
      '<div class="p15-ax-lane"><div class="p15-ax-track is-thin"><span class="p15-ax-none">brak pauz: zegar liczy od zgłoszenia, termin bez przesunięć</span></div></div>' +
      '<div class="p15-ax-events">' + ev.map(function (e) { return '<span class="p15-ev is-' + e[2] + ' row-' + e[3] + (e[4] ? ' is-end' : '') + '" style="left:' + pct(e[0]) + '"><i></i><span>' + esc(e[1]) + '</span></span>'; }).join('') + '</div>' +
      '<span class="p15-ax-now" style="left:' + pct(now) + '"></span><span class="p15-ax-due" style="left:' + pct(due) + '"></span></div>';
  }

  // =============================================================================
  // November SLA report of Energetyka
  // =============================================================================
  var REPORT_ROWS = [
    ['EC-101', 'P1', 'Serwer aplikacji nie odpowiada po odnowieniu certyfikatu', '30 min', '12 min', '4 h', '1 h 40 min', '2 dni rob.', '1 dzień rob.', true],
    ['EC-108', 'P1', 'Brak alarmów z UPS w serwerowni B', '30 min', '9 min', '4 h', '2 h 15 min', '2 dni rob.', '1 dzień rob.', true],
    ['EC-099', 'P2', 'Brak odczytów temperatury z czujników w strefie A', '2 h', '35 min', '1 dzień rob.', '4 h', '5 dni rob.', '3 dni rob.', true],
    ['EC-102', 'P2', 'Import OPC odrzuca znaczniki czasu z mikrosekundami', '2 h', '1 h 5 min', '1 dzień rob.', '6 h', '5 dni rob.', '4 dni rob.', true, 'pauza 4 h 20 min uznana'],
    ['EC-104', 'P2', 'Raport mocy szaf liczy podwójnie zasilanie A i B', '2 h', '50 min', '1 dzień rob.', '7 h', '5 dni rob.', '+6 h', false, 'pauza odrzucona'],
    ['EC-105', 'P2', 'Brak synchronizacji użytkowników z katalogiem AD', '2 h', '1 h 10 min', '1 dzień rob.', '5 h', '5 dni rob.', '2 dni rob.', true],
    ['EC-107', 'P2', 'Mapa serwerowni nie pokazuje nowych szaf', '2 h', '40 min', '1 dzień rob.', '3 h', '5 dni rob.', '4 dni rob.', true],
    ['EC-110', 'P2', 'Eksport CSV ucina opisy urządzeń', '2 h', '25 min', '1 dzień rob.', '2 h', '5 dni rob.', '1 dzień rob.', true],
    ['EC-113', 'P2', 'Procedura zmiany blokuje się na drugim zatwierdzeniu', '2 h', '1 h 30 min', '1 dzień rob.', '6 h', '5 dni rob.', '3 dni rob.', true]
  ];
  // open P3-P4 tickets of the month by their state today: in term vs paused (a paused ticket is never "w terminie")
  function p34Text(list) {
    var ok = list.filter(function (t) { return t.risk === 'ok'; }), pz = list.filter(function (t) { return t.risk === 'pauza'; });
    return [ok.length ? ok.length + ' w toku w terminie (' + ok.map(function (t) { return t.key; }).join(', ') + ')' : '', pz.length ? pz.length + ' w pauzie (' + pz.map(function (t) { return t.key + ' od ' + F.dt(t.clocks.resolve.paused.since); }).join(', ') + ')' : ''].filter(Boolean).join(', ');
  }
  function reportScene() {
    var r = D.slaReport, cl = D.client(r.client), plan = D.plans[D.contract(cl.contract).plan];
    var to = cl.contacts.filter(function (c) { return c.role !== 'bezpieczeństwa'; });
    var approved = false;
    var p34 = r.byP.P3 + r.byP.P4, openP34 = D.tickets.filter(function (t) { return t.client === r.client && (t.p === 'P3' || t.p === 'P4') && t.reported.slice(0, 7) === '2026-11'; });
    var file = 'raport-sla-energetyka-2026-11.pdf';
    tool.innerHTML = '<a class="btn btn-ghost btn-sm" href="p15-sla.html">' + icon('arrow-l') + 'Pulpit SLA</a>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-menu="p15-period" aria-haspopup="menu">' + icon('calendar') + esc(cl.short) + ' · ' + esc(r.month) + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-spacer"></span><span class="pj-toolbar-meta" data-p15="rstate">szkic do zatwierdzenia</span>' +
      '<button class="btn btn-primary" type="button" data-p15="approve">' + icon('check') + '<span class="pj-btn-text">Zatwierdź raport</span></button>';
    var summary = ['W listopadzie 2026 Energetyka zgłosiła 23 sprawy: 2 o priorytecie P1, 7 P2, 11 P3 i 3 P4.', 'Cel umowny obejmuje zgłoszenia P1-P2: w terminie zamknięto 8 z 9, czyli 88,9% przy celu 95%.',
      'Jedyne przekroczenie to EC-104: rozwiązanie po terminie o 6 h; zgłoszona pauza „okno serwisowe klienta” nie została uznana, bo opóźnienie powstało po naszej stronie.', 'Za miesiąc poniżej celu przysługuje kredyt 5% opłaty miesięcznej.',
      { unsure: true, text: 'Przyczyną opóźnienia EC-104 było oczekiwanie na środowisko testowe 2.4.3.' }];
    body.innerHTML = '<div class="p15-r"><article class="p15-doc" aria-label="Raport SLA">' +
      '<div class="p15-doc-kicker"><span class="st agent">' + icon('bot') + 'szkic modelu lokalnego gpt-oss-120b · 03.12 06:10</span><span class="st warn" data-p15="dstate">do zatwierdzenia</span></div>' +
      '<h1>Raport SLA · ' + esc(cl.name) + '</h1><div class="p15-doc-meta">' + esc(r.month) + ' (01.11-30.11.2026) · umowa ' + esc(cl.contract) + ' · plan ' + esc(plan.name) + ' · ' + esc(D.org.name) + '</div>' +
      '<div class="p15-doc-kpis"><div class="is-bad"><span>P1-P2 w terminie</span><b data-bind="report.pct">' + r.pct + '</b><small><span data-bind="report.p1p2Ok">' + r.p1p2Ok + '</span> z <span data-bind="report.p1p2">' + r.p1p2 + '</span></small></div>' +
      '<div><span>Cel umowny</span><b>' + r.target + '</b><small>P1-P2 w miesiącu</small></div><div class="is-warn"><span>Kredyt</span><b data-bind="report.credit">' + r.credit + '</b><small>opłaty miesięcznej, limit 20%</small></div>' +
      '<div><span>Zgłoszenia</span><b data-bind="report.tickets">' + r.tickets + '</b><small>P1 ' + r.byP.P1 + ' · P2 ' + r.byP.P2 + ' · P3 ' + r.byP.P3 + ' · P4 ' + r.byP.P4 + '</small></div></div>' +
      '<h2>Podsumowanie</h2><p class="p15-doc-sum">' + summary.map(function (s) { return typeof s === 'string' ? esc(s) : '<span class="p15-unsure" data-tip="Zdanie niepewne: model nie znalazł potwierdzenia w historii EC-104. Sprawdź albo usuń przed zatwierdzeniem." data-tip-wide>' + esc(s.text) + '</span>'; }).join(' ') + '</p>' +
      '<h2>Zgłoszenia P1-P2 (cel umowny)</h2><div class="p15-doc-tablewrap"><table class="pj-matrix p15-doc-table"><thead><tr><th>Zgłoszenie</th><th>P</th><th>Reakcja</th><th>Obejście</th><th>Rozwiązanie</th><th>Wynik</th></tr></thead><tbody>' +
      REPORT_ROWS.map(function (x) {
        return '<tr' + (x[9] ? '' : ' class="is-bad"') + '><td><span class="pj-key">' + x[0] + '</span> ' + esc(x[2]) + (x[10] ? '<br><span class="pj-muted">' + esc(x[10]) + '</span>' : '') + '</td><td>' + PJ.prio(x[1]) + '</td><td>' + x[4] + '<span class="pj-muted"> / ' + x[3] + '</span></td><td>' + x[6] + '<span class="pj-muted"> / ' + x[5] + '</span></td><td>' + x[8] + '<span class="pj-muted"> / ' + x[7] + '</span></td><td>' + (x[9] ? PJ.st('ok', 'w terminie') : PJ.st('bad', 'przekroczone')) + '</td></tr>';
      }).join('') + '</tbody></table></div><div class="p15-doc-note">Wynik / cel. Czas reakcji i obejścia P1 liczony 24/7, pozostałe cele w dniach roboczych kalendarza pn-pt 8-18 (święta PL).</div>' +
      '<h2>Zgłoszenia P3-P4</h2><p>' + p34 + ' ' + PJ.plural(p34, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń') + ' poza celem umownym: ' + (p34 - openP34.length) + ' zamkniętych w terminie, ' + p34Text(openP34) + '.</p>' +
      '<h2>Pauzy z uzasadnieniem</h2><ul class="p15-doc-list"><li><b>EC-102</b> · czeka na klienta: dostęp VPN do serwera importu · 4 h 20 min · <span class="p15-ok">uznana</span></li>' +
      '<li><b>EC-104</b> · okno serwisowe klienta · 6 h · <span class="p15-bad">odrzucona</span>: opóźnienie powstało po naszej stronie</li><li><b>EC-119</b> · czeka na klienta: logi z serwera aplikacji · od 02.12 14:00 · przechodzi do raportu za grudzień</li></ul>' +
      '<h2>Wykluczenia</h2><p>Brak. Umowa dopuszcza wykluczenie zgłoszeń spowodowanych zmianami po stronie klienta i siłą wyższą.</p>' +
      '<h2>Wynik wobec celu i kredyt</h2><p>Wynik <b>' + r.pct + '</b> jest poniżej celu ' + r.target + '. Zgodnie z planem ' + esc(plan.name) + ' za listopad przysługuje kredyt <b>' + r.credit + '</b> opłaty miesięcznej (' + esc(plan.credit) + ').</p>' +
      '<div class="p15-doc-foot">Dokument dla klienta w PDF. Klient nie ma konta w TentaFlow: raport wysyłamy e-mailem do kontaktów z umowy.</div></article>' +
      '<aside class="p15-r-side"><section class="pj-panel"><header class="pj-panel-head">' + icon('badge-check') + '<span class="pj-panel-title">Zatwierdzenie</span></header><div class="p15-side-body">' +
      '<dl class="pj-props"><dt>Stan</dt><dd data-p15="sstate">' + PJ.st('warn', 'szkic') + '</dd><dt>Zatwierdza</dt><dd>' + PJ.who('ak', { size: 'sm' }) + '</dd><dt>Szkic</dt><dd>model lokalny, z zegarów 23 zgłoszeń</dd></dl>' +
      '<ul class="p15-check"><li class="is-ok">' + icon('check-circle') + 'Wyniki zgodne z zegarami zgłoszeń</li><li class="is-ok">' + icon('check-circle') + 'Odrzucenie pauzy EC-104 z uzasadnieniem</li><li class="is-warn" data-p15="unsure">' + icon('alert') + '1 zdanie niepewne do sprawdzenia</li></ul>' +
      '<div class="p15-side-acts"><button class="btn btn-sm" type="button" data-p15="copy-text">' + icon('copy') + 'Kopiuj jako tekst</button><button class="btn btn-sm" type="button" data-p15="copy-md">' + icon('copy') + 'Kopiuj jako Markdown</button>' +
      '<button class="btn btn-sm" type="button" data-p15="pdf">' + icon('download') + 'Eksport PDF</button><button class="btn btn-sm" type="button" data-p15="send-report" aria-disabled="true" data-tip="Najpierw zatwierdź raport">' + icon('send') + 'Wyślij e-mailem do klienta</button></div>' +
      '<div class="pj-sec-title">' + icon('users') + 'Odbiorcy</div>' + to.map(function (c) { return '<div class="p15-rcpt"><span>' + esc(c.name) + '</span><span class="pj-muted">' + esc(c.role) + ' · ' + esc(c.email) + '</span></div>'; }).join('') +
      '</div></section></aside></div>';
    PJ.hydrate(body);
    function plainText(md) {
      var lines = ['Raport SLA - ' + cl.name + ' - ' + r.month, 'Umowa ' + cl.contract + ', plan ' + plan.name, '', (md ? '| Wskaźnik | Wartość |\n|---|---|\n| P1-P2 w terminie | ' + r.pct + ' (' + r.p1p2Ok + ' z ' + r.p1p2 + ') |\n| Cel | ' + r.target + ' |\n| Kredyt | ' + r.credit + ' |\n| Zgłoszenia | ' + r.tickets + ' |' : 'P1-P2 w terminie: ' + r.pct + ' (' + r.p1p2Ok + ' z ' + r.p1p2 + '), cel ' + r.target + ', kredyt ' + r.credit + ', zgłoszeń ' + r.tickets + '.')];
      lines.push('', summary.filter(function (s) { return typeof s === 'string'; }).join(' '));
      lines.push('', (md ? '## ' : '') + 'Zgłoszenia P1-P2');
      REPORT_ROWS.forEach(function (x) { lines.push((md ? '- ' : '') + x[0] + ' ' + x[1] + ': ' + x[2] + ' - ' + (x[9] ? 'w terminie' : 'przekroczone (' + x[8] + ')')); });
      return lines.join('\n');
    }
    body.addEventListener('click', function (e) {
      var b = e.target.closest('[data-p15]');
      if (!b) return;
      var a = b.getAttribute('data-p15');
      if (a === 'copy-text') PJ.copy(plainText(false), 'Raport skopiowany jako tekst');
      else if (a === 'copy-md') PJ.copy(plainText(true), 'Raport skopiowany jako Markdown');
      else if (a === 'pdf') PJ.toast('Zapisano ' + file + ' (4 str.)' + (approved ? '' : ' ze znakiem wodnym „Szkic”'), { icon: 'download' });
      else if (a === 'send-report' && b.getAttribute('aria-disabled') !== 'true') {
        emailWindow({ title: 'Wyślij raport SLA do klienta', to: to.map(function (c) { return c.name + ' <' + c.email + '>'; }), subject: 'Raport SLA za ' + r.month + ' - umowa ' + cl.contract, attach: file,
          text: 'Dzień dobry,\n\nw załączniku przesyłamy raport SLA za ' + r.month + '. Wynik P1-P2: ' + r.pct + ' przy celu ' + r.target + '; zgodnie z umową przysługuje kredyt ' + r.credit + ' opłaty miesięcznej, który uwzględnimy na fakturze za grudzień.\n\nAnna Kowalska, PM',
          done: 'Raport wysłany e-mailem z PDF do ' + to.length + ' kontaktów Energetyki' });
      }
    });
    function setApproved(on) {
      approved = on;
      var ap = tool.querySelector('[data-p15="approve"]'), send = body.querySelector('[data-p15="send-report"]');
      tool.querySelector('[data-p15="rstate"]').textContent = on ? 'zatwierdzony 03.12 10:30 · Anna Kowalska' : 'szkic do zatwierdzenia';
      body.querySelector('[data-p15="dstate"]').outerHTML = on ? '<span class="st ok" data-p15="dstate">zatwierdzony</span>' : '<span class="st warn" data-p15="dstate">do zatwierdzenia</span>';
      body.querySelector('[data-p15="sstate"]').innerHTML = on ? PJ.st('ok', 'zatwierdzony 03.12 10:30') : PJ.st('warn', 'szkic');
      if (on) { ap.setAttribute('aria-disabled', 'true'); ap.setAttribute('data-tip', 'Raport jest już zatwierdzony'); send.removeAttribute('aria-disabled'); send.removeAttribute('data-tip'); send.classList.add('btn-primary'); }
      else { ap.removeAttribute('aria-disabled'); ap.removeAttribute('data-tip'); send.setAttribute('aria-disabled', 'true'); send.setAttribute('data-tip', 'Najpierw zatwierdź raport'); send.classList.remove('btn-primary'); }
    }
    tool.querySelector('[data-p15="approve"]').addEventListener('click', function (e) {
      if (e.currentTarget.getAttribute('aria-disabled') === 'true') return;
      var unsure = body.querySelector('.p15-unsure');
      if (unsure) { unsure.remove(); var u = body.querySelector('[data-p15="unsure"]'); u.className = 'is-ok'; u.innerHTML = icon('check-circle') + 'Zdanie niepewne usunięte przed zatwierdzeniem'; }
      setApproved(true);
      PJ.toast('Raport SLA za listopad zatwierdzony; można go wysłać klientowi', { undo: function () { setApproved(false); } });
    });
    PJ.registerMenu('p15-period', function () {
      return [{ header: 'Okres raportu' }, { label: 'listopad 2026', checked: true, run: function () { PJ.toast('Wyświetlany jest raport za listopad 2026', { tone: 'info' }); } },
        { label: 'październik 2026', checked: false, run: function () { PJ.toast('Raport za październik 2026: zatwierdzony 04.11, 100% P1-P2 w terminie', { tone: 'info' }); } },
        { sep: true }, { header: 'Klient' }].concat(D.clients.map(function (c) { return { label: c.short + ' · ' + c.slaLast.month, icon: 'building', run: function () { PJ.toast(c.short + ': ostatni raport ' + c.slaLast.month + ', wynik ' + c.slaLast.value, { tone: 'info' }); } }; }));
    });
  }

  // tickets closed this week, delivered solutions, the impact x urgency matrix of the service part of the contracts and the
  // incoming e-mail of the scene "nowe": PJ_DATA (closedTickets, tickets[].delivered, contracts[].service.matrix, intakeMail)
  var CLOSED = D.closedTickets, DELIVERED = {}, IMPACT = D.priorityMatrix.impact, URGENCY = D.priorityMatrix.urgency, MATRIX = D.priorityMatrix.p, MAIL = D.intakeMail;
  D.tickets.forEach(function (t) { if (t.delivered) DELIVERED[t.key] = t.delivered; });

  // ----- SLA targets of a plan read from PJ_DATA.plans (text of the plan -> minutes of the contract calendar) -----
  function dayLen(cal) { var c = D.calendars[cal]; return c.continuous ? 1440 : c.to - c.from; }
  function minutesOf(text, cal) {
    var m;
    if (!text || text === '-') return null;
    if (/następne wydanie/.test(text)) return 'release';
    if ((m = /(\d+)\s*min/.exec(text))) return +m[1];
    if ((m = /(\d+)\s*h/.exec(text))) return +m[1] * 60;
    if ((m = /(\d+)\s*(dzień|dni)/.exec(text))) return +m[1] * dayLen(cal);
    return null;
  }
  function targetsOf(contract, p) {
    var plan = D.plans[contract.plan], row = plan.rows.filter(function (r) { return r.p === p; })[0], cal = contract.service.calendar, fast = /^24\/7/.test(row.hours);
    return ['reaction', 'workaround', 'resolve'].map(function (k) {
      var c = k === 'resolve' || !fast ? cal : '24/7';
      return { k: k, label: { reaction: 'Reakcja', workaround: 'Obejście', resolve: 'Rozwiązanie' }[k], text: row[k], cal: c, min: minutesOf(row[k], c) };
    });
  }
  function nextRelease() { return D.releases.filter(function (r) { return !r.product && r.state !== 'wydane'; }).sort(function (a, b) { return a.planned < b.planned ? -1 : 1; })[0]; }
  function dueOf(t, start) { return t.min === 'release' ? nextRelease().planned + 'T' + (D.calendars[t.cal].to / 60) + ':00' : D.time.addWork(start, t.min, t.cal); }
  function targetsHtml(contract, p, start) {
    return '<div class="p15-tg">' + targetsOf(contract, p).map(function (t) {
      if (t.min === null) return '<div class="p15-tg-row is-na"><span>' + t.label + '</span><b>nie dotyczy</b><span class="pj-muted">' + esc(p) + ' nie ma celu obejścia</span></div>';
      return '<div class="p15-tg-row"><span>' + t.label + '</span><b>' + esc(t.text) + '</b><span class="pj-muted">' + (t.min === 'release' ? 'w ' + esc(nextRelease().v) + ' · ' + F.date(nextRelease().planned) : 'do ' + F.dt(dueOf(t, start))) + ' · ' + esc(D.calendars[t.cal].label) + '</span></div>';
    }).join('') + '</div>';
  }
  function matrixHtml(sel, draft) {
    return '<table class="p15-mx"><thead><tr><th class="p15-mx-corner">Wpływ \\ Pilność</th>' + URGENCY.map(function (u) { return '<th><b>' + u[0] + '</b><span>' + esc(u[1]) + '</span></th>'; }).join('') + '</tr></thead><tbody>' +
      IMPACT.map(function (im, i) {
        return '<tr><th><b>' + im[0] + '</b><span>' + esc(im[1]) + '</span></th>' + URGENCY.map(function (u, j) {
          var on = sel && sel[0] === i && sel[1] === j, dr = draft && draft[0] === i && draft[1] === j;
          return '<td><button type="button" class="p15-mx-cell' + (on ? ' is-on' : '') + '" data-mx="' + i + ':' + j + '" aria-pressed="' + on + '" aria-label="' + esc('Wpływ ' + im[0] + ', pilność ' + u[0] + ': ' + MATRIX[i][j]) + '">' + PJ.prio(MATRIX[i][j]) + (dr ? '<span class="p15-mx-draft" data-tip="Propozycja szkicu z treści wiadomości">szkic</span>' : '') + '</button></td>';
        }).join('') + '</tr>';
      }).join('') + '</tbody></table>';
  }
  function cellOf(p) { for (var i = 0; i < 3; i++) for (var j = 0; j < 3; j++) if (MATRIX[i][j] === p) return [i, j]; return [1, 1]; }

  // =============================================================================
  // The "⋯" of a ticket: close (reason, acceptance) or reopen; never delete (SLA evidence); priority from the matrix
  // =============================================================================
  function showTicket(key) {
    var v = PJ.viewOf('ticket:' + key);
    if (!v) return;
    v.menu = function () { return ticketMenu('ticket:' + key); };
    PJ.ctx(v);
  }
  var NO_DELETE = 'Zgłoszenia nie usuwa się: jest dowodem SLA (raport, kredyty). Zamknij je z powodem; zamknięte zostaje w widoku Zamknięte i w raportach SLA.';
  function ticketMenu(ref) {
    var t = D.entity(ref);
    if (!t) return [];
    var base = PJ.itemMenu(ref), pick = function (l) { return base.filter(function (it) { return it.label === l; })[0]; };
    return [pick('Otwórz w karcie'), { sep: true }, pick('Edytuj…'),
      t.__closed ? null : { label: 'Zmień priorytet…', icon: 'flag', run: function () { prioWindow(t); } },
      { label: 'Wyślij aktualizację e-mailem…', icon: 'mail', run: function () { updateMail(t); } }, pick('Przypisz'), pick('Kopiuj link'), { sep: true },
      t.__closed ? { label: 'Otwórz ponownie…', icon: 'restore', run: function () { reopenWindow(t.key); } } : { label: 'Zamknij zgłoszenie…', icon: 'check-circle', run: function () { closeTicketWindow(t.key); } },
      { label: 'Usuń', icon: 'trash', danger: true, disabled: NO_DELETE }].filter(Boolean);
  }
  PJ.registerMenu('p15-ticket', function (anchor, ref) { return ticketMenu(ref); });
  PJ.registerMenu('item', function (anchor, ref) { return ref && ref.indexOf('ticket:') === 0 && D.entity(ref) ? ticketMenu(ref) : PJ.itemMenu(ref); });
  function closedMenu(key) {
    var c = CLOSED.filter(function (x) { return x.key === key; })[0];
    if (!c) return ticketMenu('ticket:' + key);
    return [{ header: c.key + ' · zamknięte ' + F.dt(c.at) }, c.__reopened ? { label: 'Otwarte ponownie ' + F.timeOrDt(c.__reopened), icon: 'restore', disabled: 'Zgłoszenie wróciło do kroku Diagnoza' } : { label: 'Otwórz ponownie…', icon: 'restore', run: function () { reopenWindow(key); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/sla/' + key, 'Link skopiowany'); } }, { sep: true },
      { label: 'Usuń', icon: 'trash', danger: true, disabled: NO_DELETE }];
  }
  PJ.registerMenu('p15-closed', function (anchor, key) { return closedMenu(key); });
  doc.addEventListener('click', function (e) { var b = e.target.closest && e.target.closest('[data-reopen-ctx]'); if (b) reopenWindow(b.getAttribute('data-reopen-ctx')); });
  PJ.on('action', function (d) {
    if (d.action !== 'edit' || !d.ref || d.ref.indexOf('ticket:') !== 0 || !d.value) return;
    var t = D.entity(d.ref);
    if (!t) return;
    t.title = d.value;
    if (dashRender) dashRender();
    var h = body.querySelector('.p15-t-head h1');
    if (h && d.ref === 'ticket:EC-118') h.textContent = d.value;
  });
  function updateMail(t) {
    var cl = D.client(t.client), tech = cl.contacts.filter(function (c) { return c.role === 'techniczny'; })[0] || cl.contacts[0];
    emailWindow({ title: 'Aktualizacja ' + t.key + ' dla klienta', to: [tech.name + ' <' + tech.email + '>'], subject: '[' + t.key + '] ' + t.title + ' - stan na ' + F.date(D.NOW),
      text: 'Dzień dobry,\n\nzgłoszenie ' + t.key + ' jest w kroku: ' + PJ.stepLabel(t.proc, t.step) + '. Poinformujemy o kolejnych krokach.\n\nPozdrawiamy,\n' + PJ.me().name + ', Solutio', done: 'E-mail wysłany: ' + tech.name + '; zapisany w historii ' + t.key });
  }
  // closed in this session and the ones closed earlier this week
  function closedList() {
    return TICKETS.filter(function (t) { return t.__closed; }).map(function (t) { return { key: t.key, client: t.client, p: t.p, title: t.title, at: t.__closed.at, reason: t.__closed.reason, acc: t.__closed.acc, result: t.__closed.result, live: true }; }).concat(CLOSED);
  }
  function closedRowHtml(c) {
    return '<div class="p15-row p15-crow" role="listitem" data-closed="' + c.key + '"><span class="p15-c-main">' + PJ.prio(c.p) + '<span class="cell-2"><span class="cell-title"><span class="pj-key">' + c.key + '</span> ' + esc(c.title) + '</span>' +
      '<span class="cell-sub">' + esc(D.client(c.client).short) + ' · zamknięte ' + F.dt(c.at) + ' · ' + esc(c.reason) + ' · odbiór ' + esc(c.acc) + '</span></span></span>' +
      '<span class="p15-c-res">' + (c.__reopened ? PJ.st('info', 'otwarte ponownie', 'restore') : PJ.st('ok', c.result ? c.result.split(':')[0] : 'zamknięte', 'check')) + '</span>' +
      '<span class="p15-c-act">' + (c.__reopened ? '' : '<button class="btn btn-ghost btn-sm" type="button" data-reopen="' + c.key + '">' + icon('restore') + 'Otwórz ponownie</button>') + '</span>' +
      '<span class="p15-c-more"><button class="pj-icon-btn is-sm" type="button" data-menu="p15-closed" data-ref="' + c.key + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></span></div>';
  }
  // a closed ticket in the context panel: the shared view for the tickets of PJ_DATA, a short summary for the earlier ones
  function showClosed(key) {
    if (D.ticket(key)) { showTicket(key); return; }
    var c = CLOSED.filter(function (x) { return x.key === key; })[0];
    PJ.ctx('<dl class="pj-props"><dt>Firma</dt><dd>' + esc(D.client(c.client).name) + '</dd><dt>Priorytet</dt><dd>' + PJ.prio(c.p) + '</dd><dt>Zamknięte</dt><dd>' + F.dt(c.at) + ' · ' + esc(c.reason) + '</dd><dt>Odbiór</dt><dd>' + esc(c.acc) + '</dd><dt>Wynik SLA</dt><dd>' + esc(c.result) + '</dd></dl>' +
      '<div class="pj-box" style="margin-top:12px"><div class="pj-box-title">' + icon('lock') + 'Dowód SLA</div><div class="pj-box-text">' + esc(NO_DELETE) + '</div>' + (c.__reopened ? '' : '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-reopen-ctx="' + key + '">' + icon('restore') + 'Otwórz ponownie</button></div>') + '</div>',
      { title: c.title, type: 'Zgłoszenie klienta', icon: 'briefcase', key: key, menu: function () { return closedMenu(key); } });
  }
  function silentDays() {
    var it = D.proc('zgloszenie-sla').terms.items.filter(function (x) { return x.ids.indexOf('Timer_Acceptance') >= 0; })[0];
    return it ? parseInt(it.value, 10) : 10;
  }
  var REASONS = ['Rozwiązane', 'Rozwiązane obejściem', 'Duplikat', 'Wycofane przez klienta', 'Brak odpowiedzi klienta', 'Poza zakresem umowy'];
  var NO_ACC = ['Duplikat', 'Wycofane przez klienta', 'Poza zakresem umowy'];
  function closeTicketWindow(key) {
    var t = D.ticket(key);
    if (!t) return null;
    var cl = D.client(t.client), ct = D.contract(t.contract), cal = ct.service.calendar, dlv = DELIVERED[key] || null, days = silentDays();
    var silentDue = dlv ? D.time.addWork(dlv.at, days * dayLen(cal), cal) : null, left = silentDue ? D.time.work(D.NOW, silentDue, cal) : 0;
    var contacts = ct.service.contacts, others = D.persons.filter(function (x) { return x.company === t.client && !contacts.some(function (c) { return c.person === 'person:' + x.id; }); });
    var reasons = dlv ? REASONS : NO_ACC;
    var tg = targetsOf(ct, t.p), react = t.clocks.reaction, solved = dlv ? D.time.work(t.reported, dlv.at, cal) : 0, resT = tg[2].min;
    var res = dlv ? (resT === 'release' ? 'w terminie (następne wydanie)' : solved <= resT ? 'w terminie' : 'po terminie') : null;
    var st = { acc: dlv ? 'silent' : 'none' };
    var w = PJ.window({ title: 'Zamknij zgłoszenie ' + t.key, icon: 'check-circle', size: 'lg',
      body: '<div class="p15-cl"><div class="pj-del-target"><span class="pj-del-target-ico">' + icon('briefcase') + '</span><span class="cell-2"><span class="cell-title">' + esc(t.key + ' · ' + t.title) + '</span><span class="cell-sub">' + esc(cl.name) + ' · ' + t.p + ' · krok ' + esc(PJ.stepLabel(t.proc, t.step)) + ' · prowadzi ' + esc(t.who ? D.person(t.who).name : '-') + ' · ' + esc(D.plans[ct.plan].name) + '</span></span></div>' +
        (dlv ? '<div class="pj-box p15-cl-dlv"><div class="pj-box-title">' + icon('check-circle') + 'Rozwiązanie dostarczone ' + F.dt(dlv.at) + ' · ' + esc(D.person(dlv.by).name) + '</div><div class="pj-box-text">' + esc(dlv.what) + '</div></div>'
          : '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Rozwiązanie nie zostało dostarczone</div><div class="pj-box-text">Zamknięcie przed rozwiązaniem tylko z powodem: duplikat, wycofane przez klienta albo poza zakresem umowy.</div></div>') +
        '<div class="p15-cl-grid"><div class="pj-form p15-cl-form"><label>Powód</label><select class="select" name="reason">' + reasons.map(function (r) { return '<option>' + r + '</option>'; }).join('') + '</select>' +
        '<label>Rozwiązanie</label><textarea class="textarea" name="text" rows="4">' + esc(dlv ? dlv.what : '') + '</textarea><span class="pj-form-hint">Trafi do raportu SLA i do e-maila dla klienta.</span></div>' +
        '<section class="p15-cl-acc"><div class="pj-sec-title">' + icon('badge-check') + 'Odbiór klienta</div>' +
        '<label class="p15-opt"><input type="radio" name="acc" value="confirmed"' + (dlv ? '' : ' disabled') + '><span><b>Klient potwierdził odbiór</b><span class="pj-muted">zamyka teraz; potwierdzenie zapisze się jako aktywność</span>' +
        '<span class="p15-opt-fields"><select class="select" name="who">' + contacts.map(function (c) { return '<option value="' + c.person + '">' + esc(c.name) + ' · ' + esc(c.role) + '</option>'; }).join('') + others.map(function (x) { return '<option value="person:' + x.id + '">' + esc(x.name) + ' · bez roli w umowie</option>'; }).join('') + '</select>' +
        '<select class="select" name="via"><option value="email">e-mail</option><option value="telefon">telefon</option></select></span></span></label>' +
        '<label class="p15-opt"><input type="radio" name="acc" value="silent"' + (dlv ? ' checked' : ' disabled') + '><span><b>Odbiór milczący po ' + days + ' dniach rob.</b><span class="pj-muted">' + (dlv ? 'procedura „Zgłoszenie klienta pod SLA” ' + D.proc('zgloszenie-sla').version + ', timer „Odbiór milczący”: bez odpowiedzi do ' + F.dt(silentDue) + ' (zostało ' + F.dur(left, cal) + ') zgłoszenie zamknie się samo' : 'wymaga dostarczonego rozwiązania') + '</span></span></label>' +
        '<label class="p15-opt"><input type="radio" name="acc" value="none"' + (dlv ? '' : ' checked') + '><span><b>Bez odbioru</b><span class="pj-muted">tylko gdy powód to duplikat, wycofane przez klienta albo poza zakresem umowy</span></span></label></section></div>' +
        '<section class="p15-cl-res"><div class="pj-sec-title">' + icon('gauge') + 'Wynik do raportu SLA (' + esc(cl.short) + ', grudzień 2026)</div><dl class="pj-props"><dt>Reakcja</dt><dd>' + (react.met ? 'dotrzymana w ' + esc(react.metIn) + ' (cel ' + esc(tg[0].text) + ')' : 'niedotrzymana') + '</dd>' +
        '<dt>Rozwiązanie</dt><dd>' + (dlv ? 'dostarczone w ' + F.dur(solved, cal) + ' (cel ' + esc(tg[2].text) + ') · <b class="' + (res === 'po terminie' ? 'p15-bad' : 'p15-ok') + '">' + res + '</b>' : 'brak: zgłoszenie bez wyniku rozwiązania') + '</dd>' +
        '<dt>Cel umowny</dt><dd>' + (t.p === 'P1' || t.p === 'P2' ? 'liczy się do celu P1-P2' : t.p + ' poza celem umownym P1-P2') + '</dd></dl></section>' +
        '<label class="p15-opt is-inline"><input type="checkbox" name="mail" checked><span>Wyślij e-mail o zamknięciu: ' + esc(contacts[0].name) + ' (' + esc(contacts[0].role) + ', kontakt umowy)</span></label>' +
        '<div class="pj-del-nolock p15-cl-note">' + icon('lock', 'icon-sm') + '<span>' + esc(NO_DELETE) + '</span></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-cl-go>' + icon('check-circle') + '<span data-cl-label>Zamknij zgłoszenie</span></button>',
      onOpen: function (bd) {
        var $ = function (s) { return bd.querySelector(s); }, go = $('[data-cl-go]');
        function sync() {
          var reason = $('[name="reason"]').value, acc = (bd.querySelector('[name="acc"]:checked') || {}).value;
          var noneOk = NO_ACC.indexOf(reason) >= 0;
          var none = bd.querySelector('[name="acc"][value="none"]');
          none.disabled = !noneOk;
          if (!noneOk && acc === 'none') { var alt = bd.querySelector('[name="acc"][value="silent"]:not(:disabled)') || bd.querySelector('[name="acc"][value="confirmed"]:not(:disabled)'); if (alt) { alt.checked = true; acc = alt.value; } }
          st.acc = acc;
          bd.querySelectorAll('.p15-opt').forEach(function (o) { var r = o.querySelector('input[type="radio"]'); if (r) { o.classList.toggle('is-on', r.checked); o.classList.toggle('is-off', r.disabled); } });
          $('[data-cl-label]').textContent = acc === 'silent' ? 'Zaplanuj zamknięcie ' + F.dt(silentDue) : 'Zamknij zgłoszenie';
          if (!acc) { go.setAttribute('aria-disabled', 'true'); go.setAttribute('data-tip', 'Wybierz sposób odbioru'); } else { go.removeAttribute('aria-disabled'); go.removeAttribute('data-tip'); }
        }
        bd.addEventListener('change', sync);
        go.addEventListener('click', function () {
          if (go.getAttribute('aria-disabled') === 'true') return;
          var reason = $('[name="reason"]').value, mail = $('[name="mail"]').checked;
          w.close();
          if (st.acc === 'silent') {
            t.__silent = { due: silentDue };
            if (dashRender) dashRender();
            PJ.toast(t.key + ' zamknie się ' + F.dt(silentDue) + ', jeśli klient nie odpowie (odbiór milczący)' + (mail ? '; e-mail z rozwiązaniem wysłany' : ''), { icon: 'timer', undo: function () { delete t.__silent; if (dashRender) dashRender(); } });
            return;
          }
          var whoSel = $('[name="who"]'), who = D.entity(whoSel.value), via = $('[name="via"]').value;
          t.__closed = { at: D.NOW, by: D.me, reason: reason, acc: st.acc === 'confirmed' ? 'potwierdzony: ' + who.name + ', ' + (via === 'email' ? 'e-mail' : 'telefon') + ' ' + F.dt(D.NOW) : 'bez odbioru (' + reason.toLowerCase() + ')', result: res ? res + ': rozwiązanie w ' + F.dur(solved, cal) : 'bez wyniku rozwiązania' };
          countsLive = true;
          PJ.ctx(null);
          if (dashRender) dashRender();
          PJ.toast('Zamknięto ' + t.key + ' (' + reason + (st.acc === 'confirmed' ? ', odbiór potwierdzony' : '') + ')' + (mail ? '; e-mail wysłany: ' + contacts[0].name : ''), { icon: 'check-circle', undo: function () { delete t.__closed; if (dashRender) dashRender(); } });
        });
        sync();
      } });
    return w;
  }
  function reopenWindow(key) {
    var t = D.ticket(key), c = CLOSED.filter(function (x) { return x.key === key; })[0], title = t ? t.title : c.title;
    var used = t ? Math.round(D.time.clock(t.clocks.resolve).used * 100) : null;
    var w = PJ.window({ title: 'Otwórz ponownie ' + key, icon: 'restore', size: 'sm',
      body: '<div class="pj-form" style="grid-template-columns:1fr"><span class="p15-ro-t"><span class="pj-key">' + key + '</span> ' + esc(title) + '</span><label>Powód</label><select class="select" name="r"><option>Błąd wraca po wdrożeniu</option><option>Rozwiązanie niepełne</option><option>Klient nie potwierdza odbioru</option></select>' +
        '<label>Opis</label><textarea class="textarea" name="d" rows="3" placeholder="Co zgłosił klient?"></textarea></div>' +
        '<div class="pj-box" style="margin-top:12px"><div class="pj-box-title">' + icon('timer') + 'Zegar rozwiązania</div><div class="pj-box-text">Zgłoszenie wraca do kroku Diagnoza, a zegar rozwiązania liczy dalej od stanu przy zamknięciu' + (used !== null ? ' (zużyte ' + used + '%)' : '') + '; termin przeliczy usługa zegara w kalendarzu umowy. Ponowne otwarcie zapisze się w historii i w raporcie SLA.</div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ro-go>' + icon('restore') + 'Otwórz ponownie</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-ro-go]').addEventListener('click', function () {
          var r = bd.querySelector('[name="r"]').value;
          w.close();
          if (t) { var was = t.__closed; delete t.__closed; countsLive = true; if (dashRender) dashRender(); PJ.toast('Otwarto ponownie ' + key + ' (' + r + '): krok Diagnoza, zegar rozwiązania liczy dalej', { icon: 'restore', undo: function () { t.__closed = was; if (dashRender) dashRender(); } }); }
          else { c.__reopened = D.NOW; countsLive = true; if (dashRender) dashRender(); PJ.toast('Otwarto ponownie ' + key + ' (' + r + '): krok Diagnoza, zegar rozwiązania liczy dalej', { icon: 'restore', undo: function () { delete c.__reopened; if (dashRender) dashRender(); } }); }
        });
      } });
    return w;
  }
  // a new priority recalculates the deadlines from the reporting time; the history stays and goes to the SLA report
  function prioWindow(t) {
    var ct = D.contract(t.contract), sel = cellOf(t.p);
    var w = PJ.window({ title: 'Zmień priorytet ' + t.key, icon: 'flag', size: 'lg',
      body: '<div class="p15-pw"><div><div class="pj-sec-title">Macierz umowy ' + esc(ct.id) + ' · wpływ × pilność</div><div data-pw="mx"></div></div><div><div class="pj-sec-title">Terminy po zmianie</div><div data-pw="tg"></div>' +
        '<div class="pj-form" style="grid-template-columns:1fr;margin-top:12px"><label>Powód zmiany</label><textarea class="textarea" name="why" rows="3" placeholder="Np. klient doprecyzował skutek"></textarea></div>' +
        '<div class="p15-note">Zmiana priorytetu przelicza terminy od zgłoszenia (' + F.dt(t.reported) + '). Historia zostaje i trafia do raportu SLA.</div></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-pw-go>' + icon('check') + 'Zmień priorytet</button>',
      onOpen: function (bd) {
        function paint() {
          var p = MATRIX[sel[0]][sel[1]];
          bd.querySelector('[data-pw="mx"]').innerHTML = matrixHtml(sel, cellOf(t.p));
          bd.querySelector('[data-pw="tg"]').innerHTML = '<div class="p15-pw-p">' + PJ.prio(t.p) + icon('arrow-r') + PJ.prio(p) + (p === t.p ? '<span class="pj-muted">bez zmian</span>' : '') + '</div>' + targetsHtml(ct, p, t.reported);
          bd.querySelectorAll('.p15-mx-draft').forEach(function (n) { n.textContent = 'teraz'; n.setAttribute('data-tip', 'Obecny priorytet zgłoszenia'); });
        }
        bd.addEventListener('click', function (e) { var b = e.target.closest('[data-mx]'); if (!b) return; sel = b.getAttribute('data-mx').split(':').map(Number); paint(); });
        bd.querySelector('[data-pw-go]').addEventListener('click', function () {
          var p = MATRIX[sel[0]][sel[1]], why = bd.querySelector('[name="why"]').value.trim();
          if (p === t.p) { PJ.toast('Wybierz inny priorytet niż ' + t.p, { tone: 'info' }); return; }
          if (!why) { bd.querySelector('[name="why"]').focus(); PJ.toast('Podaj powód zmiany priorytetu', { tone: 'warn' }); return; }
          w.close();
          var was = t.p; t.p = p;
          if (dashRender) dashRender();
          PJ.toast(t.key + ': priorytet ' + was + ' → ' + p + '; terminy przeliczone, zmiana zapisana w historii', { icon: 'flag', undo: function () { t.p = was; if (dashRender) dashRender(); } });
        });
        paint();
      } });
    return w;
  }

  // =============================================================================
  // Scene "nowe": the coordinator registers a ticket from an e-mail (or a call, or a monitoring alert)
  // =============================================================================
  function newScene() {
    PJ.setMe('rk');
    PJ.setHomeTab({ title: 'Nowe zgłoszenie', icon: 'inbox' });
    // the contract decides the client, the maintenance project and the key prefix (EC-122, WM-44, SW-19); "+ Nowe" passes the
    // project of the panel (?projekt=wm), the e-mail of the scene belongs to Energetyka
    var cl, ct, cal, proj, maint, installs, contacts, others, key, sender = D.person(MAIL.from);
    var DRAFT = [1, 0], st = { ch: 'email', sel: DRAFT.slice(), done: null };
    function bind(clientId) {
      cl = D.client(clientId); ct = D.contract(cl.contract); cal = ct.service.calendar; proj = D.project(cl.project);
      maint = D.project(proj.children.filter(function (id) { return D.project(id).type === 'utrzymanie'; })[0]);
      installs = D.installs.filter(function (i) { return i.client === cl.id; });
      contacts = ct.service.contacts; others = D.persons.filter(function (x) { return x.company === cl.id && !contacts.some(function (c) { return c.person === 'person:' + x.id; }); });
      var nums = D.ticketsOf(maint.id, false).map(function (t) { return +t.key.split('-')[1]; }).concat(CLOSED.filter(function (t) { return t.key.indexOf(maint.key + '-') === 0; }).map(function (t) { return +t.key.split('-')[1]; }));
      key = maint.key + '-' + ((nums.length ? Math.max.apply(null, nums) : 0) + 1);
      if (cl.id !== MAIL.company && st.ch === 'email') st.ch = 'telefon';
    }
    var wanted = sc.param('projekt') ? D.project(sc.param('projekt')) : null;
    bind(wanted && wanted.clientId && D.client(wanted.clientId) && D.client(wanted.clientId).contract ? wanted.clientId : MAIL.company);
    function isMail() { return cl.id === MAIL.company; }
    var lead = D.person('ps');
    // The fix lives in the product project (code, branch, release), the ticket stays in the maintenance project: the task carries resolves: [ticket]
    function taskFromTicketWindow() {
      var r = st.done, prod = D.project('nextapp'), tkey = D.nextTaskKey(prod.id), devs = ['pz', 'ps', 'mn', 'kd'].map(function (id) { return D.person(id); }).filter(Boolean);
      var w = PJ.window({ title: 'Utwórz zadanie ze zgłoszenia ' + key, icon: 'check-square', size: 'lg',
        body: '<div class="pj-form"><label>Projekt</label><div><span class="pj-label">' + icon('package', 'icon-sm') + ' ' + esc(prod.fullName || prod.name) + '</span><span class="pj-form-hint">Poprawka powstaje w projekcie produktu; zgłoszenie zostaje w ' + esc(maint.fullName) + '.</span></div>' +
          '<label>Tytuł *</label><input class="input" name="ttitle" value="' + esc(r.title) + '">' +
          '<label>Priorytet</label><select class="select" name="tprio">' + ['P1', 'P2', 'P3', 'P4'].map(function (x) { return '<option' + (x === r.p ? ' selected' : '') + '>' + x + '</option>'; }).join('') + '</select>' +
          '<label>Osoba</label><select class="select" name="twho">' + devs.map(function (d) { return '<option value="' + d.id + '"' + (d.id === lead.id ? ' selected' : '') + '>' + esc(d.name) + '</option>'; }).join('') + '</select>' +
          '<label>Opis</label><textarea class="textarea" name="tdesc" rows="5">Zgłoszenie klienta ' + esc(key) + ' (' + esc(cl.name) + ', ' + r.p + ').\nTermin rozwiązania liczy zegar SLA zgłoszenia; zadanie jest jego realizacją.</textarea></div>',
        foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p15n="mk">' + icon('plus') + 'Utwórz zadanie ' + tkey + '</button>',
        onOpen: function (bd) {
          bd.querySelector('[data-p15n="mk"]').addEventListener('click', function () {
            var ttl = bd.querySelector('[name="ttitle"]').value.trim();
            if (!ttl) { bd.querySelector('[name="ttitle"]').focus(); PJ.toast('Wpisz tytuł zadania', { tone: 'warn' }); return; }
            var pr = PJ.procOfType('bug');
            var t = D.addTask({ key: tkey, project: prod.id, createdBy: D.me, __new: true, type: 'bug', title: ttl, desc: bd.querySelector('[name="tdesc"]').value, proc: pr ? pr.id : null, step: pr ? pr.steps[0].id : null,
              who: bd.querySelector('[name="twho"]').value, prio: bd.querySelector('[name="tprio"]').value, resolves: [key] });
            r.taskKey = t.key; w.close();
            var b = body.querySelector('[data-p15n-task]');
            if (b) b.innerHTML = icon('check-square') + 'Zadanie ' + t.key;
            PJ.toast('Utworzono ' + t.key + ' dla zgłoszenia ' + key, { action: { label: 'Otwórz zadanie', run: function () { location.href = 'p06-zadanie.html?zadanie=' + t.key; } },
              undo: function () { D.removeTask(t.key); r.taskKey = null; if (b) b.innerHTML = icon('check-square') + 'Utwórz zadanie ze zgłoszenia'; } });
          });
        } });
    }
    function bodyHtml() {
      var h = esc(MAIL.body);
      MAIL.marks.forEach(function (m) { h = h.split(esc(m[0])).join('<mark class="p15-hl" data-tip="' + esc('Użyte w szkicu: ' + m[1]) + '">' + esc(m[0]) + '</mark>'); });
      return h;
    }
    function srcHtml() {
      if (!isMail()) return '<div class="p15n-card"><div class="p15n-call">' + icon(st.ch === 'monitoring' ? 'activity' : 'phone') + '<span class="cell-2"><span class="cell-title">' + (st.ch === 'monitoring' ? 'Alarm monitoringu' : 'Zgłoszenie telefoniczne') + ' · ' + esc(cl.name) + '</span><span class="cell-sub">brak wiadomości w skrzynce: treść wpisuje koordynator</span></span></div>' +
        '<label class="p15n-lbl">Notatka</label><textarea class="textarea" rows="7" name="callnote" placeholder="Co zgłasza klient, od kiedy, na której instalacji"></textarea><div class="p15-note">Notatka zapisze się jako aktywność w ' + esc(maint.fullName) + '.</div></div>';
      if (st.ch === 'telefon') return '<div class="p15n-card"><div class="p15n-call">' + icon('phone') + '<span class="cell-2"><span class="cell-title">Połączenie przychodzące 10:24 · 6 min</span><span class="cell-sub">' + esc(sender.phone) + ' · rozpoznany w Kontaktach: <span data-peek="person:' + sender.id + '">' + esc(sender.name) + '</span></span></span></div>' +
        '<label class="p15n-lbl">Notatka z rozmowy</label><textarea class="textarea" rows="7" name="callnote">Alarmy temperatury ze strefy A przychodzą z opóźnieniem 15-20 minut od rana; serwerownia B bez problemu. Produkcja 2.4.3. Operatorzy sprawdzają temperaturę ręcznie co 15 minut. Klient wyśle zrzut listy alarmów e-mailem.</textarea>' +
        '<div class="p15-note">Notatka zapisze się jako aktywność „telefon” z osobą z Kontaktów.</div></div>';
      if (st.ch === 'monitoring') return '<div class="p15n-card"><div class="p15n-call is-mon">' + icon('activity') + '<span class="cell-2"><span class="cell-title">Alarm monitoringu NextApp · 10:20</span><span class="cell-sub">Energetyka Centrum · produkcja 2.4.3 · reguła „opóźnienie zdarzeń czujników &gt; 10 min”</span></span></div>' +
        '<dl class="pj-props p15n-mon"><dt>Strefa</dt><dd>serwerownia A (42 czujniki temperatury)</dd><dt>Opóźnienie</dt><dd>17 min (próg 10 min), od 06:12</dd><dt>Serwerownia B</dt><dd>bez opóźnień</dd></dl><div class="p15-note">Zgłoszenie z monitoringu nie ma osoby zgłaszającej; potwierdzenie przyjęcia idzie do kontaktu technicznego z umowy.</div></div>';
      return '<article class="p15n-card p15n-mail"><header><span class="p15n-from">' + PJ.avatar(sender.id, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title" data-peek="person:' + sender.id + '">' + esc(sender.name) + ' <span class="pj-muted">&lt;' + esc(sender.email) + '&gt;</span></span><span class="cell-sub">do ' + esc(MAIL.to) + ' · ' + F.dt(MAIL.at) + '</span></span></span></header>' +
        '<h2>' + esc(MAIL.subject) + '</h2><div class="p15n-body">' + bodyHtml() + '</div><div class="p15n-atts">' + MAIL.attachments.map(function (a) { return '<button class="pj-label p15n-att" type="button" data-p15n-att="' + esc(a[0]) + '">' + icon(/\.png$/.test(a[0]) ? 'image' : 'file-text', 'icon-sm') + ' ' + esc(a[0]) + ' · ' + F.bytes(a[1]) + '</button>'; }).join('') + '</div></article>';
    }
    function formHtml() {
      var p = MATRIX[st.sel[0]][st.sel[1]];
      return '<div class="p15n-kicker"><span class="pj-key">' + esc(key) + '</span><b>' + (isMail() ? 'Szkic zgłoszenia' : 'Nowe zgłoszenie') + '</b>' + (isMail() ? '<span class="st agent">' + icon('bot') + 'szkic z treści ' + (st.ch === 'email' ? 'wiadomości' : st.ch === 'telefon' ? 'notatki' : 'alarmu') + ' · model lokalny gpt-oss-120b</span>' : '<span class="st muted">wpis ręczny</span>') + '</div>' +
        '<div class="pj-form p15n-form"><label>Firma</label><span><button class="pj-link" type="button" data-entity="company:' + cl.id + '" data-peek="company:' + cl.id + '">' + esc(cl.name) + '</button> <span class="pj-muted">z Kontaktów, po domenie nadawcy</span></span>' +
        '<label>Umowa</label><select class="select" name="contract" aria-label="Umowa i projekt utrzymania">' + D.contracts.filter(function (k) { return k.service; }).map(function (k) { var c = D.client(k.client), m = D.project(D.project(c.project).children.filter(function (id) { return D.project(id).type === 'utrzymanie'; })[0]); return '<option value="' + c.id + '"' + (c.id === cl.id ? ' selected' : '') + '>' + esc(k.id + ' · ' + c.short + ' · ' + D.plans[k.plan].name + ' · ' + m.fullName + ' (' + m.key + ')') + '</option>'; }).join('') + '</select>' +
        '<label>Zgłaszający</label><select class="select" name="reporter">' + (st.ch === 'monitoring' ? '<option value="">monitoring (bez osoby)</option>' : '') +
        '<optgroup label="Kontakty umowy ' + esc(ct.id) + '">' + contacts.map(function (c) { return '<option value="' + c.person + '"' + (st.ch !== 'monitoring' && c.person === 'person:' + MAIL.from ? ' selected' : '') + '>' + esc(c.name) + ' · ' + esc(c.role) + '</option>'; }).join('') + '</optgroup>' +
        '<optgroup label="Inne osoby firmy (Kontakty)">' + others.map(function (x) { return '<option value="person:' + x.id + '">' + esc(x.name) + ' · ' + esc(x.title) + '</option>'; }).join('') + '</optgroup></select>' +
        '<span class="pj-form-hint">Osoby firmy ' + esc(cl.short) + ' z Kontaktów; rola z umowy decyduje, kto dostaje potwierdzenia i eskalacje.</span>' +
        '<label>Instalacja</label><select class="select" name="install">' + installs.map(function (i) { return '<option value="' + i.id + '"' + (i.env === 'produkcja' ? ' selected' : '') + '>' + esc(i.env) + ' · NextApp ' + esc(i.version) + '</option>'; }).join('') + '</select>' +
        '<label>Tytuł</label><input class="input" name="title" ' + (isMail() ? 'value="Alarmy temperatury ze strefy A docierają z opóźnieniem 15-20 min"' : 'value="" placeholder="Co nie działa, jednym zdaniem"') + '>' +
        '<label>Opis</label><textarea class="textarea" name="desc" rows="4"' + (isMail() ? '>Od rana alarmy przekroczenia temperatury z czujników serwerowni A docierają do NextApp z opóźnieniem 15-20 minut (09:40 przekroczenie 27°C w rzędzie A3, alarm 09:58). Serwerownia B działa normalnie. Operatorzy dyżuru sprawdzają temperaturę ręcznie co 15 minut.' : ' placeholder="Objawy, zakres, obejście">') + '</textarea></div>' +
        '<section class="p15n-q"><div class="pj-sec-title">' + icon('flag') + 'Kwalifikacja z macierzy umowy<span class="pj-spacer"></span><span class="p15n-p">' + PJ.prio(p) + '</span></div><div data-p15n="mx">' + matrixHtml(st.sel, DRAFT) + '</div></section>' +
        '<section class="p15n-q"><div class="pj-sec-title">' + icon('timer') + 'Terminy ' + p + ' z planu ' + esc(D.plans[ct.plan].name) + '</div>' + targetsHtml(ct, p, D.NOW) +
        '<div class="p15-note">Zegar startuje od przyjęcia: teraz ' + D.NOW.slice(11) + ' (wiadomość wpłynęła ' + MAIL.at.slice(11) + '). Kalendarz umowy: ' + esc(D.calendars[cal].label) + '.</div></section>' +
        '<section class="p15n-q p15n-after"><div class="pj-sec-title">' + icon('check-circle') + 'Po przyjęciu</div>' +
        '<div class="p15n-line">' + icon('activity') + '<span>' + (st.ch === 'email' ? 'E-mail' : st.ch === 'telefon' ? 'Notatka z rozmowy' : 'Alarm') + ' zapisze się jako aktywność w <b>' + esc(maint.fullName) + '</b>' + (st.ch === 'email' ? ' (z załącznikami: ' + MAIL.attachments.length + ')' : '') + ' · <a class="pj-link" href="p32-aktywnosci.html?projekt=' + proj.id + '">Aktywności</a></span></div>' +
        '<div class="p15n-line">' + icon('workflow') + '<span>Krok Kwalifikacja → Diagnoza: regułę kroku spełnia ' + esc(lead.name) + ' (developer, obciążenie ' + lead.load + '%)</span></div>' +
        '<label class="p15-opt is-inline"><input type="checkbox" name="ack" checked><span>Wyślij potwierdzenie przyjęcia z numerem ' + esc(key) + ' i terminem reakcji</span></label></section>';
    }
    function doneHtml(r) {
      var defs = targetsOf(ct, r.p).filter(function (t) { return t.min !== null; }).map(function (t) { return t.min === 'release' ? { label: t.label, cal: t.cal, due: nextRelease().planned + 'T16:00', start: D.NOW } : { label: t.label, cal: t.cal, target: t.min, due: dueOf(t, D.NOW), start: D.NOW }; });
      return '<div class="p15n-done"><div class="p15n-done-head">' + icon('check-circle') + '<span class="cell-2"><span class="cell-title">Przyjęto ' + esc(key) + ' · ' + esc(r.title) + '</span><span class="cell-sub">' + esc(cl.name) + ' · ' + r.p + ' · zgłasza ' + esc(r.reporter) + ' · ' + CHANNEL[st.ch] + ' · ' + D.NOW.slice(11) + '</span></span></div>' +
        '<div class="pj-clocks">' + defs.map(function (d) { return '<div class="pj-clock-card"><span class="pj-clock-l">' + esc(d.label) + '</span>' + PJ.clock(d) + '<span class="due">termin ' + F.dt(d.due) + '</span></div>'; }).join('') + '</div>' +
        '<ul class="p15n-done-list"><li>' + icon('activity') + (st.ch === 'email' ? 'E-mail' : st.ch === 'telefon' ? 'Notatka z rozmowy' : 'Alarm') + ' zapisany jako aktywność w ' + esc(maint.fullName) + '</li>' +
        (r.ack ? '<li>' + icon('mail') + 'Potwierdzenie przyjęcia wysłane: ' + esc(r.ackTo) + '</li>' : '') + '<li>' + icon('workflow') + 'Krok Diagnoza: ' + esc(lead.name) + '</li><li>' + icon('timer') + 'Zegar reakcji liczy od ' + D.NOW.slice(11) + '</li></ul>' +
        '<div class="pj-box-acts"><a class="btn btn-sm" href="p15-sla.html">' + icon('gauge') + 'Pulpit SLA</a><button class="btn btn-sm" type="button" data-p15n-task>' + icon('check-square') + (r.taskKey ? 'Zadanie ' + r.taskKey : 'Utwórz zadanie ze zgłoszenia') + '</button><button class="btn btn-sm" type="button" data-p15n-next>' + icon('plus') + 'Zarejestruj następne</button></div></div>';
    }
    tool.innerHTML = '<a class="btn btn-ghost btn-sm" href="p15-sla.html">' + icon('arrow-l') + 'Pulpit SLA</a><span class="pj-toolbar-meta">skrzynka ' + esc(MAIL.to) + ' · Koordynator zgłoszeń: ' + esc(D.person('rk').name) + '</span><span class="pj-toolbar-spacer"></span>' +
      '<button class="btn btn-primary" type="button" data-p15n-go>' + icon('check') + '<span class="pj-btn-text">Przyjmij zgłoszenie</span></button>';
    var queue = D.tickets.filter(function (t) { return t.isNew; });
    body.innerHTML = '<div class="p15n"><section class="p15n-src"><div class="p15n-src-head"><div class="segmented" role="group" aria-label="Kanał przyjęcia">' + ['email', 'telefon', 'monitoring'].map(function (c) { return '<button type="button" data-p15n-ch="' + c + '"' + (c === st.ch ? ' class="active" aria-pressed="true"' : ' aria-pressed="false"') + '>' + icon({ email: 'mail', telefon: 'phone', monitoring: 'activity' }[c]) + CHANNEL[c] + '</button>'; }).join('') + '</div><span class="pj-muted p15n-small">kanał przyjęcia</span></div>' +
      '<div data-p15n="src">' + srcHtml() + '</div>' +
      '<div class="pj-sec-title p15n-qh">' + icon('inbox') + 'Czeka na kwalifikację<span class="n">' + queue.length + '</span></div>' + queue.map(function (t) { return PJ.rowHtml('ticket:' + t.key); }).join('') + '</section>' +
      '<section class="p15n-form-wrap" data-p15n="form">' + formHtml() + '</section></div>';
    PJ.hydrate(body);
    var formHost = body.querySelector('[data-p15n="form"]');
    function repaintForm() { var keep = {}; formHost.querySelectorAll('[name]').forEach(function (n) { if (n.name !== 'reporter') keep[n.name] = n.type === 'checkbox' ? n.checked : n.value; }); formHost.innerHTML = formHtml(); Object.keys(keep).forEach(function (k) { var n = formHost.querySelector('[name="' + k + '"]'); if (n) { if (n.type === 'checkbox') n.checked = keep[k]; else n.value = keep[k]; } }); PJ.hydrate(formHost); }
    body.addEventListener('click', function (e) {
      var b;
      if ((b = e.target.closest('[data-mx]')) && !st.done) { st.sel = b.getAttribute('data-mx').split(':').map(Number); repaintForm(); return; }
      if ((b = e.target.closest('[data-p15n-ch]')) && !st.done) {
        if (b.getAttribute('aria-disabled') === 'true') return;
        st.ch = b.getAttribute('data-p15n-ch');
        body.querySelectorAll('[data-p15n-ch]').forEach(function (x) { var on = x === b; x.classList.toggle('active', on); x.setAttribute('aria-pressed', String(on)); });
        body.querySelector('[data-p15n="src"]').innerHTML = srcHtml(); PJ.hydrate(body.querySelector('[data-p15n="src"]')); repaintForm(); return;
      }
      if ((b = e.target.closest('[data-p15n-att]'))) { PJ.toast('Załącznik ' + b.getAttribute('data-p15n-att') + ' dołączy się do zgłoszenia i do aktywności', { icon: 'paperclip', tone: 'info' }); return; }
      if (e.target.closest('[data-p15n-next]')) { location.href = 'p15-sla.html?scene=nowe'; }
      if (e.target.closest('[data-p15n-task]') && st.done) { if (st.done.taskKey) location.href = 'p06-zadanie.html?zadanie=' + st.done.taskKey; else taskFromTicketWindow(); }
    });
    body.addEventListener('change', function (e) {
      if (e.target.name !== 'contract' || st.done) return;
      bind(e.target.value);
      body.querySelectorAll('[data-p15n-ch]').forEach(function (x) { var on = x.getAttribute('data-p15n-ch') === st.ch; x.classList.toggle('active', on); x.setAttribute('aria-pressed', String(on)); if (x.getAttribute('data-p15n-ch') === 'email') { if (isMail()) x.removeAttribute('aria-disabled'); else { x.setAttribute('aria-disabled', 'true'); x.setAttribute('data-tip', 'Wiadomość w skrzynce jest od Energetyki'); } } });
      body.querySelector('[data-p15n="src"]').innerHTML = srcHtml(); PJ.hydrate(body.querySelector('[data-p15n="src"]'));
      formHost.innerHTML = formHtml(); PJ.hydrate(formHost);
      PJ.toast('Umowa ' + ct.id + ': zgłoszenie dostanie numer ' + key + ' w ' + maint.fullName, { tone: 'info' });
    });
    tool.querySelector('[data-p15n-go]').addEventListener('click', function (e) {
      if (st.done || e.currentTarget.getAttribute('aria-disabled') === 'true') return;
      var f = function (n) { var el = formHost.querySelector('[name="' + n + '"]'); return el ? (el.type === 'checkbox' ? el.checked : el.value.trim()) : ''; };
      if (!f('title')) { formHost.querySelector('[name="title"]').focus(); PJ.toast('Wpisz tytuł zgłoszenia', { tone: 'warn' }); return; }
      var rep = f('reporter'), repP = rep ? D.entity(rep) : null, tech = contacts.filter(function (c) { return c.role === 'techniczny'; })[0];
      var r = { title: f('title'), p: MATRIX[st.sel[0]][st.sel[1]], reporter: repP ? repP.name : 'monitoring', ack: f('ack'), ackTo: repP ? repP.name : tech.name };
      st.done = r;
      D.addTicket({ key: key, client: cl.id, p: r.p, title: r.title, o: { channel: st.ch, reported: D.NOW, step: 'diagnoza', who: lead.id, coordinator: 'rk', release: nextRelease().v } });
      var saved = formHost.innerHTML;
      formHost.innerHTML = doneHtml(r); PJ.hydrate(formHost);
      var btn = tool.querySelector('[data-p15n-go]');
      btn.setAttribute('aria-disabled', 'true'); btn.setAttribute('data-tip', key + ' jest już przyjęte');
      PJ.toast('Przyjęto ' + key + ' (' + r.p + '): zegar reakcji startuje ' + D.NOW.slice(11) + '; ' + (st.ch === 'email' ? 'e-mail' : st.ch === 'telefon' ? 'notatka' : 'alarm') + ' zapisany jako aktywność', { undo: function () {
        D.removeTicket(key); st.done = null; formHost.innerHTML = saved; PJ.hydrate(formHost); btn.removeAttribute('aria-disabled'); btn.removeAttribute('data-tip');
      } });
    });
  }

  // Empty state of a project without the module: points to the subprojects that carry SLA and to the organisation dashboard
  function noModuleScreen() {
    var root = scopeP.parent || scopeP.id, carriers = D.projects.filter(function (x) { return x !== scopeP && (x.parent === root || x.id === root) && x.modules.indexOf('sla') >= 0; });
    tool.innerHTML = '<span class="pj-toolbar-title">Umowa i SLA</span><span class="pj-toolbar-spacer"></span>';
    body.innerHTML = '<div class="pj-empty">' + icon('gauge') + '<b>Projekt ' + esc(scopeP.fullName) + ' nie ma modułu Umowa i SLA</b>' +
      '<span>' + (scopeP.template === 'realizacja' ? 'Wdrożeniowa część umowy (kamienie odbioru, faktury) jest w module <a class="pj-link" href="p33-finanse.html?projekt=' + scopeP.id + '">Finanse</a>. ' : '') + 'Zgłoszenia pod SLA i umowa serwisowa leżą w projektach utrzymania klienta' + (carriers.length ? ': ' + carriers.map(function (x) { return esc(x.fullName); }).join(', ') : ' utrzymania, których ten klient jeszcze nie ma') + '.</span>' +
      '<div class="pj-actions">' + carriers.map(function (x) { return '<a class="btn btn-primary btn-sm" href="p15-sla.html?projekt=' + x.id + '">' + icon('gauge') + esc(x.fullName) + '</a>'; }).join('') +
      '<a class="btn btn-sm" href="p15-sla.html">' + icon('briefcase') + 'Pulpit SLA wszystkich klientów</a>' +
      '<a class="btn btn-sm" href="p04-ustawienia.html?projekt=' + scopeP.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>';
  }

  if (noModule) noModuleScreen();
  else if (sc.scene === 'zgloszenie') { PJ.setNav('org:sla'); ticketScene(); }
  else if (sc.scene === 'raport') reportScene();
  else if (sc.scene === 'nowe') newScene();
  else {
    dashboard();
    if (sc.scene === 'zamknij') {
      // ?klucz= closes the ticket chosen in a menu on another screen (default: EC-116 of the scene)
      var ck = sc.param('klucz') && D.ticket(sc.param('klucz')) ? sc.param('klucz') : 'EC-116';
      var row = body.querySelector('.p15-row[data-ticket="' + ck + '"]');
      if (row) row.classList.add('is-active');
      showTicket(ck);
      closeTicketWindow(ck);
    }
  }
})();
