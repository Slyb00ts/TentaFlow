// ===== File: p13.js - P13 Procedury: library of procedures, diagram with the deadline legend, instances in progress =====
// The diagram is the shared viewer of pj.js (PJ.diagramView, PJ.procLegendHtml, PJ.bindProcLegend); deadlines come from
// PJ_DATA.procedures[].terms. ?rola=wlasciciel signs in the process owner, who may open the editor.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var SCENE_PROC = { rozwoj: 'rozwoj-funkcji', blad: 'obsluga-bledu', sla: 'zgloszenie-sla', podatnosc: 'podatnosc', incydent: 'incydent', wydanie: 'wydanie', akceptacja: 'akceptacja-budzetu' };
  var PROC_SCENE = {};
  Object.keys(SCENE_PROC).forEach(function (k) { PROC_SCENE[SCENE_PROC[k]] = k; });
  var owner = sc.rola === 'wlasciciel';
  var ownerPerson = D.people.filter(function (x) { return x.functions.indexOf('Właściciel procesów') >= 0; })[0];
  if (owner) PJ.setMe(ownerPerson.id);
  var procId = SCENE_PROC[sc.scene] || 'zgloszenie-sla';
  var body = doc.querySelector('[data-p13="body"]');
  var GAPS = [
    ['Przydział kroku do funkcji projektu', 'Tory są tylko rysunkiem; bez stałego wykonawcy zadanie dostaje inicjator instancji.', ['rozwoj-funkcji', 'obsluga-bledu', 'zgloszenie-sla']],
    ['Rozdział obowiązków', 'Silnik nie zna wykonawcy zadania; zatwierdzający pochodzi z formularza.', ['wydanie']],
    ['Timery tylko o stałej wartości', 'Terminy CRA liczone od wejścia do podprocesu, nie od powzięcia wiedzy; miesiąc jako 28 dni.', ['podatnosc', 'incydent', 'obsluga-bledu']],
    ['Brak pauzowalnego zegara SLA', 'Cele SLA są wiadomościami od usługi zegara z kalendarzem umowy, której jeszcze nie ma.', ['zgloszenie-sla']],
    ['Brak podprocesów zdarzeniowych', '„Termin przeliczony” powtarza się na każdej fazie.', ['zgloszenie-sla']],
    ['Wysyłka tylko do procesów', 'E-mail do klienta, ENISA i upstream to zadania bez implementacji.', ['zgloszenie-sla', 'podatnosc', 'incydent']],
    ['Brak rozgłoszenia wiadomości z korelacją', '„Wydanie opublikowane” to cztery osobne wysyłki.', ['wydanie']],
    ['Cele wiadomości przez UUID definicji', 'W plikach są identyfikatory zastępcze do podmiany przy instalacji.', []],
    ['Poufność instancji', 'Silnik nie wymusza modelu lokalnego ani widoczności instancji.', ['podatnosc', 'incydent']],
    ['Powiązanie instancji z zadaniem', 'Brak klucza biznesowego instancji; klucz zadania to zwykła zmienna.', []],
    ['Zadania użytkownika bez formularza', 'Pola wynikają z mapowania wyjść, bez instrukcji dla osoby.', []],
    ['Wiele źródeł startu nie łączy się', 'PSIRT ma jeden start z polem source.', ['podatnosc']],
    ['Zadania usług do 600 s', 'Długie skany są zleceniem i odbiorem wiadomości scan.finished.', ['rozwoj-funkcji', 'wydanie']],
    ['Limity CEL', 'Wyrażenie do 512 znaków, skrypt do 64 węzłów.', []],
    ['DI i Camunda Modeler', 'Osobna płaszczyzna kolaboracji; bez pul zewnętrznych w Camunda Modeler.', []]
  ];

  // ----- instances of a procedure -----
  function taskRisk(t) {
    var hot = (t.resolves || []).map(D.ticket).filter(function (x) { return x && (x.risk === 'zagrozone' || x.risk === 'przekroczone'); })[0];
    if (hot) return ['warn', 'zagrożone: ' + hot.key];
    if (t.due && t.due <= '2026-12-04') return ['warn', 'termin ' + F.date(t.due)];
    return ['ok', t.due ? 'termin ' + F.date(t.due) : 'bez terminu'];
  }
  var RISK = { zagrozone: 'warn', przekroczone: 'bad', pauza: 'muted', ok: 'ok' };
  function instances(pid) {
    var list = [];
    if (pid === 'rozwoj-funkcji' || pid === 'obsluga-bledu') {
      D.tasks.filter(function (t) { return t.proc === pid && t.type !== 'epic' && t.step !== 'gotowe'; }).forEach(function (t) {
        var r = taskRisk(t);
        list.push({ ref: 'task:' + t.key, key: t.key, title: t.title, step: t.step, who: t.who, tone: r[0], text: r[1], conf: t.conf, due: t.due || '9999', deadline: PJ.stepLabel(pid, t.step) + (t.due ? ' · termin ' + F.date(t.due) : '') });
      });
    } else if (pid === 'zgloszenie-sla') {
      D.tickets.forEach(function (t) {
        var c = t.clocks, def = c.resolve.na ? c.reaction : (c.workaround && !c.workaround.na && !c.workaround.met ? c.workaround : c.resolve);
        list.push({ ref: 'ticket:' + t.key, key: t.key, title: t.title, step: t.step, who: t.who, tone: RISK[t.risk], clock: def, due: def.due || '9999', client: D.client(t.client).short, prio: t.p,
          deadline: PJ.stepLabel(pid, t.step) + (c.resolve.due ? ' · rozwiązanie do ' + F.dt(c.resolve.due) : '') });
      });
    } else if (pid === 'podatnosc') {
      D.psirt.forEach(function (p) {
        var def = p.clocks.report || p.clocks.ack, c = D.time.clock(def);
        list.push({ ref: 'psirt:' + p.key, key: p.key, title: p.title, step: p.step, who: p.lead, tone: p.exploited ? 'warn' : c.status === 'met' ? 'ok' : c.status, clock: def, conf: true, due: def.due, deadline: PJ.stepLabel(pid, p.step) + (p.clocks.report ? ' · termin ' + F.dt(p.clocks.report.due) : '') });
      });
    } else if (pid === 'wydanie') {
      var STEP = { '2.5.0': 'bramka-bezpieczenstwa', '2.4.4': 'kandydat' };
      D.releases.filter(function (r) { return r.state === 'stabilizacja' || r.state === 'planowane'; }).forEach(function (r) {
        var wait = (r.gates || []).filter(function (g) { return g.state === 'czeka'; })[0];
        var sec = (r.gates || []).filter(function (g) { return g.id === 'bezpieczenstwo' && g.state === 'czeka'; })[0];
        list.push({ ref: 'release:' + r.v, key: r.v, title: (r.product === 'tentaflow' ? 'TentaFlow ' : 'NextApp ') + r.v + ' (' + r.type + ')', step: STEP[r.v] || 'kandydat', who: STEP[r.v] === 'bramka-bezpieczenstwa' ? 'jm' : (r.lead || r.author), tone: sec ? 'warn' : 'ok', text: sec ? 'bramka czeka: F-1042' : wait ? wait.note || 'planowane' : 'planowane', due: r.planned, deadline: PJ.stepLabel(pid, STEP[r.v] || 'kandydat') + ' · wydanie ' + F.date(r.planned) });
      });
    } else if (pid === 'akceptacja-budzetu') {
      // an offer waiting for the budget approval: the approver, the reminder after 1 working day, the escalation after 3
      D.offers.filter(function (o) { return o.approval && o.approval.state === 'czeka'; }).forEach(function (o) {
        var dl = D.deal(o.deal), due = dl && dl.next && dl.next.due ? dl.next.due : '2026-12-07';
        list.push({ ref: 'offer:' + o.id, key: 'Oferta ' + o.version, title: (dl ? dl.title : 'Oferta') + ' · ' + F.int(o.revenue) + ' zł', step: 'akceptacja', who: o.approval.approver, tone: 'warn',
          text: 'termin ' + F.date(due), due: due, client: dl ? D.client(String(dl.company).replace('company:', '')).short : '', deadline: 'Akceptacja budżetu · od ' + F.dt(o.approval.since) + ' · termin ' + F.date(due) });
      });
    }
    var ORDER = { bad: 0, warn: 1, ok: 2, muted: 3, pause: 3 };
    list.sort(function (a, b) { return (ORDER[a.tone] - ORDER[b.tone]) || (a.due < b.due ? -1 : a.due > b.due ? 1 : 0); });
    return list;
  }

  // ----- render -----
  var state = { proc: procId, sel: null, query: '' }, viewer = null, list = [];
  function libHtml() {
    return D.procedures.map(function (p) {
      var n = D.facts.procedures[p.id];
      return '<button class="p13-lib-item' + (p.id === state.proc ? ' is-on' : '') + '" type="button" data-proc="' + p.id + '" aria-pressed="' + (p.id === state.proc) + '">' +
        '<span class="p13-lib-ico">' + icon('workflow') + '</span><span class="p13-lib-txt"><span class="p13-lib-name">' + esc(p.name) + (p.mandatory ? '<span class="p13-lock" data-tip="Procedura obowiązkowa: zmienia ją tylko właściciel procesów organizacji">' + icon('lock') + '</span>' : '') + '</span>' +
        '<span class="p13-lib-sub">' + esc(p.version) + (p.retired ? ' (wycofana)' : '') + ' · dla: ' + esc(p.for) + ((p.copies || []).length ? ' · kopie: ' + p.copies.map(function (c) { return D.project(c.project).key || D.project(c.project).name; }).join(', ') : '') + '</span></span><span class="p13-lib-n' + (n ? '' : ' is-zero') + '" data-bind="procedures.' + p.id + '" data-tip="instancji w toku">' + n + '</span></button>';
    }).join('');
  }
  // engine gaps are a note for the process owner only (?rola=wlasciciel), not part of the user's view
  function gapsHtml(cls) {
    if (!owner) return '';
    return '<details class="p13-gaps ' + cls + '"><summary>' + icon('info') + '<span>Luki silnika</span><span class="p13-gaps-n">' + GAPS.length + '</span>' + icon('chevron-d', 'p13-gaps-chev') + '</summary>' +
      '<div class="p13-gaps-body"><p>Dla właściciela procesów: obejścia w modelach, których silnik dziś nie wykonuje sam. Żadna luka nie jest udawana.</p><ol>' +
      GAPS.map(function (g) { var hit = g[2].indexOf(state.proc) >= 0; return '<li' + (hit ? ' class="is-hit"' : '') + '><b>' + esc(g[0]) + (hit ? ' <span class="st info no-dot">ta procedura</span>' : '') + '</b><span>' + esc(g[1]) + '</span></li>'; }).join('') +
      '</ol><a class="pj-link" href="procesy/README.md" target="_blank" rel="noopener">Pełny opis i propozycje: procesy/README.md</a></div></details>';
  }
  function instHtml(it, i) {
    var meta = it.clock ? PJ.clock(it.clock) : PJ.st(it.tone, it.text);
    return '<div class="p13-inst' + (state.sel === it.ref ? ' is-on' : '') + '" role="button" tabindex="0" data-inst="' + i + '"><span class="p13-inst-top">' + (it.prio ? PJ.prio(it.prio) : '') + '<span class="pj-key">' + esc(it.key) + '</span>' + (it.conf ? icon('lock', 'p13-inst-lock') : '') +
      (it.client ? '<span class="p13-inst-client">' + esc(it.client) + '</span>' : '') + '<span class="pj-spacer"></span>' + (it.clock && it.tone !== 'ok' && it.tone !== 'met' ? PJ.st(it.tone === 'muted' ? 'muted' : it.tone, it.tone === 'muted' ? 'pauza' : it.tone === 'bad' ? 'przekroczone' : 'zagrożone') : '') +
      '<button class="pj-icon-btn is-sm p13-inst-more" type="button" data-menu="item" data-ref="' + esc(it.ref) + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></span>' +
      '<span class="p13-inst-title">' + esc(it.title) + '</span><span class="p13-inst-foot">' + PJ.avatar(it.who, { size: 'sm' }) + '<span class="p13-inst-step">' + esc(PJ.stepLabel(state.proc, it.step)) + '</span><span class="pj-spacer"></span>' + meta + '</span></div>';
  }
  function renderInstances() {
    var host = body.querySelector('[data-p13="inst"]'), q = PJ.fold(state.query.trim());
    var total = D.facts.procedures[state.proc], shown = list.filter(function (it) { return !q || PJ.fold(it.key + ' ' + it.title + ' ' + (it.client || '')).indexOf(q) >= 0; });
    var p = D.proc(state.proc);
    var head = '<header class="pj-panel-head">' + icon('activity') + '<span class="pj-panel-title">Instancje w toku</span><span class="pj-panel-count" data-bind="procedures.' + state.proc + '">' + total + '</span></header>';
    var inner;
    if (!total) inner = '<div class="pj-empty">' + icon('check-circle') + '<b>Brak instancji w toku</b><span>' + (state.proc === 'incydent' ? 'Ostatni poważny incydent INC-2026-003 zamknięto 20.11; wszystkie terminy CRA dotrzymane.' : 'Nic nie biegnie tą procedurą.') + '</span>' +
      (state.proc === 'incydent' ? '<div class="pj-actions"><a class="btn btn-sm" href="p12-psirt.html?scene=incydent">' + icon('shield-alert') + 'INC-2026-003</a></div>' : '') + '</div>';
    else if (!shown.length) inner = '<div class="pj-empty">' + icon('search') + '<b>Nic nie pasuje</b><span>Zmień tekst wyszukiwania.</span></div>';
    else inner = shown.map(function (it) { return instHtml(it, list.indexOf(it)); }).join('') +
      (list.length < total && !q ? '<div class="pj-panel-note">Pozostałe ' + (total - list.length) + ' ' + PJ.plural(total - list.length, 'instancja jest', 'instancje są', 'instancji jest') + ' w projekcie TentaFlow. <button class="pj-link" type="button" data-p13="tf">Pokaż</button></div>' : '');
    host.innerHTML = head + '<div class="pj-panel-body">' + inner + '</div><div class="p13-inst-foot-note">' + (p.mandatory ? icon('lock') + 'Obowiązkowa w całej organizacji' : icon('copy') + 'Projekt może mieć własną kopię') + '</div>';
    PJ.hydrate(host);
  }
  function selBar(it) {
    var bar = body.querySelector('[data-p13="sel"]');
    if (!it) { bar.hidden = true; bar.innerHTML = ''; return; }
    bar.hidden = false;
    bar.innerHTML = '<span class="pj-key">' + esc(it.key) + '</span><span class="p13-sel-step">' + esc(PJ.stepLabel(state.proc, it.step)) + '</span><span class="pj-muted">' + esc(it.who ? (D.person(it.who) || {}).name || '' : 'nieprzypisane') + '</span>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-p13="sel-open">' + icon('panel-right') + 'Szczegóły</button><button class="pj-icon-btn is-sm" type="button" data-p13="sel-clear" aria-label="Wyczyść zaznaczenie" data-tip="Wyczyść zaznaczenie">' + icon('x') + '</button>';
  }
  function select(i, o) {
    o = o || {};
    var it = list[i];
    if (!it) return;
    state.sel = it.ref;
    body.querySelectorAll('.p13-inst').forEach(function (n) { n.classList.toggle('is-on', +n.getAttribute('data-inst') === i); });
    selBar(it);
    if (viewer) viewer.highlight(it.step, { deadline: it.deadline, anim: o.anim !== false });
    if (o.ctx !== false) PJ.showEntity(it.ref, { open: false });
  }
  function clearSel() {
    state.sel = null;
    body.querySelectorAll('.p13-inst.is-on').forEach(function (n) { n.classList.remove('is-on'); });
    selBar(null);
    if (viewer) viewer.clear();
  }
  // The chain procedure -> task type -> board steps: the types that start this procedure are routed in project settings.
  function usedByHtml(p) {
    var types = Object.keys(D.taskTypes.proc).filter(function (k) { return D.taskTypes.proc[k] === p.id; }).map(function (k) { return D.typeLabel[k]; });
    var txt = types.length ? 'Zadania typu ' + types.map(function (t) { return '<b>' + esc(t) + '</b>'; }).join(', ') + ' idą tą procedurą; jej kroki to kolumny tablicy zadań. ' : (p.mandatory ? 'Procedura obowiązkowa (CRA): uruchamia ją zgłoszenie, nie typ zadania. ' : 'Żaden typ zadania nie startuje tej procedury. ');
    return '<div class="p13-dsub p13-dused">' + txt + '<a class="pj-link" href="p04-ustawienia.html?scene=procedury">Przypisz do typu zadania w Ustawieniach projektu</a></div>';
  }
  // who gets each step and why: the rule sits in the procedure definition and the task card reads the same one (PJ.stepRule)
  function rulesHtml(p) {
    return '<details class="p13-rules"><summary>' + icon('users') + 'Kto dostaje krok i dlaczego</summary><dl class="pj-props">' + p.steps.map(function (s) { return '<dt>' + esc(s.label) + '</dt><dd>' + esc(s.fn) + ' <span class="pj-muted">· ' + esc(s.rule) + '</span></dd>'; }).join('') + '</dl></details>';
  }
  function renderCenter() {
    var p = D.proc(state.proc), center = body.querySelector('[data-p13="center"]');
    center.innerHTML = '<header class="p13-dhead"><div class="p13-dtitle"><h3>' + esc(p.name) + '</h3><span class="pj-key">' + esc(p.version) + '</span>' + (p.mandatory ? PJ.st('conf', 'obowiązkowa', 'lock') : PJ.st('muted', 'biblioteka organizacji')) + '</div>' +
      '<div class="p13-dsub">dla: ' + esc(p.for) + ' · <a class="pj-link" href="procesy/' + p.file + '.bpmn" target="_blank" rel="noopener">' + p.file + '.bpmn</a></div>' + usedByHtml(p) + rulesHtml(p) + '</header>' +
      '<div class="p13-dwrap"><div class="p13-dv" data-p13="dv"></div><div class="p13-sel pj-float" data-p13="sel" hidden></div></div>' + PJ.procLegendHtml(state.proc);
    viewer = PJ.diagramView(center.querySelector('[data-p13="dv"]'), state.proc, {});
    PJ.bindProcLegend(center, state.proc, viewer);
  }
  (function () {
    var spacer = doc.querySelector('.pj-toolbar .pj-toolbar-spacer');
    if (!spacer) return;
    spacer.insertAdjacentHTML('beforebegin', '<button class="btn btn-ghost btn-sm p13-pick" type="button" data-p13="pick" data-menu="p13-procs" aria-haspopup="menu">' + icon('workflow') + '<span class="p13-pick-name"></span>' + icon('chevron-d') + '</button>');
  })();
  PJ.registerMenu('p13-procs', function () {
    return [{ header: 'Procedury organizacji' }].concat(D.procedures.map(function (p) { return { label: p.name, icon: 'workflow', end: String(D.facts.procedures[p.id]), checked: p.id === state.proc, run: function () { setProc(p.id); } }; }));
  });
  function setProc(id, o) {
    o = o || {};
    state.proc = id; state.sel = null;
    list = instances(id);
    body.querySelector('[data-p13="lib"]').innerHTML = libHtml();
    body.querySelectorAll('[data-p13="gaps"]').forEach(function (h) { h.innerHTML = gapsHtml(h.getAttribute('data-where')); });
    renderCenter();
    renderInstances();
    var p = D.proc(id);
    // the name and version stand above the diagram; the toolbar keeps only what is not there
    doc.querySelector('[data-p13="meta"]').textContent = '';
    var pick = doc.querySelector('[data-p13="pick"] .p13-pick-name');
    if (pick) pick.textContent = p.name;
    if (o.url !== false) { try { history.replaceState(null, '', '?scene=' + PROC_SCENE[id] + (owner ? '&rola=wlasciciel' : '')); } catch (e) { /* no history for file:// in some browsers */ } }
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === PROC_SCENE[id]); });
    if (list.length) select(0, { anim: false, ctx: false });
    var on = body.querySelector('.p13-lib-item.is-on'), strip = body.querySelector('[data-p13="lib"]');
    if (on && strip.scrollWidth > strip.clientWidth) strip.scrollLeft = on.offsetLeft - strip.clientWidth / 2 + on.offsetWidth / 2;
    PJ.ui.set('proc', id);
  }

  body.innerHTML = '<div class="p13"><aside class="p13-lib-col"><div class="p13-col-title">Biblioteka organizacji</div><nav class="p13-lib" data-p13="lib" aria-label="Procedury"></nav><div data-p13="gaps" data-where="in-lib"></div></aside>' +
    '<section class="p13-center" data-p13="center" aria-label="Diagram procedury"></section>' +
    '<aside class="p13-inst-col"><section class="pj-panel p13-inst-panel" data-p13="inst"></section><div data-p13="gaps" data-where="in-inst"></div></aside></div>';

  body.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-proc]'))) { if (b.getAttribute('data-proc') !== state.proc) setProc(b.getAttribute('data-proc')); else PJ.showEntity('proc:' + state.proc); return; }
    if (e.target.closest('.p13-inst-more')) return;
    if ((b = e.target.closest('.p13-inst'))) { select(+b.getAttribute('data-inst')); return; }
    if ((b = e.target.closest('[data-p13="sel-open"]'))) { if (state.sel) PJ.showEntity(state.sel); return; }
    if ((b = e.target.closest('[data-p13="sel-clear"]'))) { clearSel(); return; }
    if ((b = e.target.closest('[data-p13="tf"]'))) { PJ.setProject('tentaflow'); PJ.toast('Panel projektu: TentaFlow. Instancje tej procedury są w jego Zadaniach.', { tone: 'info' }); }
  });
  body.addEventListener('keydown', function (e) {
    var it = e.target.closest && e.target.closest('.p13-inst');
    if (!it || e.target !== it) return;
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); select(+it.getAttribute('data-inst')); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); var n = e.key === 'ArrowDown' ? it.nextElementSibling : it.previousElementSibling; if (n && n.classList.contains('p13-inst')) { n.focus(); select(+n.getAttribute('data-inst')); } }
  });
  doc.querySelector('[data-p13="search"]').addEventListener('input', function (e) { state.query = e.target.value; renderInstances(); });

  // ----- primary action: only the process owner edits; the editor opens in a new tab with a hint -----
  var edit = doc.querySelector('[data-p13="edit"]');
  if (!owner) { edit.setAttribute('aria-disabled', 'true'); edit.setAttribute('data-tip', 'Wymaga funkcji Właściciel procesów (' + ownerPerson.name + ')'); }
  edit.addEventListener('click', function () {
    if (edit.getAttribute('aria-disabled') === 'true') return;
    PJ.openTab({ ref: 'proc:' + state.proc });
  });
  // ----- the owner's version operations: a copy for one project, retiring a version -----
  var OWNER_ONLY = 'Wymaga funkcji Właściciel procesów (' + ownerPerson.name + ')';
  PJ.registerMenu('p13-proc', function () {
    var p = D.proc(state.proc);
    return [{ header: p.name + ' ' + p.version },
      { label: 'Utwórz kopię dla projektu…', icon: 'copy', disabled: !owner ? OWNER_ONLY : p.mandatory ? 'Procedura obowiązkowa w całej organizacji: projekt nie może mieć własnej kopii' : undefined, run: copyWindow },
      { label: 'Wycofaj wersję ' + p.version + '…', icon: 'archive', disabled: !owner ? OWNER_ONLY : undefined, run: function () { retireWindow(null); } },
      OLD[p.id] && !OLD[p.id].retired ? { label: 'Wycofaj wersję ' + OLD[p.id].v + ' (zastąpiona)…', icon: 'archive', disabled: !owner ? OWNER_ONLY : undefined, run: function () { retireWindow(OLD[p.id]); } } : null,
      { sep: true }, { label: 'Pobierz BPMN', icon: 'download', href: 'procesy/' + p.file + '.bpmn' }].filter(Boolean);
  });
  function copyWindow() {
    var p = D.proc(state.proc), projs = D.projects.filter(function (x) { return !(p.copies || []).some(function (c) { return c.project === x.id; }); });
    var body = '<div class="pj-form"><label>Projekt</label><select class="select" name="proj">' + projs.map(function (x) { return '<option value="' + x.id + '"' + (x.id === PJ.project().id ? ' selected' : '') + '>' + esc(x.fullName || x.name) + '</option>'; }).join('') + '</select>' +
      '<label>Co zmienia kopia</label><textarea class="textarea" name="why" rows="3">Próg akceptacji 300 000 zł zamiast progu roli; zatwierdza Dyrektor Działu Realizacji.</textarea>' +
      '<span class="pj-form-hint">Kopia startuje jako ' + esc(p.version) + ' tego projektu i zmienia się w Flow Builder niezależnie od biblioteki. Instancje w toku zostają na wersji, na której ruszyły.</span></div>';
    var w = PJ.window({ title: 'Kopia procedury dla projektu', icon: 'copy', size: 'sm', body: body,
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p13-copy>' + icon('copy') + 'Utwórz kopię</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p13-copy]').addEventListener('click', function () {
          var pid = bd.querySelector('[name="proj"]').value, why = bd.querySelector('[name="why"]').value.trim(), pr = D.project(pid);
          if (!why) { bd.querySelector('[name="why"]').classList.add('is-invalid'); return; }
          w.close();
          p.copies = (p.copies || []).concat([{ project: pid, why: why, at: D.NOW }]);
          setProc(state.proc, { url: false });
          PJ.toast('Utworzono kopię „' + p.name + '” dla ' + (pr.fullName || pr.name), { undo: function () { p.copies = p.copies.filter(function (c) { return c.project !== pid; }); setProc(state.proc, { url: false }); } });
        });
      } });
  }
  // older published versions still in the library (no instances run on them any more)
  var OLD = { 'zgloszenie-sla': { v: 'v1', note: 'zastąpiona przez v2 01.09.2026' }, 'rozwoj-funkcji': { v: 'v2', note: 'zastąpiona przez v3 01.10.2026' }, 'obsluga-bledu': { v: 'v3', note: 'zastąpiona przez v4 01.10.2026' } };
  // retiring: the only published version with instances in progress is blocked (new objects would have no procedure);
  // an older version without instances retires after typing its name
  function retireWindow(old) {
    var p = D.proc(state.proc), n = old ? 0 : list.length, ver = old ? old.v : p.version, name = p.name + ' ' + ver;
    var block = old ? null : p.mandatory ? 'Procedura obowiązkowa w całej organizacji nie może zostać bez wersji. Opublikuj najpierw nowszą wersję w Flow Builder; wtedy ' + ver + ' da się wycofać.'
      : n ? 'To jedyna opublikowana wersja „' + p.name + '” i ma ' + n + ' ' + PJ.plural(n, 'instancję', 'instancje', 'instancji') + ' w toku. Po wycofaniu nowe obiekty (' + p.for + ') zostałyby bez procedury i bez terminów. Opublikuj najpierw nowszą wersję w Flow Builder.' : null;
    PJ.impactWindow({ title: 'Wycofać ' + name + '?', icon: 'archive', windowIcon: 'archive', name: name, kicker: old ? 'Wersja ' + old.note : 'Wycofanie wersji procedury',
      blocks: block ? [block] : null, blockTitle: 'Wycofanie zablokowane', blockTip: 'Najpierw nowsza wersja procedury',
      gone: [['workflow', 'Wersja ' + ver + ' w bibliotece', old ? 'żadna instancja na niej nie biegnie' : 'nowe instancje nie startują']],
      stays: [['file-text', 'Plik ' + p.file + '.bpmn ' + ver + ' i historia wersji', 'w archiwum procedur'], ['history', 'Zakończone instancje na ' + ver, 'kroki, terminy i historia bez zmian']],
      undo: 'Toast „Cofnij” przywraca wersję w bibliotece.', confirm: 'Wycofaj wersję', confirmIcon: 'archive', typeName: block ? null : name,
      alt: { label: 'Edytuj w Flow Builder', icon: 'edit', run: function () { PJ.openTab({ ref: 'proc:' + state.proc }); } },
      onConfirm: function () {
        if (old) old.retired = true; else p.retired = true;
        setProc(state.proc, { url: false });
        PJ.toast('Wycofano ' + name, { undo: function () { if (old) delete old.retired; else delete p.retired; setProc(state.proc, { url: false }); } });
      } });
  }
  PJ.on('tab', function (id) {
    if (String(id).indexOf('proc:') !== 0) return;
    var host = doc.querySelector('.pj-tabpage .pj-page-body');
    if (!host || host.querySelector('.p13-fb-hint')) return;
    var p = D.proc(id.slice(5));
    host.insertAdjacentHTML('afterbegin', '<div class="pj-box p13-fb-hint"><div class="pj-box-title">' + icon('workflow') + 'Edycja w Flow Builder</div><div class="pj-box-text">Zmiana tworzy wersję roboczą ' + esc(p.name) + ' ' + esc(p.version.replace(/\d+$/, function (n) { return +n + 1; })) + '. Instancje w toku (' + D.facts.procedures[p.id] + ') zostają na ' + esc(p.version) + '; nowa wersja obowiązuje od publikacji.' + (p.mandatory ? ' Procedura obowiązkowa: publikacja wymaga zgody właściciela procesów organizacji.' : '') + '</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm btn-primary" type="button" data-toast="Flow Builder to osobna aplikacja platformy; otwiera ' + esc(p.file) + '.bpmn w edytorze procesów" data-toast-tone="info">' + icon('external') + 'Otwórz Flow Builder</button></div></div>');
  });

  setProc(PJ.ui.get('proc') && !SCENE_PROC[sc.param('scene')] ? PJ.ui.get('proc') : procId, { url: false });
  // the default scene shows the first SLA ticket at risk with its step lit on the drawing
})();
