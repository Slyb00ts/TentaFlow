// ===== File: p06.js - P06 task card in a tab: two full-height columns (client report, description, tester's cases, attachments and activity | procedure with time in steps, tickets, relations, code, time) =====
// The card opens ANY task: p06-zadanie.html?zadanie=<key>. NA-231 (no parameter) is the worked example with a full history
// (handover note, backport, hotfix hint, recording of the test agent); every other task gets the same card built from its
// own record: description, procedure, the client's report when it resolves a ticket, requirements it realises, test cases.
// Tester's work lives in the section "Testy": cases with steps and an expected result, a result per run (zdany, niezdany,
// zablokowany) with a note and evidence (screen recording made here, a file, a pasted screenshot); a failed case can send
// the task back to the developer. Kept from the previous window: handover with a pinned note, comments with @mentions,
// deep links (?komentarz=c-5), time in every step, "nie będzie realizowane", archive and delete through the impact window,
// markdown description edited in place, the attachment gallery, resumable uploads and pasted screenshots.
// Scenes: domyslna, diagram, przekazanie (handover window), media (recording of the test agent), komentarz (deep link),
// testy (the tester's section with a failed case being recorded).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var body = doc.querySelector('[data-p06="body"]'), bar = doc.querySelector('[data-p06="toolbar"]');
  var KEY = sc.param('zadanie') || 'NA-231', T = D.task(KEY);
  if (!T) {
    bar.innerHTML = '';
    body.innerHTML = '<div class="pj-empty">' + icon('board') + '<b>Nie ma zadania ' + esc(KEY) + '</b><span>Zadanie zostało usunięte albo link jest nieaktualny.</span><div class="pj-actions"><a class="btn btn-primary" data-same-tab href="p05-zadania.html">' + icon('board') + 'Wszystkie zadania</a></div></div>';
    return;
  }
  var K = T.key, RICH = K === 'NA-231';
  if (PJ.project().id !== T.project) PJ.setProject(T.project);
  var EC = RICH ? D.ticket('EC-118') : null, WM = RICH ? D.ticket('WM-42') : null;
  var TICKETS, TKEYS;
  function loadTickets() { TICKETS = (T.resolves || []).map(function (k) { return D.ticket(k); }).filter(Boolean); TKEYS = TICKETS.map(function (t) { return t.key; }).join(', '); }
  loadTickets();
  var PROJ = D.project(T.project), PROC = D.proc(T.proc), STEPS = PROC ? PROC.steps : [];
  var STEP_AT, STEP, KICK, STEP_WHO;
  // the step of the task changes through the procedure form, so everything that reads it is derived again after each move
  function derive() {
    STEP_AT = Math.max(0, STEPS.map(function (x) { return x.id; }).indexOf(T.step)); STEP = PJ.stepLabel(T.proc, T.step);
    KICK = (D.typeLabel[T.type] || 'Zadanie') + ' · ' + STEP; STEP_WHO = T.review && T.step === 'code-review' ? T.review : T.who;
  }
  derive();
  var CREATOR = RICH ? 'rk' : T.createdBy || (TICKETS[0] && TICKETS[0].coordinator) || PROJ.pm || 'ak';
  var SEV_TONE = { krytyczny: 'bad', istotny: 'warn' };
  var REQS = D.pm && D.pm.req[T.project] ? D.pm.req[T.project].list.filter(function (r) { return r[5].indexOf(K) >= 0; }) : [];
  var GEN_LOG = RICH ? null : genStepLog();
  var STEP_SINCE = RICH ? '2026-12-03T08:42' : GEN_LOG[GEN_LOG.length - 1][1];
  var LINK = 'https://tentaflow.solutio.pl/projekty/' + T.project + '/zadania/' + K;
  // ----- content of a task that has no hand-written history: built from its record, never from another task -----
  function genStepLog() {
    if (T.added) return T.log || [[T.step, T.created || D.NOW, null, T.who || CREATOR]];
    var from = new Date(((T.created || D.NOW).slice(0, 10)) + 'T09:00').getTime(), span = Math.max(0, new Date(D.NOW).getTime() - 2 * 36e5 - from), n = STEP_AT + 1;
    function at(i) { var d = new Date(from + span * i / n); return new Date(d.getTime() - d.getTimezoneOffset() * 6e4).toISOString().slice(0, 16); }
    return (STEPS.length ? STEPS.slice(0, n) : [{ id: T.step }]).map(function (x, i) { return [x.id, at(i), i === n - 1 ? null : at(i + 1), T.who || CREATOR]; });
  }
  function genAct() {
    var out = [{ t: 'step', at: GEN_LOG[0][1], who: CREATOR, text: 'utworzenie zadania' + (TICKETS.length ? ' ze zgłoszenia ' + TKEYS : REQS.length ? ' z zatwierdzonego planu (' + REQS.map(function (r) { return r[0]; }).join(', ') + ')' : '') + '; krok ' + PJ.stepLabel(T.proc, GEN_LOG[0][0]), ref: TICKETS.length ? 'ticket:' + TICKETS[0].key : null }];
    GEN_LOG.slice(1).forEach(function (r, i) { out.push({ t: 'step', at: r[1], who: null, text: 'krok: ' + PJ.stepLabel(T.proc, GEN_LOG[i][0]) + ' → ' + PJ.stepLabel(T.proc, r[0]) }); });
    if (T.branch) out.splice(Math.min(out.length, 2), 0, { t: 'git', at: GEN_LOG[Math.min(GEN_LOG.length - 1, 1)][1], who: T.who, text: 'gałąź zadania', code: T.branch });
    if (T.stepNote) out.push({ t: 'comment', id: 'c-1', at: STEP_SINCE, who: T.who || CREATOR, text: T.stepNote.charAt(0).toUpperCase() + T.stepNote.slice(1) + '.', mentions: [] });
    return out;
  }
  function genDesc() {
    if (T.desc != null) return T.desc;
    if (T.added) return '';
    return templateDesc(true);
  }
  // the skeleton a writer starts from: also offered by the empty description of a created task
  function templateDesc(sample) {
    var m = T.module ? ' w module **' + T.module + '**' : '';
    if (sample && (T.project === 'wd' || T.gantt)) return 'Zadanie z planu wdrożenia, strumień **' + (T.module || 'bez strumienia') + '**' + (T.start ? ', zaplanowane na ' + F.date(T.start) + ' - ' + F.date(T.due) : '') + '.\n\n**Zakres**\n- ' + T.title + ' zgodnie z wymaganiami zamawiającego\n- protokół z wykonania podpisany przez klienta\n\n**Gotowe, gdy**\n- wynik sprawdzony przez PM i odnotowany w Harmonogramie';
    if (T.type === 'bug') return '**Objaw.** ' + T.title + m + '.\n\n**Kroki odtworzenia**\n1. Zaloguj się jako operator na środowisku testowym.\n2. Wykonaj czynność opisaną w tytule.\n3. Porównaj wynik z oczekiwanym.\n\n**Oczekiwane:** czynność kończy się poprawnie.\n**Faktyczne:** ' + T.title + '.';
    return '**Cel.** ' + T.title + m + '.\n\n**Kryteria akceptacji**\n- zachowanie opisane w tytule działa dla ról operator i administrator\n- zmiana jest opisana w dokumentacji modułu\n- testy regresji modułu przechodzą';
  }
  var hotfix = null, proposal = null, backport23 = false;
  // state of the task in this tab (handover, resolution, archive, description)
  var S = { lead: T.who, archived: null, stop: null, desc: genDesc(), editing: false,
    pin: !RICH ? null : { from: 'ak', to: 'pz', at: '2026-12-01T09:35', text: 'Energetyka ma termin rozwiązania EC-118 **08.12 08:50** (P2). Najpierw obejście dla klienta (import w paczkach), potem poprawka na 2.4 i backport. WM-42 (Wodociągi, 2.3.9) ma ten sam objaw, termin 15.12.' } };

  // ----- activity of the task (comments with ids, git events, step transitions, test rounds) -----
  var ACT = !RICH ? (T.act || genAct()) : [
    { t: 'step', at: '2026-12-01T09:20', who: 'rk', text: 'utworzył zadanie ze zgłoszenia EC-118 (Energetyka); krok Do weryfikacji', ref: 'ticket:EC-118' },
    { t: 'step', at: '2026-12-01T09:30', who: 'rk', text: 'krok: Do weryfikacji → Triage (błąd potwierdzony na kopii arkusza klienta)' },
    { t: 'step', at: '2026-12-01T09:35', who: 'ak', text: 'Triage: waga krytyczny, priorytet P2 z EC-118; przekazała Piotrowi Zielińskiemu (główny dev Import OPC) z notatką' },
    { t: 'comment', id: 'c-1', at: '2026-12-01T11:02', who: 'pz', text: 'Odtworzone na kopii arkusza z serwerowni B. Import trzyma cały arkusz w jednej transakcji; przy limicie 2 GB pamięci proces kończy się po około **100 tys.** wierszy.', mentions: [] },
    { t: 'step', at: '2026-12-01T13:10', who: 'rk', text: 'powiązał WM-42 (Wodociągi): ten sam objaw na 2.3.9; priorytet bez zmian (P2)', ref: 'ticket:WM-42' },
    { t: 'comment', id: 'c-2', at: '2026-12-01T15:20', who: 'pz', text: 'Obejście dla Energetyki dostarczone: import w paczkach po 50 tys. wierszy (instrukcja w EC-118).', mentions: [] },
    { t: 'git', at: '2026-12-01T16:40', who: 'pz', text: 'utworzył gałąź', code: 'NA-231-opc-import-batch' },
    { t: 'step', at: '2026-12-01T16:41', who: null, text: 'krok: Do zrobienia → Poprawka (webhook GitLab: pierwszy commit na gałęzi zadania)' },
    { t: 'git', at: '2026-12-02T10:05', who: 'pz', text: 'otworzył MR !476 → main (6 commitów); pipeline zielony', ref: 'mr:mr-476' },
    { t: 'test', at: '2026-12-02T11:30', who: 'ag-test', text: 'Runda 1 na main: e2e-import 124 300 wierszy zdany w 5 min 12 s, 200 000 wierszy w 5 min 48 s (limit 6 min); nagranie w załącznikach' },
    { t: 'git', at: '2026-12-02T12:30', who: 'mn', text: 'zatwierdził i scalił MR !476 do main; linia 2.5 scalona', ref: 'mr:mr-476' },
    { t: 'test', at: '2026-12-02T14:05', who: 'ew', text: 'Retest ręczny na test-2.5.0-rc2: arkusz serwerowni B zaimportowany, postęp po każdej paczce widoczny' },
    { t: 'git', at: '2026-12-03T08:15', who: 'pz', text: 'otworzył MR !481 → release/2.4 (backport, 4 commity)', ref: 'mr:mr-481' },
    { t: 'git', at: '2026-12-03T08:42', who: null, text: 'pipeline MR !481 zielony: build, testy jednostkowe, SAST, sekrety, e2e-import', ref: 'mr:mr-481' },
    { t: 'step', at: '2026-12-03T08:42', who: null, text: 'krok: Poprawka → Code review; review: Marek Nowak' },
    { t: 'comment', id: 'c-5', at: '2026-12-03T09:12', who: 'mn', text: '@Anna Kowalska czy backport do 2.4 zdąży przed 08.12? Review !481 mam w kolejce na dziś.', mentions: ['ak'] },
    { t: 'comment', id: 'c-6', at: '2026-12-03T09:31', who: 'ak', text: 'EC-118 zużyło ' + Math.round(D.time.clock(EC.clocks.resolve).used * 100) + '% czasu rozwiązania. 2.4.4 jest planowane na 10.12, a termin klienta mija 08.12 08:50. @Marek Nowak sprawdzam wydanie poprawki tylko dla Energetyki.', mentions: ['mn'] }
  ];
  var commentSeq = 7;
  var ACT_KIND = { all: 'Wszystko', comment: 'Komentarze', git: 'Git', step: 'Kroki', test: 'Testy' };
  var ACT_ICON = { comment: 'message', git: 'git-commit', step: 'workflow', test: 'flask' };
  var actFilter = PJ.ui.get('actFilter', 'all');
  var COMMITS = !RICH ? (T.branch && !T.added ? [[fakeSha(K).slice(0, 7), T.title]] : []) : [['e81c4d2', 'OpcImportJob: import w paczkach po 50 000 wierszy'], ['3b9a07f', 'BatchWriter: zapis postępu po każdej paczce'], ['c42d1e9', 'Komunikat przy przekroczeniu limitu pamięci z numerem paczki'], ['9f0e6a1', 'Test e2e: arkusz 124 300 i 200 000 wierszy']];
  // steps of the procedure the task went through: [step, entered, left, who]
  var STEP_LOG = !RICH ? GEN_LOG : [['do-weryfikacji', '2026-12-01T09:20', '2026-12-01T09:30', 'rk'], ['triage', '2026-12-01T09:30', '2026-12-01T09:35', 'ak'], ['do-zrobienia', '2026-12-01T09:35', '2026-12-01T16:41', 'pz'],
    ['poprawka', '2026-12-01T16:41', '2026-12-03T08:42', 'pz'], ['code-review', '2026-12-03T08:42', null, 'mn']];
  // attachments of the task (the test agent's recording included)
  var ATT = !RICH ? (T.added ? (T.files || []).map(function (f) { return { id: f.id, name: f.name, kind: f.kind, size: f.size, by: f.by, at: f.at, dur: f.kind === 'video' ? 45 : undefined, note: 'dodane przy tworzeniu zadania' }; }) : []) : [
    { id: 'a1', name: 'import-zawieszony-ec118.png', kind: 'image', size: 412000, by: 'rk', at: '2026-12-01T09:20', note: 'z e-maila klienta (EC-118)' },
    { id: 'a2', name: 'nagranie-runda1-e2e-import.webm', kind: 'video', size: 61e6, by: 'ag-test', at: '2026-12-02T11:30', dur: 312, note: 'nagranie agenta testującego, runda 1' },
    { id: 'a3', name: 'log-import-opc-2026-12-01.txt', kind: 'text', size: 184000, by: 'pz', at: '2026-12-01T11:02' },
    { id: 'a4', name: 'arkusz-serwerownia-B-2026-11.xlsx', kind: 'xls', size: 38e6, by: 'rk', at: '2026-12-01T09:20', note: 'arkusz klienta (124 300 wierszy)' },
    { id: 'a5', name: 'zrzut-pamieci-import-opc.dmp', kind: 'file', size: 180e6, by: 'pz', at: '2026-12-01T12:10' }
  ];
  var converted = false;
  function personName(id) { var p = D.person(id); return p ? p.name : 'TentaFlow'; }
  function locked() { return !!S.archived; }

  // =============================================================================
  // Markdown (description, comments, the pinned note): text is escaped first
  // =============================================================================
  function md(src, mentions) { return PJ.md(src, { mentions: mentions, mentionClass: 'p06-mention' }); }

  // =============================================================================
  // Toolbar: type, key, current step, due; diagram, more, the primary action
  // =============================================================================
  function renderBar() {
    var step = S.stop ? '<span class="p06-tstep is-stop" data-tip="Zadanie zamknięte z powodem">' + icon('x-circle') + 'Nie będzie realizowane</span>'
      : '<span class="p06-tstep" data-tip="Bieżący krok procedury ' + esc(PROC ? PROC.name : '') + '">' + icon('workflow') + esc(STEP) + (STEP_WHO ? ' · ' + esc(personName(STEP_WHO)) : '') + '</span>';
    bar.innerHTML = PJ.typeBadge(T.type) + '<span class="pj-key p06-key">' + K + '</span>' + (T.sev ? PJ.st(SEV_TONE[T.sev] || 'muted', T.sev) : '') + (T.prio ? PJ.prio(T.prio) : '') + step +
      (S.archived ? PJ.st('muted', 'zarchiwizowane', 'archive') : '') +
      '<span class="pj-toolbar-meta">' + (T.due ? 'termin ' + (TICKETS.length ? 'wewnętrzny ' : '') + F.date(T.due) : 'bez terminu') + '</span><span class="pj-toolbar-spacer"></span>' +
      '<button class="pj-icon-btn" type="button" data-p06-diagram aria-label="Diagram procedury" data-tip="Diagram procedury">' + icon('workflow') + '</button>' +
      '<button class="pj-icon-btn" type="button" data-p06-link aria-label="Kopiuj link do zadania" data-tip="Kopiuj link do zadania">' + icon('link') + '</button>' +
      '<button class="pj-icon-btn" type="button" data-menu="p06-task" data-ref="task:' + K + '" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button>' +
      (!locked() && !S.stop && STEPS[STEP_AT + 1] ? '<button class="btn" type="button" data-p06-step="next" data-tip="Przenieś zadanie w procedurze">' + icon('arrow-r') + '<span class="pj-btn-text">Dalej: ' + esc(STEPS[STEP_AT + 1].label) + '</span></button>' : '') +
      (locked() ? '<button class="btn btn-primary" type="button" data-p06-restore>' + icon('restore') + '<span class="pj-btn-text">Przywróć z archiwum</span></button>'
        : '<button class="btn btn-primary" type="button" data-p06-comment>' + icon('message') + '<span class="pj-btn-text">Dodaj komentarz</span></button>');
  }
  PJ.registerMenu('p06-task', function (anchor, ref) {
    var base = PJ.itemMenu(ref), pick = function (l) { return base.filter(function (it) { return it.label === l; })[0]; };
    var items = [{ label: 'Obserwuj zadanie', icon: 'bell', run: function () { PJ.toast('Obserwujesz ' + K + ': powiadomienia o krokach i komentarzach', { undo: function () {} }); } },
      { label: 'Kopiuj link do zadania', icon: 'link', run: copyTaskLink },
      T.branch ? { label: 'Kopiuj nazwę gałęzi', icon: 'git-branch', run: function () { PJ.copy(T.branch, 'Skopiowano nazwę gałęzi'); } } : null,
      { label: 'Pokaż na tablicy', icon: 'board', href: 'p05-zadania.html' + (T.project === 'nextapp' ? '' : '?projekt=' + T.project) }, { sep: true }];
    if (!locked()) items.push({ label: 'Przekaż z notatką…', icon: 'forward', run: function () { handoverWindow(); } }, pick('Edytuj…'), pick('Przypisz'),
      S.stop ? { label: 'Wznów zadanie', icon: 'restore', run: resume } : { label: 'Nie będzie realizowane…', icon: 'x-circle', run: function () { stopWindow(); } }, { sep: true });
    items.push(locked() ? { label: 'Przywróć z archiwum', icon: 'restore', run: unarchive } : { label: 'Archiwizuj…', icon: 'archive', run: archiveWindow },
      { label: 'Usuń…', icon: 'trash', danger: true, run: deleteWindow });
    return items.filter(Boolean);
  });
  function copyTaskLink() { PJ.copy(LINK, 'Link do ' + K + ' skopiowany'); }

  // =============================================================================
  // Left column: banners, pinned handover note, title, description, reproduction, attachments, activity
  // =============================================================================
  function whoHtml(id) { return id ? PJ.avatar(id, { size: 'sm' }) : '<span class="pj-av is-none is-sm" data-tip="Zdarzenie systemu">' + icon('git') + '</span>'; }
  function actName(a) { return a.who ? esc(D.person(a.who).name) + (D.person(a.who).kind === 'agent' ? ' <span class="pj-model">' + esc(D.person(a.who).model) + '</span>' : '') : 'TentaFlow'; }
  function commentHtml(a) {
    return '<div class="p06-act-text pj-prose" data-cbody="' + a.id + '">' + md(a.text, a.mentions) + '</div>';
  }
  function actHtml() {
    var list = ACT.filter(function (a) { return actFilter === 'all' || a.t === actFilter; });
    return list.map(function (a) {
      var isC = a.t === 'comment';
      var main = isC ? commentHtml(a) : '<span class="p06-act-line">' + esc(a.text) + (a.code ? ' <span class="pj-key">' + esc(a.code) + '</span>' : '') + '</span>';
      return '<li class="p06-act is-' + a.t + '"' + (isC ? ' id="komentarz-' + a.id + '" data-comment="' + a.id + '"' : '') + '>' + whoHtml(a.who) + '<div class="p06-act-body"><div class="p06-act-head"><b>' + actName(a) + '</b>' + icon(ACT_ICON[a.t], 'icon-sm') + '<span class="pj-muted">' + F.dt(a.at) + (a.edited ? ' · edytowany ' + F.timeOrDt(a.edited) : '') + '</span>' +
        (a.ref ? '<button class="pj-link p06-act-ref" type="button" data-' + (a.ref.indexOf('mr:') === 0 ? 'open-tab' : 'entity') + '="' + a.ref + '">' + esc(PJ.entityInfo(a.ref).key) + '</button>' : '') +
        (isC ? '<span class="pj-spacer"></span><button class="pj-icon-btn is-sm p06-cmore" type="button" data-menu="p06-comment" data-ref="' + a.id + '" aria-label="Akcje komentarza" aria-haspopup="menu">' + icon('more') + '</button>' : '') + '</div>' + main + '</div></li>';
    }).join('') || '<li class="pj-empty">' + icon('message') + '<b>Brak zdarzeń tego rodzaju</b></li>';
  }
  function bannerHtml() {
    var out = '';
    if (S.archived) out += '<div class="pj-box p06-banner"><div class="pj-box-title">' + icon('archive') + 'Zarchiwizowane ' + F.dt(S.archived.at) + ' · ' + esc(personName(S.archived.by)) + '</div><div class="pj-box-text">Zadanie i historia są zachowane. Przywróć je przed wprowadzeniem zmian.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p06-restore>' + icon('restore') + 'Przywróć</button></div></div>';
    if (S.stop) out += '<div class="pj-box is-warn p06-banner"><div class="pj-box-title">' + icon('x-circle') + 'Nie będzie realizowane · ' + F.dt(S.stop.at) + ' · ' + esc(personName(S.stop.by)) + '</div><div class="pj-box-text">' + esc(S.stop.reason) + '</div>' + (locked() ? '' : '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p06-resume>' + icon('restore') + 'Wznów zadanie</button></div>') + '</div>';
    return out;
  }
  function pinHtml() {
    var p = S.pin;
    if (!p) return '';
    return '<section class="p06-pin" aria-label="Notatka przekazania"><div class="p06-pin-head">' + icon('pin') + '<b>Notatka przekazania</b><span class="p06-pin-who">' + PJ.avatar(p.from, { size: 'sm' }) + esc(personName(p.from)) + icon('arrow-r', 'icon-sm') + PJ.avatar(p.to, { size: 'sm' }) + esc(personName(p.to)) + '</span><span class="pj-muted">' + F.dt(p.at) + (p.back ? ' · wraca ' + F.date(p.back) : '') + '</span>' +
      '<span class="pj-spacer"></span>' + (locked() ? '' : '<button class="pj-link" type="button" data-p06-unpin>Odepnij</button>') + '</div><div class="p06-pin-body pj-prose">' + md(p.text) + '</div>' +
      '<div class="p06-pin-foot">Przypięta na górze zadania, dopóki prowadzący jej nie odepnie. Zapisana też w aktywności jako przekazanie.</div></section>';
  }
  function descHtml() {
    if (!S.editing) return S.desc ? '<div class="pj-prose p06-desc">' + md(S.desc) + '</div>' : emptyHtml('edit', 'Brak opisu. Opisz, co i po co trzeba zrobić: z tego korzysta developer, tester i agent testujący.', locked() ? '' : '<button class="btn btn-sm" type="button" data-desc="edit">' + icon('edit') + 'Napisz opis</button><button class="btn btn-ghost btn-sm" type="button" data-desc="tpl">' + icon('file-text') + 'Wstaw szablon (' + (T.type === 'bug' ? 'objaw, kroki, oczekiwane' : 'cel, kryteria') + ')</button>');
    return '<div class="p06-desc-edit"><div class="p06-desc-tools"><div class="segmented p06-seg" role="group" aria-label="Opis"><button type="button" class="active" data-desc-mode="edit" aria-pressed="true">Edytuj</button><button type="button" data-desc-mode="preview" aria-pressed="false">Podgląd</button></div><span class="pj-muted p06-small">Markdown</span><span class="pj-spacer"></span>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-desc="cancel">Anuluj</button><button class="btn btn-primary btn-sm" type="button" data-desc="save">' + icon('check') + 'Zapisz</button></div>' +
      '<textarea class="textarea p06-desc-ta" rows="7" aria-label="Opis w Markdown">' + esc(S.desc) + '</textarea><div class="pj-prose p06-desc-prev" hidden></div></div>';
  }
  // what the client wrote: the task shows it in full, nobody has to open the ticket to learn what happened
  var MAIL = {
    'EC-118': { from: 'Tomasz Grabowski', role: 'kierownik utrzymania, Energetyka', text: 'Dzień dobry,\n\nod wczoraj nie możemy dokończyć importu arkusza z serwerowni B. Pasek postępu staje na 100 000 wierszy i nic się nie dzieje, po godzinie musimy przerywać. Mniejsze arkusze przechodzą bez problemu.\n\nArkusz i zrzut ekranu w załączniku. Potrzebujemy tego importu do inwentaryzacji przed końcem tygodnia.', att: ['a1', 'a4'] },
    'WM-42': { from: 'Barbara Lis', role: 'administrator systemu, Wodociągi', text: 'Import dużego arkusza z OPC zatrzymuje się u nas w podobny sposób. Wersja 2.3.9, arkusz ma około 110 tys. wierszy. Czy poprawka będzie także dla naszej wersji?', att: [] }
  };
  var CHANNEL = { email: ['mail', 'e-mail'], telefon: ['phone', 'telefon'], portal: ['globe', 'portal klienta'], monitoring: ['activity', 'monitoring'] };
  function from(html) { return '<p class="p06-from">' + html + '</p>'; }
  function emptyHtml(ic, text, actions) { return '<div class="p06-empty">' + icon(ic) + '<span>' + text + '</span>' + (actions ? '<span class="p06-empty-acts">' + actions + '</span>' : '') + '</div>'; }
  // a ticket with a hand-written body quotes it; every other ticket shows only what its record has, never an invented message
  function ticketRecord(t) {
    var ch = CHANNEL[t.channel] || ['message', t.channel || 'zgłoszenie'], c = D.contract(t.contract), plan = c && D.plans[c.plan];
    return '<article class="p06-src"><header><button class="pj-key" type="button" data-entity="ticket:' + t.key + '">' + t.key + '</button>' + PJ.prio(t.p) + '<b>' + esc(t.title) + '</b><span class="pj-spacer"></span><span class="pj-muted p06-src-ch">' + icon(ch[0], 'icon-sm') + ch[1] + ' · ' + F.dt(t.reported) + '</span></header>' +
      '<dl class="pj-props p06-src-rec"><dt>Klient</dt><dd>' + esc(D.client(t.client).short) + '</dd><dt>Priorytet</dt><dd>' + t.p + ' <span class="pj-muted">z macierzy planu ' + (plan ? esc(plan.name) : '') + '</span></dd><dt>Krok zgłoszenia</dt><dd>' + esc(PJ.stepLabel('zgloszenie-sla', t.step)) + (t.who ? ' · ' + esc(personName(t.who)) : '') + '</dd></dl>' +
      '<p class="p06-small pj-muted">Treść wiadomości klienta jest w kanale zgłoszenia (' + ch[1] + '); tu pokazujemy rekord z pulpitu SLA, bez cytatu.</p><div class="p06-src-acts"><a class="pj-link" href="p15-sla.html' + (t.project ? '?projekt=' + t.project : '') + '">Otwórz w pulpicie SLA' + icon('arrow-r', 'icon-sm') + '</a></div></article>';
  }
  function sourceHtml() {
    if (!TICKETS.length) {
      if (['bug', 'feature', 'tech', 'client'].indexOf(T.type) < 0 || T.project === 'wd') return '';
      return '<section class="p06-sec"><div class="p06-sec-head"><h3>Zgłoszenie klienta</h3></div>' + from('Zgłoszenia rejestruje Koordynator zgłoszeń w <a class="pj-link" href="p15-sla.html">pulpicie SLA</a>; zadanie, które je rozwiązuje, dziedziczy priorytet i termin z umowy.') +
        emptyHtml('briefcase', 'To zadanie nie rozwiązuje żadnego zgłoszenia klienta.', locked() ? '' : '<button class="btn btn-sm" type="button" data-p06-link-ticket>' + icon('link') + 'Powiąż zgłoszenie</button>') + '</section>';
    }
    var cs = TICKETS.map(function (t) { return D.contract(t.contract); }).filter(Boolean).map(function (c) { return c.id; }).filter(function (v, i, l) { return l.indexOf(v) === i; });
    return '<section class="p06-sec"><div class="p06-sec-head"><h3>Zgłoszenie klienta <span class="p06-n">' + TICKETS.length + '</span></h3><span class="pj-spacer"></span>' + (locked() ? '' : '<button class="pj-link p06-small" type="button" data-p06-link-ticket>' + icon('plus', 'icon-sm') + 'Powiąż kolejne</button>') + '</div>' +
      from('Rekord z pulpitu SLA (<a class="pj-link" href="p15-sla.html">P15</a>). Priorytet i zegary wynikają z ' + (cs.length ? 'umowy ' + cs.map(function (id) { return '<a class="pj-link" href="p14-umowy.html?umowa=' + id + '">' + id + '</a>'; }).join(', ') : 'umowy klienta') + ' (<a class="pj-link" href="p14-umowy.html">P14</a>), a kanał zależy od tego, jak klient zgłosił sprawę.') + TICKETS.map(function (t) {
      var m = MAIL[t.key];
      if (!m) return ticketRecord(t);
      var ch = CHANNEL[t.channel] || ['message', t.channel || 'zgłoszenie'];
      return '<article class="p06-src"><header><button class="pj-key" type="button" data-entity="ticket:' + t.key + '">' + t.key + '</button>' + PJ.prio(t.p) + '<b>' + esc(m.from) + '</b><span class="pj-muted">' + esc(m.role) + '</span><span class="pj-spacer"></span><span class="pj-muted p06-src-ch">' + icon(ch[0], 'icon-sm') + ch[1] + ' · ' + F.dt(t.reported) + '</span></header>' +
        '<div class="p06-src-text"><p>' + esc(m.text).replace(/\n\n/g, '</p><p>') + '</p></div>' +
        (m.att.length ? '<div class="p06-src-att">' + m.att.map(function (id) { var a = attOf(id); return a ? '<button class="p06-ev" type="button" data-att-open="' + a.id + '">' + icon(a.kind === 'image' ? 'image' : 'file') + esc(a.name) + '</button>' : ''; }).join('') + '</div>' : '') +
        (t.workaroundText ? '<div class="p06-src-wa">' + icon('check', 'icon-sm') + 'Obejście przekazane klientowi: ' + esc(t.workaroundText) + '</div>' : '') + '</article>';
    }).join('') + '</section>';
  }
  function reqHtml() {
    if (!REQS.length) return '';
    return '<section class="p06-sec"><div class="p06-sec-head"><h3>Wymagania z dokumentów <span class="p06-n">' + REQS.length + '</span></h3><span class="pj-spacer"></span><a class="pj-link p06-small" href="p39-wymagania.html?scene=zatwierdzony&projekt=' + T.project + '">Wszystkie wymagania' + icon('arrow-r', 'icon-sm') + '</a></div>' + from('Wyciągnięte z dokumentów klienta (<a class="pj-link" href="p03-dane.html?projekt=' + T.project + '">Dane</a>) i zatwierdzone w <a class="pj-link" href="p39-wymagania.html?scene=zatwierdzony&projekt=' + T.project + '">Wymaganiach</a>; zadanie powstało z zatwierdzonego planu.') + REQS.map(function (r) {
      return '<article class="p06-src is-req"><header><span class="pj-key">' + r[0] + '</span><span class="p06-must">' + r[1] + '</span><span class="pj-spacer"></span><span class="pj-muted p06-src-ch">' + icon('file-text', 'icon-sm') + esc(r[4]) + '</span></header><div class="p06-src-text"><p>' + esc(r[3]) + '</p></div></article>';
    }).join('') + '</section>';
  }
  function leftHtml() {
    var lead = D.person(S.lead);
    return '<div class="p06-left" data-p06="left"><div class="p06-left-inner">' +
      '<div data-p06="banner">' + bannerHtml() + '</div>' + failHtml() + '<div data-p06="pin">' + pinHtml() + '</div>' +
      '<h1 class="p06-title">' + esc(T.title) + '</h1>' +
      '<div class="p06-meta">' + (T.module ? '<span>' + icon('package', 'icon-sm') + esc(T.module) + '</span>' : '') + '<span data-p06="lead">' + icon('user', 'icon-sm') + (lead ? 'prowadzi ' + esc(lead.name) : 'nieprzypisane') + (locked() || S.stop ? '' : ' <button class="pj-link p06-small" type="button" data-p06-handover>Przekaż</button>') + '</span><span>' + icon('calendar', 'icon-sm') + 'utworzone ' + F.date((T.created || D.NOW).slice(0, 10)) + ' przez ' + esc(personName(CREATOR)) + '</span>' +
      (RICH ? '<span data-tip-wide data-tip="Błąd produktu dziedziczy najwyższy priorytet powiązanych zgłoszeń: EC-118 (P2) i WM-42 (P2)">' + icon('info', 'icon-sm') + 'P2 z powiązanych zgłoszeń</span>' : '') + '</div>' +
      sourceHtml() + '<section class="p06-sec"><div class="p06-sec-head"><h3>Opis</h3><span class="pj-spacer"></span>' + (locked() || S.editing || !S.desc ? '' : '<button class="pj-link p06-small" type="button" data-desc="edit">' + icon('edit', 'icon-sm') + 'Edytuj</button>') + '</div>' + from('Pisze autor zadania (' + esc(personName(CREATOR)) + '), kiedy go zakłada; potem poprawia każdy z prawem edycji. Czytają go developer, tester i agent testujący.') + '<div data-p06="desc">' + descHtml() + '</div></section>' +
      (RICH ? '<section class="p06-sec"><h3>Kroki odtworzenia</h3><ol class="p06-steps"><li>Zaloguj się jako <span class="pj-key">operator</span> na instalacji z 2.4.3 (produkcja Energetyki albo test-2.4.4).</li><li>Otwórz <b>Import OPC</b> i wybierz arkusz <span class="pj-key">serwerownia-B-2026-11.xlsx</span> (124 300 wierszy, 38 MB).</li><li>Uruchom import z mapowaniem domyślnym.</li><li>Obserwuj postęp i pamięć procesu <span class="pj-key">NextApp.Import.Opc</span>.</li></ol>' +
      '<dl class="pj-props p06-expect"><dt>Oczekiwane</dt><dd>Import kończy się w mniej niż 6 minut (specyfikacja 2.5, rozdz. 5.2).</dd><dt>Faktyczne</dt><dd>Postęp staje na 100 000 wierszy, pamięć rośnie do 2 GB, zadanie zostaje „w toku” bez komunikatu.</dd><dt>Wersje</dt><dd>2.3.9, 2.4.3; w 2.5 naprawione (MR !476)</dd></dl></section>' : '') + reqHtml() +
      '<section class="p06-sec" data-p06="tests">' + testsHtml() + '</section>' +
      '<section class="p06-sec" data-p06="media"><div class="p06-sec-head"><h3>Załączniki <span class="p06-n" data-p06="att-n">' + ATT.length + '</span></h3><span class="pj-spacer"></span>' +
      (locked() ? '' : '<button class="btn btn-ghost btn-sm" type="button" data-p06-pick>' + icon('upload') + 'Dodaj pliki</button><button class="btn btn-ghost btn-sm" type="button" data-p06-paste>' + icon('image') + 'Wklej zrzut</button>') + '</div>' +
      from('Pliki dodają zgłaszający, tester i developer; nagrania testów powstają w oknie wyniku testu. Leżą w magazynie załączników projektu (<a class="pj-link" href="p05-zadania.html' + (T.project === 'nextapp' ? '' : '?projekt=' + T.project) + '">Zadania → Magazyn</a>); ten sam plik (SHA-256) zajmuje miejsce raz.') + (ATT.length ? '' : emptyHtml('paperclip', 'Brak załączników. Dodaj zrzut ekranu, log albo nagranie, żeby nikt nie musiał pytać, o co chodzi.', '')) + '<div class="p06-gallery" data-p06="gallery">' + galleryHtml() + '</div>' +
      (locked() ? '' : '<div class="p06-drop" data-p06="drop">' + icon('upload') + '<span>Upuść pliki albo wklej zrzut ekranu (<kbd data-kbd="Mod+V">Ctrl+V</kbd>) w dowolnym miejscu zadania. Duże pliki idą w kawałkach po 512 KiB; przerwane przesyłanie wznowisz.</span></div><input type="file" multiple hidden data-p06="file">') +
      '<div class="p06-ups" data-p06="ups"></div></section>' +
      '<section class="p06-sec"><div class="p06-act-top"><h3>Aktywność</h3><div class="segmented p06-seg" role="group" aria-label="Rodzaj zdarzeń">' + Object.keys(ACT_KIND).map(function (k) { return '<button type="button" data-act-filter="' + k + '"' + (k === actFilter ? ' class="active"' : '') + '>' + ACT_KIND[k] + '</button>'; }).join('') + '</div></div>' + from('Zapisuje się samo: kroki procedury, zdarzenia git (webhook dostawcy), wyniki testów i komentarze. Z tej historii liczy się czas w krokach (<a class="pj-link" href="p38-rytm.html">Rytm</a>).') +
      '<ul class="p06-acts" data-p06="acts">' + actHtml() + '</ul>' +
      (locked() ? '<div class="p06-locked">' + icon('lock', 'icon-sm') + 'Zarchiwizowane zadanie jest tylko do odczytu.</div>' :
        '<div class="p06-composer">' + PJ.avatar(D.me, { size: 'sm' }) + '<div class="p06-comp-main"><textarea class="textarea" data-p06="composer" rows="2" placeholder="Komentarz w Markdown; @ wspomina osobę" aria-label="Komentarz" aria-autocomplete="list"></textarea>' +
        '<div class="p06-mpop pj-float" data-p06="mpop" role="listbox" aria-label="Wspomnij osobę" hidden></div>' +
        '<div class="p06-comp-foot"><span class="p06-ments" data-p06="ments"></span><span class="p06-comp-hint">@ wspomina osobę · <kbd data-kbd="Mod+Enter">Ctrl+Enter</kbd> wysyła</span><button class="btn btn-sm" type="button" data-p06-send>' + icon('send') + 'Wyślij</button></div></div></div>') +
      '</section></div></div>';
  }
  function shotHtml() {
    return '<span class="p06-shot-win"><span class="p06-shot-bar"><i></i><i></i><i></i><span>NextApp · Import OPC</span></span><span class="p06-shot-body"><span class="p06-shot-title">Import: serwerownia-B-2026-11.xlsx</span>' +
      '<span class="p06-shot-prog"><i style="--p:.804"></i></span><span class="p06-shot-row"><b>100 000</b> / 124 300 wierszy · w toku od 47 min</span><span class="p06-shot-mem"><span>Pamięć procesu</span><span class="p06-shot-memv">1,98 GB / 2 GB</span></span></span></span>';
  }
  function fmtSec(s) { s = Math.round(s); return Math.floor(s / 60) + ':' + (s % 60 < 10 ? '0' : '') + (s % 60); }
  function thumbHtml(a) {
    if (a.kind === 'image' && a.thumb) return '<img src="' + a.thumb + '" alt="">';
    if (a.kind === 'image') return '<span class="p06-mini"><span class="p06-mini-bar"><i></i><i></i><i></i></span><span class="p06-mini-t"></span><span class="p06-mini-prog"><i></i></span><span class="p06-mini-l"></span><span class="p06-mini-mem"></span></span>';
    if (a.kind === 'video') return '<span class="p06-thumb-vid">' + icon('play') + '<b>' + fmtSec(a.dur) + '</b></span>';
    return '<span class="p06-thumb-ico">' + icon({ text: 'file-text', xls: 'file-xls' }[a.kind] || 'file') + '</span>';
  }
  function galleryHtml() {
    return ATT.map(function (a) {
      return '<div class="p06-tile" data-att="' + a.id + '"><button class="p06-tile-main" type="button" data-att-open="' + a.id + '" aria-label="' + esc('Podgląd: ' + a.name) + '"><span class="p06-thumb" data-kind="' + a.kind + '">' + thumbHtml(a) + '</span>' +
        '<span class="p06-tile-name">' + esc(a.name) + '</span><span class="p06-tile-sub">' + F.bytes(a.size) + ' · ' + esc(personName(a.by)) + '</span></button>' +
        '<span class="p06-tile-acts"><button class="pj-icon-btn is-sm" type="button" data-att-dl="' + a.id + '" aria-label="Pobierz oryginał" data-tip="Pobierz oryginał">' + icon('download') + '</button>' +
        (a.by === D.me && !locked() ? '<button class="pj-icon-btn is-sm" type="button" data-att-rm="' + a.id + '" aria-label="Usuń załącznik" data-tip="Usuń załącznik">' + icon('x') + '</button>' : '') + '</span></div>';
    }).join('');
  }

  // =============================================================================
  // Right column: collapsible sections
  // =============================================================================
  var open = PJ.ui.get('sections6', {});
  // relations of the task: the parent epic and links to other tasks (kind, key); added here with undo
  var REL_KIND = { blokuje: 'blokuje', blokowane: 'zablokowane przez', powiazane: 'powiązane z', duplikat: 'duplikat' };
  var RELS = RICH ? [['powiazane', 'NA-222']] : T.added ? (T.rels || []).filter(function (r) { return r.kind !== 'resolves'; }).map(function (r) { return [r.kind === 'duplicate' ? 'duplikat' : 'powiazane', r.target]; }) : [];
  function relHtml() {
    var ep = RICH ? D.task('NA-210') : T.epic ? D.task(T.epic) : null;
    return (!ep ? '' : '<dl class="pj-props"><dt>Rodzic (epik)</dt><dd><button class="pj-link" type="button" data-open-tab="task:' + ep.key + '">' + ep.key + '</button> ' + esc(ep.title) + '</dd></dl>') +
      RELS.map(function (r, i) { var t = D.task(r[1]); return '<div class="p06-rel"><span class="pj-muted">' + REL_KIND[r[0]] + '</span>' + PJ.rowHtml('task:' + r[1]) + (locked() ? '' : '<button class="pj-icon-btn is-sm" type="button" data-p06-rel-del="' + i + '" aria-label="Usuń relację z ' + r[1] + '" data-tip="Usuń relację">' + icon('x') + '</button>') + '</div>'; }).join('') +
      (locked() ? '' : '<button class="btn btn-ghost btn-sm" type="button" data-p06-rel-add>' + icon('plus') + 'Dodaj relację</button>');
  }
  function relRepaint() { var h = doc.querySelector('[data-p06="rel"]'); if (h) { h.innerHTML = relHtml(); PJ.hydrate(h); } persist(); }
  function relWindow() {
    var keys = D.tasksOf(T.project).filter(function (t) { return t.key !== T.key && t.type !== 'epic' && !RELS.some(function (r) { return r[1] === t.key; }); });
    var w = PJ.window({ title: 'Dodaj relację: ' + T.key, icon: 'link', size: 'sm', body: '<div class="pj-form"><label>Rodzaj</label><select class="select" name="kind">' + Object.keys(REL_KIND).map(function (k) { return '<option value="' + k + '">' + REL_KIND[k] + '</option>'; }).join('') + '</select>' +
      '<label>Zadanie</label><select class="select" name="key">' + keys.map(function (t) { return '<option value="' + t.key + '">' + t.key + ' · ' + esc(t.title) + '</option>'; }).join('') + '</select></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p06-rel-go>' + icon('link') + 'Dodaj</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p06-rel-go]').addEventListener('click', function () {
          var r = [bd.querySelector('[name="kind"]').value, bd.querySelector('[name="key"]').value]; w.close();
          RELS.push(r); relRepaint();
          PJ.toast('Dodano relację: ' + T.key + ' ' + REL_KIND[r[0]] + ' ' + r[1], { undo: function () { RELS.splice(RELS.indexOf(r), 1); relRepaint(); } });
        });
      } });
  }
  function section(id, ic, title, summary, inner) {
    var isOpen = open[id] !== false;
    return '<section class="p06-box" data-box="' + id + '" data-open="' + isOpen + '"><button class="p06-box-head" type="button" data-box-toggle="' + id + '" aria-expanded="' + isOpen + '">' + icon('chevron-d') + icon(ic) + '<b>' + title + '</b><span class="p06-box-sum">' + summary + '</span></button><div class="p06-box-body">' + inner + '</div></section>';
  }
  function miniClocks(t) {
    return '<div class="p06-clocks">' + ['reaction', 'workaround', 'resolve'].map(function (k) { var c = t.clocks[k]; return c ? '<div class="p06-clock">' + '<span class="pj-clock-l">' + esc(c.label) + '</span>' + PJ.clock(c) + '</div>' : ''; }).join('') + '</div>';
  }
  function ticketBlock(t) {
    var risk = { zagrozone: ['warn', 'zagrożone'], przekroczone: ['bad', 'przekroczone'], pauza: ['muted', 'w pauzie'], ok: ['ok', 'w terminie'] }[t.risk];
    return '<div class="p06-ticket"><button class="pj-row p06-ticket-row" type="button" data-entity="ticket:' + t.key + '" data-peek="ticket:' + t.key + '"><span class="cell-ico" data-t="client">' + icon('briefcase') + '</span><span class="cell-2"><span class="cell-title">' + esc(t.title) + '</span><span class="cell-sub"><span class="pj-key">' + t.key + '</span> · ' + esc(D.client(t.client).short) + ' · ' + t.p + ' · rozwiązanie do ' + F.dt(t.clocks.resolve.due) + '</span></span><span class="pj-row-meta">' + PJ.st(risk[0], risk[1]) + '</span></button>' + miniClocks(t) + '</div>';
  }
  function hintHtml() {
    if (hotfix) return '<div class="pj-box p06-hint is-done"><div class="pj-box-title">' + icon('check-circle') + 'Wydanie poprawki ' + hotfix.v + ' czeka na zatwierdzenie</div><div class="pj-box-text">Planowane ' + F.date(hotfix.date) + ' dla Energetyki (produkcja 2.4.3), przed terminem 08.12 08:50. Zatwierdza Release Manager: ' + esc(D.person('kd').name) + '.</div><div class="pj-box-acts"><a class="btn btn-sm" href="p08-wydania.html">' + icon('rocket') + 'Wydania</a></div></div>';
    if (proposal) return '<div class="pj-box p06-hint"><div class="pj-box-title">' + icon('mail') + 'Propozycja terminu wysłana do klienta</div><div class="pj-box-text">Nowy termin ' + esc(proposal) + ' czeka na akceptację Tomasza Grabowskiego. Do akceptacji zegar rozwiązania liczy dalej do 08.12 08:50.</div></div>';
    return '<div class="pj-box is-warn p06-hint"><div class="pj-box-title">' + icon('alert') + 'Poprawka po terminie EC-118</div><div class="pj-box-text">' + esc(EC.recommendation) + '. Rozwiązanie do ' + F.dt(EC.clocks.resolve.due) + ', zużyte ' + Math.round(D.time.clock(EC.clocks.resolve).used * 100) + '%; 2.4.4 planowane na ' + F.date(D.release('2.4.4').planned) + '.</div>' +
      '<div class="p06-hint-acts"><button class="btn btn-sm" type="button" data-p06-hotfix>' + icon('rocket') + 'Utwórz wydanie poprawki 2.4.3-hotfix.1 dla Energetyki</button><button class="btn btn-sm" type="button" data-p06-propose>' + icon('mail') + 'Zaproponuj klientowi nowy termin</button></div></div>';
  }
  function backportHtml() {
    var ST = { scalone: ['ok', 'scalone'], review: ['info', 'w review'], 'do-zrobienia': ['muted', 'do zrobienia'] };
    var MR = { '2.5': 'mr-476', '2.4': 'mr-481' }, REL = { '2.5': '2.5.0', '2.4': '2.4.4', '2.3': '2.3.10' };
    return '<table class="pj-matrix p06-bp"><thead><tr><th>Linia</th><th>Stan</th><th>Wydanie</th><th>Instalacje</th></tr></thead><tbody>' + ['2.5', '2.4', '2.3'].map(function (l) {
      var s = ST[T.backport[l]], rel = D.release(REL[l]), inst = D.installs.filter(function (i) { return i.version.indexOf(l + '.') === 0; });
      var stCell = PJ.st(s[0], s[1]) + (MR[l] ? ' <button class="pj-key" type="button" data-open-tab="mr:' + MR[l] + '">' + D.mr(MR[l]).num + '</button>' : (backport23 ? ' ' + PJ.st('info', 'utworzony') : locked() ? '' : ' <button class="pj-link p06-small" type="button" data-p06-backport>Utwórz backport</button>'));
      // 2.3.10 (11.12) carries the backport of NA-231 for Wodociągi (SPEC 5): it is planned, not a question
      var relCell = l === '2.3' ? '<button class="pj-link" type="button" data-entity="release:' + rel.v + '">' + rel.v + '</button> <span class="pj-muted">' + F.date(rel.planned) + ', backport w planie</span>' : '<button class="pj-link" type="button" data-entity="release:' + rel.v + '">' + rel.v + '</button> <span class="pj-muted">' + F.date(rel.planned) + '</span>';
      return '<tr><td class="pj-key">' + l + '</td><td>' + stCell + '</td><td>' + relCell + '</td><td>' + (inst.map(function (i) { return '<span data-peek="install:' + i.id + '">' + esc(D.client(i.client).short) + '</span>'; }).join(', ') || '<span class="pj-muted">-</span>') + '</td></tr>';
    }).join('') + '</tbody></table><div class="p06-note">Wodociągi (2.3.9) dostaną poprawkę w 2.3.10 (' + F.date(D.release('2.3.10').planned) + '), przed terminem WM-42 ' + F.dt(WM.clocks.resolve.due) + '.</div>';
  }
  function codeHtml() {
    var m = D.mr('mr-481'), m2 = D.mr('mr-476');
    return '<dl class="pj-props"><dt>Gałąź</dt><dd><span class="pj-key">' + esc(T.branch) + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(T.branch) + '" data-copy-label="Skopiowano nazwę gałęzi" aria-label="Kopiuj nazwę gałęzi" data-tip="Kopiuj">' + icon('copy') + '</button></dd><dt>Repozytorium</dt><dd><span class="pj-key">gitlab.solutio.pl/dcim/nextapp</span></dd></dl>' +
      '<div class="p06-mr"><div class="p06-mr-head">' + icon('git-pr') + '<button class="pj-link" type="button" data-open-tab="mr:' + m.id + '">' + m.num + '</button><span class="cell-sub">' + esc(m.source) + ' → ' + esc(m.target) + '</span><span class="pj-spacer"></span>' + PJ.st('info', 'otwarte') + '</div>' +
      '<div class="p06-checks">' + m.checks.map(function (c) { return PJ.st(c[1] === 'ok' ? 'ok' : 'bad', c[0], c[1] === 'ok' ? 'check' : 'x'); }).join('') + '</div>' +
      '<div class="p06-review">' + PJ.who('mn', { size: 'sm' }) + '<span class="pj-muted">review: czeka od ' + F.timeOrDt(STEP_SINCE) + '</span><span class="pj-spacer"></span><button class="btn btn-sm" type="button" data-p06-ping>' + icon('bell') + 'Przypomnij</button></div>' +
      '<ul class="p06-commits">' + COMMITS.map(function (c) { return '<li><span class="pj-key">' + c[0] + '</span><span>' + esc(c[1]) + '</span></li>'; }).join('') + '</ul></div>' +
      '<button class="pj-row p06-mr-merged" type="button" data-open-tab="mr:' + m2.id + '">' + icon('merge') + '<span class="cell-2"><span class="cell-title">' + m2.num + ' → main</span><span class="cell-sub">scalone 02.12 12:30 · ' + m2.commits + ' commitów · review ' + esc(D.person(m2.review).name) + '</span></span><span class="pj-row-meta">' + PJ.st('ok', 'scalone') + '</span></button>';
  }
  // Test cases of the task: steps and an expected result written by the tester, then one run per round with the
  // result, a note and evidence. Evidence is an attachment of the task (a recording, a screenshot, a file).
  // a round is one pass through the step Testy: the task entering it again (after a failed test) starts the next one
  function roundName() { if (RICH) return 'Runda 2 · release/2.4'; var n = Math.max(1, STEP_LOG.filter(function (r) { return r[0] === 'testy'; }).length); return 'Runda ' + n + ' · ' + (T.branch ? 'gałąź ' + T.branch : 'środowisko testowe'); }
  var RES = { zdany: ['ok', 'zdany', 'check-circle'], niezdany: ['bad', 'niezdany', 'x-circle'], zablokowany: ['warn', 'zablokowany', 'alert'] };
  var CASES = RICH ? [
    { id: 't1', kind: 'auto', title: 'Import arkusza 124 300 wierszy kończy się poniżej 6 minut', steps: ['Wgraj arkusz-e2e-124300.xlsx w Imporcie OPC', 'Uruchom import z mapowaniem domyślnym', 'Zmierz czas do komunikatu o zakończeniu'], expected: 'Import kończy się w mniej niż 6 minut, wszystkie wiersze zapisane.',
      runs: [{ round: 'Runda 1 · main', res: 'zdany', by: 'ag-test', at: '2026-12-02T11:30', note: '5 min 12 s, 124 300 wierszy zapisanych.', ev: ['a2'] }] },
    { id: 't2', kind: 'auto', title: 'Import arkusza 200 000 wierszy mieści się w limicie', steps: ['Wgraj arkusz-e2e-200000.xlsx', 'Uruchom import z mapowaniem domyślnym'], expected: 'Import kończy się w mniej niż 6 minut, pamięć procesu poniżej 2 GB.',
      runs: [{ round: 'Runda 1 · main', res: 'zdany', by: 'ag-test', at: '2026-12-02T11:36', note: '5 min 48 s, pamięć do 1,1 GB.', ev: [] }] },
    { id: 't3', kind: 'manual', title: 'Postęp widoczny po każdej paczce 50 tys. wierszy', steps: ['Zaloguj się jako operator na test-2.5.0-rc2', 'Uruchom import arkusza serwerowni B (124 300 wierszy)', 'Obserwuj pasek postępu i licznik wierszy'], expected: 'Licznik rośnie po każdej paczce, a pasek nie stoi dłużej niż 90 s.',
      runs: [{ round: 'Runda 1 · test-2.5.0-rc2', res: 'zdany', by: 'ew', at: '2026-12-02T14:05', note: 'Arkusz serwerowni B zaimportowany, postęp po każdej paczce widoczny.', ev: [] }] },
    { id: 't4', kind: 'manual', title: 'Komunikat przy przekroczeniu limitu pamięci podaje numer paczki', steps: ['Ustaw limit pamięci procesu importu na 256 MB', 'Uruchom import arkusza 200 000 wierszy', 'Odczytaj komunikat po przerwaniu'], expected: 'Import zatrzymuje się z komunikatem zawierającym numer paczki i liczbę zapisanych wierszy.', runs: [] },
    { id: 't5', kind: 'manual', title: 'Retest na release/2.4 arkuszem klienta', steps: ['Zainstaluj test-2.4.4 po scaleniu MR !481', 'Zaimportuj arkusz serwerowni B od klienta (EC-118)'], expected: 'Import kończy się poprawnie na linii 2.4.', runs: [], wait: 'czeka na scalenie MR !481' }
  ] : (T.cases || genCases());
  function genCases() {
    if (T.added) return [];
    var at = STEPS.map(function (x) { return x.id; }).indexOf('testy'), done = at >= 0 && STEP_AT > at, now = at >= 0 && STEP_AT === at;
    return genCasesFor().map(function (c, i) { c.runs = done || (now && i === 0) ? [{ round: 'Runda 1 · test', res: 'zdany', by: i === 2 ? 'ag-test' : 'ew', at: STEP_SINCE, note: '', ev: [] }] : []; return c; });
  }
  function genCasesFor() {
    var m = T.module || PROJ.name, stamp = Date.now();
    var list = T.project === 'wd' || T.gantt ? [['Odbiór: ' + T.title, ['Sprawdź wynik zadania na środowisku klienta', 'Porównaj z wymaganiami z dokumentów'], 'Wynik zgodny z wymaganiami, protokół podpisany przez klienta.']]
      : [['Scenariusz główny: ' + T.title, ['Zaloguj się jako operator', 'Wykonaj scenariusz z opisu zadania', 'Sprawdź wynik'], 'Zachowanie zgodne z opisem zadania.'],
        ['Brak uprawnień: użytkownik bez dostępu do modułu ' + m, ['Zaloguj się jako użytkownik bez roli w module', 'Spróbuj wykonać tę samą czynność'], 'Czynność jest niedostępna, a próba trafia do dziennika audytu.'],
        ['Regresja modułu ' + m, ['Uruchom zestaw regresji modułu'], 'Wszystkie przypadki zestawu przechodzą.']];
    return list.map(function (c, i) { return { id: 't' + (stamp + i), kind: i === 2 ? 'auto' : 'manual', title: c[0], steps: c[1], expected: c[2], runs: [] }; });
  }
  var openCase = {};
  function lastRun(c) { return c.runs[c.runs.length - 1]; }
  function evHtml(id) { var a = attOf(id); return a ? '<button class="p06-ev" type="button" data-att-open="' + a.id + '">' + icon(a.kind === 'video' ? 'play' : a.kind === 'image' ? 'image' : 'file') + esc(a.name) + (a.kind === 'video' ? ' <b>' + fmtSec(a.dur) + '</b>' : '') + '</button>' : ''; }
  function caseHtml(c) {
    var r = lastRun(c), st = r ? RES[r.res] : null, isOpen = !!openCase[c.id], ev = c.runs.reduce(function (n, x) { return n + x.ev.length; }, 0);
    return '<div class="p06-case' + (r ? ' is-' + r.res : '') + '" data-case="' + c.id + '" data-open="' + isOpen + '"><button class="p06-case-head" type="button" data-case-toggle aria-expanded="' + isOpen + '">' + icon('chevron-r', 'p06-case-chev') +
      '<span class="p06-case-st">' + icon(st ? st[2] : 'circle') + '</span><span class="cell-2"><span class="cell-title">' + esc(c.title) + '</span><span class="cell-sub">' + (c.kind === 'auto' ? 'automatyczny' : 'ręczny') + ' · ' + c.steps.length + ' ' + PJ.plural(c.steps.length, 'krok', 'kroki', 'kroków') +
      (r ? ' · ' + esc(personName(r.by)) + ' · ' + F.dt(r.at) : c.wait ? ' · ' + esc(c.wait) : ' · do wykonania') + '</span></span>' + (ev ? '<span class="p06-case-ev">' + icon('play') + ev + '</span>' : '') + (st ? PJ.st(st[0], st[1]) : PJ.st('muted', 'do wykonania')) + '</button>' +
      (isOpen ? '<div class="p06-case-body"><ol class="p06-steps">' + c.steps.map(function (x) { return '<li>' + esc(x) + '</li>'; }).join('') + '</ol><dl class="pj-props p06-expect"><dt>Oczekiwane</dt><dd>' + esc(c.expected) + '</dd></dl>' +
        (c.runs.length ? '<div class="p06-runs">' + c.runs.map(function (x) { var s = RES[x.res]; return '<div class="p06-run">' + PJ.st(s[0], s[1]) + '<span class="cell-2"><span class="cell-title">' + esc(x.round) + ' · ' + esc(personName(x.by)) + ' · ' + F.dt(x.at) + '</span>' + (x.note ? '<span class="p06-run-note">' + esc(x.note) + '</span>' : '') + (x.ev.length ? '<span class="p06-run-ev">' + x.ev.map(evHtml).join('') + '</span>' : '') + '</span></div>'; }).join('') + '</div>' : '') +
        (locked() ? '' : '<div class="p06-case-acts"><span class="pj-muted">Wynik w: ' + esc(roundName()) + '</span><button class="btn btn-sm" type="button" data-case-res="zdany">' + icon('check-circle') + 'Zdany</button><button class="btn btn-sm" type="button" data-case-res="niezdany">' + icon('x-circle') + 'Niezdany</button><button class="btn btn-sm" type="button" data-case-res="zablokowany">' + icon('alert') + 'Zablokowany</button><span class="pj-spacer"></span>' +
          '<button class="pj-icon-btn is-sm" type="button" data-case-edit data-tip="Zmień przypadek" aria-label="Zmień przypadek">' + icon('edit') + '</button><button class="pj-icon-btn is-sm" type="button" data-case-del data-tip="Usuń przypadek" aria-label="Usuń przypadek">' + icon('trash') + '</button></div>') + '</div>' : '') + '</div>';
  }
  // the developer opens the card and sees at once what the tester rejected, with the recording, before anything else
  function failHtml() {
    var bad = CASES.filter(function (c) { var r = lastRun(c); return r && r.res === 'niezdany'; });
    if (!bad.length) return '';
    var canHand = !locked() && !S.stop && STEPS.some(function (x) { return x.id === 'testy'; }) && T.step !== 'testy' && STEPS[STEP_AT].cat !== 'done';
    return '<section class="pj-box is-bad p06-fail" data-p06="fail"><div class="pj-box-title">' + icon('x-circle') + 'Niezdane testy: ' + bad.length + ' - do poprawy przed kolejną rundą</div>' + bad.map(function (c) {
      var r = lastRun(c);
      return '<div class="p06-fail-row"><b>' + esc(c.title) + '</b><span class="pj-muted">' + esc(personName(r.by)) + ' · ' + esc(r.round) + ' · ' + F.dt(r.at) + '</span>' + (r.note ? '<span class="p06-run-note">' + esc(r.note) + '</span>' : '') + '<span class="p06-run-ev">' + r.ev.map(evHtml).join('') + '<button class="pj-link p06-small" type="button" data-fail-case="' + c.id + '">Pokaż przypadek z krokami</button></span></div>';
    }).join('') + (canHand ? '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p06-retest>' + icon('flask') + 'Poprawione: przekaż do ponownych testów</button></div>' : '') + '</section>';
  }
  function testsHtml() {
    var n = { zdany: 0, niezdany: 0, zablokowany: 0, brak: 0 };
    CASES.forEach(function (c) { var r = lastRun(c); n[r ? r.res : 'brak']++; });
    return '<div class="p06-sec-head"><h3>Testy <span class="p06-n">' + CASES.length + '</span></h3>' + (n.zdany ? PJ.st('ok', n.zdany + ' ' + PJ.plural(n.zdany, 'zdany', 'zdane', 'zdanych')) : '') + (n.niezdany ? PJ.st('bad', n.niezdany + ' ' + PJ.plural(n.niezdany, 'niezdany', 'niezdane', 'niezdanych')) : '') + (n.zablokowany ? PJ.st('warn', n.zablokowany + ' ' + PJ.plural(n.zablokowany, 'zablokowany', 'zablokowane', 'zablokowanych')) : '') + (n.brak ? PJ.st('muted', n.brak + ' do wykonania') : '') +
      '<span class="pj-spacer"></span>' + (locked() ? '' : '<button class="btn btn-ghost btn-sm" type="button" data-case-new>' + icon('plus') + 'Dodaj przypadek</button>') + '</div>' +
      from('Przypadki ręczne pisze tester (' + testerNames() + '); automatyczne dodaje agent testujący z <a class="pj-link" href="p23-testy.html">Testów</a> i zapisuje własne nagranie. Rundy numeruje procedura: każde wejście w krok Testy to nowa runda. Nagrania i zrzuty trafiają do załączników tego zadania.') +
      (CASES.length ? '<div class="p06-caselist">' + CASES.map(caseHtml).join('') + '</div>' : emptyHtml('flask', 'Brak przypadków testowych. Zacznij od jednego: co sprawdzamy, w jakich krokach i jaki wynik jest poprawny. Potem zapiszesz wynik z nagraniem ekranu albo zrzutem.', locked() ? '' : '<button class="btn btn-sm" type="button" data-case-new>' + icon('plus') + 'Dodaj przypadek</button><button class="btn btn-ghost btn-sm" type="button" data-case-tpl>' + icon('file-text') + 'Wstaw przypadki z szablonu</button>'));
  }
  function testerNames() { var n = D.people.filter(function (p) { return p.functions.indexOf('Tester') >= 0 && ((D.members[T.project] || []).some(function (m) { return m[0] === p.id; }) || !D.members[T.project]); }).map(function (p) { return p.name; }); return n.length ? n.join(', ') : 'nikt w projekcie nie ma funkcji Tester, nadaj ją w Ustawieniach'; }
  function refreshTests() { var h = body.querySelector('[data-p06="tests"]'); if (h) { h.innerHTML = testsHtml(); PJ.hydrate(h); } refreshFail(); persist(); }
  function refreshFail() { var old = body.querySelector('[data-p06="fail"]'); if (old) old.remove(); var h = failHtml(), pin = body.querySelector('[data-p06="pin"]'); if (h && pin) { pin.insertAdjacentHTML('beforebegin', h); PJ.hydrate(pin.parentNode); } }
  function caseOf(id) { return CASES.filter(function (c) { return c.id === id; })[0]; }
  function caseWindow(c) {
    var w = PJ.window({ title: c ? 'Zmień przypadek testowy' : 'Nowy przypadek testowy · ' + K, icon: 'flask',
      body: '<div class="pj-form"><label for="p06-ct">Co sprawdzamy</label><input class="input" id="p06-ct" value="' + esc(c ? c.title : '') + '" autofocus placeholder="np. Import kończy się komunikatem po przerwaniu sieci">' +
        '<label for="p06-ck">Rodzaj</label><select class="select" id="p06-ck"><option value="manual"' + (c && c.kind === 'auto' ? '' : ' selected') + '>ręczny (tester)</option><option value="auto"' + (c && c.kind === 'auto' ? ' selected' : '') + '>automatyczny (agent testujący)</option></select>' +
        '<label for="p06-cs">Kroki</label><textarea class="textarea" id="p06-cs" rows="5" placeholder="Jeden krok w linii">' + esc(c ? c.steps.join('\n') : '') + '</textarea>' +
        '<label for="p06-ce">Oczekiwany wynik</label><textarea class="textarea" id="p06-ce" rows="2">' + esc(c ? c.expected : '') + '</textarea></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-case-save>' + icon('check') + (c ? 'Zapisz' : 'Dodaj przypadek') + '</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-case-save]').addEventListener('click', function () {
          var t = bd.querySelector('#p06-ct').value.trim(), steps = bd.querySelector('#p06-cs').value.split('\n').map(function (x) { return x.trim(); }).filter(Boolean);
          if (!t) { bd.querySelector('#p06-ct').focus(); return; }
          if (!steps.length) { bd.querySelector('#p06-cs').focus(); PJ.toast('Wpisz chociaż jeden krok', { tone: 'warn' }); return; }
          var next = { title: t, kind: bd.querySelector('#p06-ck').value, steps: steps, expected: bd.querySelector('#p06-ce').value.trim() || 'Zachowanie zgodne z opisem zadania.' };
          w.close();
          if (c) { var was = { title: c.title, kind: c.kind, steps: c.steps, expected: c.expected }; Object.keys(next).forEach(function (k) { c[k] = next[k]; }); refreshTests(); PJ.toast('Przypadek zmieniony', { undo: function () { Object.keys(was).forEach(function (k) { c[k] = was[k]; }); refreshTests(); } }); return; }
          next.id = 't' + Date.now(); next.runs = []; CASES.push(next); openCase[next.id] = true; refreshTests();
          PJ.toast('Dodano przypadek testowy', { icon: 'flask', undo: function () { CASES.splice(CASES.indexOf(next), 1); refreshTests(); } });
        });
      } });
  }
  // the result of one run: a note, evidence recorded or attached here, and for a failed case the way back to the developer
  function resultWindow(c, res) {
    var st = RES[res], evid = [], rec = null, dev = devStep(), round = roundName(), backWho = dev ? (lastWho(dev.id) || S.lead || (PJ.stepRule(PROC.id, dev.id, T.project).people[0] || {}).id || null) : null, back = res === 'niezdany' && !!dev && !!backWho && dev.id !== T.step;
    var w = PJ.window({ title: 'Wynik: ' + st[1] + ' · ' + c.title, icon: st[2],
      body: '<p class="p06-from">Wynik zapisze się w: <b>' + esc(round) + '</b>. Numer rundy rośnie, gdy zadanie ponownie wejdzie w krok Testy.</p><div class="pj-form" style="grid-template-columns:1fr"><label for="p06-rn">' + (res === 'zdany' ? 'Uwagi (opcjonalnie)' : res === 'niezdany' ? 'Co poszło nie tak' : 'Co blokuje test') + '</label><textarea class="textarea" id="p06-rn" rows="3" autofocus placeholder="' + (res === 'zdany' ? 'np. czas, wersja, dane testowe' : 'Na którym kroku, co widać na ekranie, czego oczekiwano') + '"></textarea></div>' +
        '<div class="p06-evbox"><div class="p06-evbox-head"><b>Dowody</b><span class="pj-muted">nagranie ekranu, zrzut albo plik: developer zobaczy dokładnie to, co Ty</span></div><div class="p06-evlist" data-ev="list"></div>' +
        '<div class="p06-evacts"><button class="btn btn-sm" type="button" data-ev="rec">' + icon('monitor') + 'Nagraj ekran</button><button class="btn btn-sm" type="button" data-ev="shot">' + icon('image') + 'Wklej zrzut</button><button class="btn btn-sm" type="button" data-ev="file">' + icon('upload') + 'Dodaj plik lub film</button><input type="file" multiple hidden accept="video/*,image/*,.log,.txt,.zip,.har" data-ev="input"></div></div>' +
        (back ? '<label class="p06-back"><input type="checkbox" data-ev="back" checked><span>Cofnij zadanie do kroku <b>' + esc(dev.label) + '</b> i przekaż: ' + esc(personName(backWho)) + ' (prowadził ten krok)</span></label>' : ''),
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ev="save">' + icon('check') + 'Zapisz wynik</button>',
      onOpen: function (bd) {
        var list = bd.querySelector('[data-ev="list"]'), recBtn = bd.querySelector('[data-ev="rec"]');
        function paint() {
          list.innerHTML = (rec ? '<div class="p06-rec"><i></i><b>Nagrywanie ekranu</b><span data-ev="clock">' + fmtSec(rec.s) + '</span><span class="pj-muted">karta przeglądarki z aplikacją</span></div>' : '') + (evid.map(function (a, i) { return '<div class="p06-evrow">' + icon(a.kind === 'video' ? 'play' : a.kind === 'image' ? 'image' : 'file') + '<span class="cell-2"><span class="cell-title">' + esc(a.name) + '</span><span class="cell-sub">' + (a.kind === 'video' ? fmtSec(a.dur) + ' · ' : '') + F.bytes(a.size) + '</span></span><button class="pj-icon-btn is-sm" type="button" data-ev-rm="' + i + '" aria-label="Usuń dowód">' + icon('x') + '</button></div>'; }).join('') ||
            (rec ? '' : '<div class="pj-muted p06-evnone">' + (res === 'zdany' ? 'Dowód nie jest wymagany, ale nagranie przyspiesza odbiór.' : 'Bez nagrania albo zrzutu developer będzie zgadywał. Dodaj chociaż jeden dowód.') + '</div>'));
          recBtn.innerHTML = rec ? icon('stop') + 'Zatrzymaj nagrywanie' : icon('monitor') + 'Nagraj ekran'; recBtn.classList.toggle('is-rec', !!rec);
        }
        function stopRec() { if (!rec) return; clearInterval(rec.t); var n = CASES.indexOf(c) + 1, sec = Math.max(4, rec.s); evid.push({ name: 'nagranie-' + K.toLowerCase() + '-przypadek-' + n + '.webm', kind: 'video', size: sec * 1.4e6, dur: sec }); rec = null; paint(); }
        bd.addEventListener('click', function (e) {
          var b = e.target.closest('[data-ev], [data-ev-rm]'); if (!b) return;
          if (b.hasAttribute('data-ev-rm')) { evid.splice(+b.getAttribute('data-ev-rm'), 1); paint(); return; }
          var a = b.getAttribute('data-ev');
          if (a === 'rec') { if (rec) { stopRec(); return; } rec = { s: 0 }; rec.t = setInterval(function () { if (!rec) return; rec.s++; var k = bd.querySelector('[data-ev="clock"]'); if (k) k.textContent = fmtSec(rec.s); }, 1000); paint(); }
          else if (a === 'shot') { evid.push({ name: 'zrzut-' + D.NOW.slice(11).replace(':', '') + '-' + (evid.length + 1) + '.png', kind: 'image', size: 380000 + evid.length * 21000 }); paint(); }
          else if (a === 'file') bd.querySelector('[data-ev="input"]').click();
          else if (a === 'save') {
            var note = bd.querySelector('#p06-rn').value.trim(), goBack = back && bd.querySelector('[data-ev="back"]').checked;
            if (res !== 'zdany' && !note) { bd.querySelector('#p06-rn').focus(); PJ.toast(res === 'niezdany' ? 'Opisz, co poszło nie tak' : 'Opisz, co blokuje test', { tone: 'warn' }); return; }
            stopRec(); w.close();
            var added = evid.map(function (x, i) { return { id: 'e' + Date.now() + i, name: x.name, kind: x.kind, size: x.size, dur: x.dur, by: D.me, at: D.NOW, note: 'dowód testu: ' + c.title }; });
            var run = { round: round, res: res, by: D.me, at: D.NOW, note: note, ev: added.map(function (x) { return x.id; }) };
            var evs = [{ t: 'test', at: D.NOW, who: D.me, text: round + ': „' + c.title + '” ' + st[1] + (note ? ' · ' + note : '') + (added.length ? ' · ' + added.length + ' ' + PJ.plural(added.length, 'dowód', 'dowody', 'dowodów') : '') }];
            added.forEach(function (x) { ATT.push(x); }); c.runs.push(run); evs.forEach(function (x) { ACT.push(x); }); openCase[c.id] = true;
            refreshTests(); refreshGallery(); refreshActs();
            var undoMove = goBack ? moveStep(dev.id, backWho, 'Niezdany test „' + c.title + '”: ' + note + (added.length ? ' (dowody w załącznikach zadania)' : ''), { silent: true, why: 'niezdany test' }) : null;
            PJ.toast('Wynik zapisany: ' + st[1] + (goBack ? ' · zadanie wraca do kroku ' + dev.label + ', ' + personName(backWho) + ' dostaje powiadomienie z dowodami' : ''), { icon: st[2], tone: res === 'zdany' ? undefined : 'warn', undo: function () { if (undoMove) undoMove(); c.runs.splice(c.runs.indexOf(run), 1); added.forEach(function (x) { ATT.splice(ATT.indexOf(x), 1); }); evs.forEach(function (x) { ACT.splice(ACT.indexOf(x), 1); }); refreshTests(); refreshGallery(); refreshActs(); } });
          }
        });
        bd.querySelector('[data-ev="input"]').addEventListener('change', function (e) { [].forEach.call(e.target.files, function (f) { evid.push({ name: f.name, kind: f.type.indexOf('video') === 0 ? 'video' : f.type.indexOf('image') === 0 ? 'image' : 'file', size: f.size, dur: 45 }); }); e.target.value = ''; paint(); });
        paint();
        if (sc.scene === 'testy' && res === 'niezdany') { bd.querySelector('#p06-rn').value = 'Po przerwaniu import pokazuje tylko „Błąd importu”, bez numeru paczki i liczby zapisanych wierszy.'; recBtn.click(); }
      } });
    return w;
  }
  function testClick(t) {
    var n, box = t.closest('[data-case]'), c = box && caseOf(box.getAttribute('data-case'));
    if (t.closest('[data-case-new]')) { caseWindow(null); return true; }
    if (t.closest('[data-case-tpl]')) { var made = genCasesFor(); made.forEach(function (c) { CASES.push(c); }); refreshTests(); PJ.toast('Dodano ' + made.length + ' ' + PJ.plural(made.length, 'przypadek', 'przypadki', 'przypadków') + ' z szablonu; popraw je pod to zadanie', { icon: 'flask', undo: function () { made.forEach(function (c) { CASES.splice(CASES.indexOf(c), 1); }); refreshTests(); } }); return true; }
    if (!c) return false;
    if (t.closest('[data-case-toggle]')) { openCase[c.id] = !openCase[c.id]; refreshTests(); return true; }
    if ((n = t.closest('[data-case-res]'))) { resultWindow(c, n.getAttribute('data-case-res')); return true; }
    if (t.closest('[data-case-edit]')) { caseWindow(c); return true; }
    if (t.closest('[data-case-del]')) { var i = CASES.indexOf(c); CASES.splice(i, 1); refreshTests(); PJ.toast('Usunięto przypadek „' + c.title + '”', { undo: function () { CASES.splice(i, 0, c); refreshTests(); } }); return true; }
    return false;
  }
  function timeHtml() {
    var est = RICH ? 12 * 60 : Math.round((T.points || 0) * 144 / 30) * 30, logged = RICH ? 9 * 60 + 30 : T.added ? 0 : Math.round(est * Math.min(1, (STEP_AT + (T.progress || 0)) / Math.max(1, STEPS.length - 1)) * .8 / 30) * 30, inStep = D.time.toMin(D.NOW) - D.time.toMin(STEP_SINCE);
    var rows = RICH ? '<dt>Piotr Zieliński</dt><dd>8 h</dd><dt>Marek Nowak</dt><dd>1 h 30 min (review !476)</dd>' : logged && S.lead ? '<dt>' + esc(personName(S.lead)) + '</dt><dd>' + F.dur(logged) + '</dd>' : '';
    logged += LOG.reduce(function (n, x) { return n + x.min; }, 0);
    var byWho = {};
    LOG.forEach(function (x) { byWho[x.who] = (byWho[x.who] || 0) + x.min; });
    rows += Object.keys(byWho).map(function (id) { return '<dt>' + esc(personName(id)) + '</dt><dd>' + F.dur(byWho[id]) + ' (wpisy z karty)</dd>'; }).join('');
    return '<div class="p06-time"><div><span class="p06-big">' + F.dur(logged) + '</span>' + (est ? '<span class="pj-muted"> z ' + F.dur(est) + ' szacunku' + (T.points ? ' (' + T.points + ' pkt)' : '') + '</span></div><span class="pj-progress is-ok"><i style="--p:' + Math.min(1, logged / est).toFixed(2) + '"></i></span>' : '<span class="pj-muted"> · bez szacunku (PM wycenia zadanie przy planowaniu sprintu)</span></div>') +
      '<dl class="pj-props">' + rows + '<dt>W kroku</dt><dd>' + esc(STEP) + ' od ' + F.timeOrDt(STEP_SINCE) + ' · ' + F.dur(inStep) + '</dd></dl>' +
      (locked() ? '' : '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p06-log>' + icon('timer') + 'Zaloguj czas</button></div>') + '</div>';
  }
  function plainCodeHtml() {
    var name = T.branch || K + '-' + T.title.toLowerCase().replace(/ł/g, 'l').normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 32);
    var copy = '<span class="pj-key">' + esc(name) + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(name) + '" data-copy-label="Skopiowano nazwę gałęzi" aria-label="Kopiuj nazwę gałęzi" data-tip="Kopiuj">' + icon('copy') + '</button>';
    if (!T.branch && !D.reposOf(T.project).length) return emptyHtml('git-branch', 'To zadanie nie ma kodu: projekt nie ma podpiętego repozytorium.', '');
    var canStart = STEPS.some(function (x, k) { return k > STEP_AT && x.cat === 'doing'; });
    if (!T.branch) return emptyHtml('git-branch', 'Zadanie nie ma jeszcze gałęzi. Skopiuj nazwę poniżej' + (canStart ? ' albo zacznij pracę tutaj: krok przesunie się do pracy developera, a nazwa gałęzi zapisze się w zadaniu.' : '.'), locked() || S.stop || !canStart ? '' : '<button class="btn btn-sm" type="button" data-p06-start>' + icon('git-branch') + 'Zacznij pracę: utwórz gałąź</button>') + '<dl class="pj-props"><dt>Nazwa gałęzi</dt><dd>' + copy + '</dd></dl>';
    var m = T.mr && D.mr(T.mr), pipe = { ok: ['ok', 'pipeline zielony'], run: ['info', 'pipeline w toku'], fail: ['bad', 'pipeline czerwony'] }[T.pipeline];
    return '<dl class="pj-props"><dt>Gałąź</dt><dd>' + copy + '</dd>' +
      (T.mr ? '<dt>Żądanie scalenia</dt><dd>' + (m ? '<button class="pj-link" type="button" data-open-tab="mr:' + m.id + '">' + esc(m.num) + '</button>' : '<span class="pj-key">' + esc(T.mr) + '</span>') + (pipe ? ' ' + PJ.st(pipe[0], pipe[1]) : '') + '</dd>' : '') + (T.review ? '<dt>Review</dt><dd>' + PJ.who(T.review, { size: 'sm' }) + '</dd>' : '') + '</dl>' +
      '<ul class="p06-commits">' + COMMITS.map(function (c) { return '<li><span class="pj-key">' + c[0] + '</span><span>' + esc(c[1]) + '</span></li>'; }).join('') + '</ul>';
  }
  // time spent in every step: calendar time (bar) and working time of the team calendar (pn-pt 8-16)
  function stepTimesHtml() {
    var now = D.NOW, rows = STEP_LOG.map(function (r) { var to = r[2] || now; return { step: r[0], from: r[1], to: to, cur: !r[2], who: r[3], cal: D.time.toMin(to) - D.time.toMin(r[1]), work: D.time.work(r[1], to, 'pl-8-16') }; });
    var max = Math.max.apply(null, rows.map(function (r) { return r.cal; }));
    var total = D.time.toMin(now) - D.time.toMin(STEP_LOG[0][1]);
    return '<div class="p06-steptimes"><div class="p06-st-head"><span>Czas w krokach</span><span class="pj-muted">razem ' + F.dur(total) + ' · ' + F.dur(D.time.work(STEP_LOG[0][1], now, 'pl-8-16'), 'pl-8-16') + '</span></div>' + rows.map(function (r) {
      return '<div class="p06-st' + (r.cur ? ' is-cur' : '') + '" data-tip-wide data-tip="' + esc(PJ.stepLabel(T.proc, r.step) + ': ' + F.dt(r.from) + ' → ' + (r.cur ? 'teraz' : F.dt(r.to)) + ' · ' + personName(r.who)) + '">' +
        '<span class="p06-st-name">' + esc(PJ.stepLabel(T.proc, r.step)) + '</span><span class="p06-st-bar"><i style="--p:' + (r.cal / max).toFixed(3) + '"></i></span>' +
        '<span class="p06-st-v"><b>' + F.dur(r.cal) + '</b><span class="pj-muted">' + F.dur(r.work, 'pl-8-16') + '</span></span></div>';
    }).join('') + '</div>';
  }
  // why this procedure and who takes the step: the type of the task picks the procedure, the rule of the step picks the person
  function procFrom() {
    var r = PJ.stepRule(PROC.id, T.step, T.project);
    return from('Procedura <a class="pj-link" href="p13-procedury.html">' + esc(PROC.name) + ' ' + esc(PROC.version) + '</a> - wybrana, bo typ zadania to „' + esc(D.typeLabel[T.type] || T.type) + '” (przypisanie typów do procedur: <a class="pj-link" href="p04-ustawienia.html?scene=procedury' + (T.project === 'nextapp' ? '' : '&projekt=' + T.project) + '">Ustawienia → Procedury</a>). Osobę w kroku „' + esc(STEP) + '” wskazuje reguła: ' + esc(r.text) + (STEP_WHO ? '; tu: ' + esc(personName(STEP_WHO)) : '') + '.');
  }
  function procActs() {
    if (locked() || S.stop) return '';
    var next = STEPS[STEP_AT + 1];
    return '<div class="p06-proc-acts">' + (next ? '<button class="btn btn-sm" type="button" data-p06-step="next">' + icon('arrow-r') + 'Przenieś do: ' + esc(next.label) + '</button>' : '<span class="pj-muted p06-small">To ostatni krok procedury.</span>') + (STEP_AT > 0 ? '<button class="btn btn-ghost btn-sm" type="button" data-p06-step="back">' + icon('undo') + 'Cofnij…</button>' : '') + '</div>';
  }
  function codeFrom() {
    var repo = D.reposOf(T.project)[0];
    return from(repo ? 'Repozytorium <a class="pj-link" href="p22-repozytoria.html' + (T.project === 'nextapp' ? '' : '?projekt=' + T.project) + '">' + esc(repo.path) + '</a> (' + esc(repo.provider) + ', podpięte w <a class="pj-link" href="p17-integracje.html">Integracjach</a>). Gałąź nazywa się <span class="pj-key">KLUCZ-skrócony-tytuł</span>; pierwszy commit na niej przesuwa zadanie do kroku z kodem, a merge request i pipeline pokazują się tu same.' : 'Projekt nie ma podpiętego repozytorium: podepnij je w <a class="pj-link" href="p22-repozytoria.html' + (T.project === 'nextapp' ? '' : '?projekt=' + T.project) + '">Repozytoriach</a> (dostawcę łączysz w <a class="pj-link" href="p17-integracje.html">Integracjach</a>), a wtedy gałąź i merge requesty zaczną się tu pojawiać.');
  }
  function rightHtml() {
    var risky = TICKETS.filter(function (t) { return t.risk === 'zagrozone'; }).length, next = STEPS[STEP_AT + 1];
    return '<div class="p06-right" data-p06="right">' +
      section('proc', 'workflow', 'Procedura', (S.stop ? 'nie będzie realizowane' : esc(STEP) + (T.due ? ' · ' + F.date(T.due) : '')), procFrom() + PJ.procHtml({ proc: T.proc, step: T.step, who: STEP_WHO, due: T.due, note: RICH ? 'MR !481' : T.stepNote }) + procActs() + '<div class="p06-note">W kroku od ' + F.timeOrDt(STEP_SINCE) + '.' + (RICH ? ' Następny krok: Testy (agent testujący i retest testera równolegle).' : next ? ' Następny krok: ' + esc(next.label) + '.' : '') + '</div>' + stepTimesHtml()) +
      (TICKETS.length ? section('tickets', 'briefcase', 'Zgłoszenia klientów', TICKETS.length + ' · ' + (risky ? '<span class="p06-warn">' + risky + ' zagrożone</span>' : 'w terminie'), from('Zegary liczy pulpit SLA z umowy klienta (<a class="pj-link" href="p14-umowy.html">Umowy</a>) i kalendarza pracy; to zadanie jest dowodem rozwiązania.') + TICKETS.map(function (t, i) { return ticketBlock(t) + (RICH && !i ? '<div data-p06="hint">' + hintHtml() + '</div>' : ''); }).join('')) : '') +
      section('rel', 'link', 'Relacje', (RICH ? 'epik NA-210 · ' : '') + RELS.length + ' ' + PJ.plural(RELS.length, 'relacja', 'relacje', 'relacji'), from('Powiązania ustawia autor lub PM: epik grupuje zadania, relacje wskazują blokady i duplikaty (to samo robisz w oknie Nowe zadanie).') + '<div data-p06="rel">' + relHtml() + '</div>') +
      (RICH ? section('backport', 'git-branch', 'Backport', '2.5 scalone · 2.4 w review · 2.3 do zrobienia', '<div data-p06="bp">' + backportHtml() + '</div>') : '') +
      section('code', 'git-pr', 'Kod', RICH ? 'MR !481 · pipeline zielony' : T.mr ? 'żądanie scalenia' : T.branch ? 'gałąź' : 'bez gałęzi', codeFrom() + (RICH ? codeHtml() : plainCodeHtml())) +
      section('time', 'timer', 'Czas', RICH ? '9 h 30 min z 12 h' : (T.points ? T.points + ' pkt' : 'bez szacunku'), from('Szacunek: punkty zadania × 2,4 h (ustawia PM przy planowaniu sprintu). Czas zalogowany przyciskiem poniżej liczy się tu i trafia do tygodnia osoby w <a class="pj-link" href="p24-czas.html">Czasie</a>.') + timeHtml()) + '</div>';
  }
  var ups = null;
  function render() {
    var left = body.querySelector('[data-p06="left"]'), top = left ? left.scrollTop : 0;
    body.innerHTML = '<div class="p06">' + leftHtml() + rightHtml() + '</div>';
    PJ.hydrate(body);
    renderBar();
    if (ups) ups.mount();
    body.querySelector('[data-p06="left"]').scrollTop = top;
  }
  function refreshHint() { var h = body.querySelector('[data-p06="hint"]'); h.innerHTML = hintHtml(); PJ.hydrate(h); }
  function refreshActs() { var list = body.querySelector('[data-p06="acts"]'); list.innerHTML = actHtml(); PJ.hydrate(list); persist(); }
  function refreshGallery() { var g = body.querySelector('[data-p06="gallery"]'); g.innerHTML = galleryHtml(); body.querySelector('[data-p06="att-n"]').textContent = ATT.length; persist(); }

  // =============================================================================
  // Resumable uploads (hash, 512 KiB chunks, pause and resume, an upload interrupted by a reload resumes with the same file)
  // =============================================================================
  var CHUNK = 512 * 1024, upSeq = 0;
  function fakeSha(s) { var h = 2166136261, out = ''; for (var i = 0; i < 64; i++) { h ^= s.charCodeAt(i % s.length) + i; h = Math.imul(h, 16777619) >>> 0; out += (h & 15).toString(16); } return out; }
  // an upload from an earlier session of this tab, still waiting on the server (first visit)
  var PENDING = !RICH ? [] : [{ name: 'log-pelny-import-2026-12-02.zip', size: 92e6, done: 41e6, kind: 'file' }];
  function uploader(o) {
    var rows = [], timer = 0;
    function host() { return body.querySelector('[data-p06="ups"]'); }
    function store() { PJ.ui.set(o.storeKey, rows.map(function (r) { return { name: r.name, size: r.size, done: r.done, kind: r.kind }; })); }
    function kindOf(type) { return /^image\//.test(type || '') ? 'image' : /^video\//.test(type || '') ? 'video' : 'file'; }
    function add(f) {
      var r = { id: 'u' + (++upSeq), name: f.name, size: Math.max(1, f.size || 1), kind: f.kind || kindOf(f.type), thumb: f.thumb || null, done: f.done || 0, hashed: 0, phase: f.phase || 'hashing', file: f.file || null };
      rows.push(r); paint(r); store(); run();
      return r;
    }
    function run() { if (!timer && rows.some(busy)) timer = setInterval(step, 120); }
    function busy(r) { return r.phase === 'hashing' || r.phase === 'uploading'; }
    function elOf(r) { var h = host(); return h ? h.querySelector('[data-up="' + r.id + '"]') : null; }
    function step() {
      var act = rows.filter(busy);
      if (!act.length) { clearInterval(timer); timer = 0; return; }
      act.forEach(function (r) {
        if (r.phase === 'hashing') { r.hashed = Math.min(r.size, r.hashed + Math.max(r.size / 5, 1)); if (r.hashed >= r.size) { r.phase = 'uploading'; r.sha = fakeSha(r.name + r.size); paint(r); } else bar(r); return; }
        r.done = Math.min(r.size, r.done + Math.max(r.size / 24, CHUNK));
        if (r.done >= r.size) { r.phase = 'done'; r.sha = r.sha || fakeSha(r.name + r.size); var el = elOf(r); rows.splice(rows.indexOf(r), 1); if (el) el.remove(); store(); o.onDone(r); } else bar(r);
      });
    }
    function pct(r) { return r.phase === 'hashing' ? r.hashed / r.size : r.done / r.size; }
    function text(r) {
      var p = Math.round(pct(r) * 100), bytes = F.bytes(r.done) + ' / ' + F.bytes(r.size);
      return { hashing: 'Sprawdzanie pliku (SHA-256) · ' + p + '%', uploading: 'Przesyłanie · ' + p + '% · ' + bytes + ' · kawałki po 512 KiB', paused: 'Wstrzymane · ' + bytes + ' zapisane na serwerze; wznowisz od tego miejsca',
        interrupted: 'Przerwane w poprzedniej sesji · ' + bytes + ' na serwerze · wybierz ten sam plik, aby wznowić', picking: 'Wybierz plik „' + r.name + '” w oknie systemowym…',
        mismatch: 'To inny plik. Wybierz oryginalny plik „' + r.name + '” (' + F.bytes(r.size) + '), aby wznowić' }[r.phase];
    }
    function bar(r) {
      var el = elOf(r);
      if (!el) return;
      el.querySelector('.p06-up-bar > i').style.setProperty('--p', pct(r).toFixed(3));
      el.querySelector('[data-up-text]').textContent = text(r);
    }
    function acts(r) {
      var b = function (a, ic, label) { return '<button class="btn btn-ghost btn-sm" type="button" data-up-act="' + a + '">' + icon(ic) + label + '</button>'; };
      if (locked()) return '';
      if (busy(r)) return b('pause', 'pause', 'Wstrzymaj');
      if (r.phase === 'paused') return b('resume', 'play', 'Wznów') + b('drop', 'x', 'Odrzuć');
      return b('pick', 'upload', 'Wybierz ten sam plik') + b('drop', 'x', 'Odrzuć');
    }
    function paint(r) {
      var h = host();
      if (!h) return;
      var el = elOf(r);
      if (!el) { el = doc.createElement('div'); el.className = 'p06-up'; el.setAttribute('data-up', r.id); h.appendChild(el); }
      el.setAttribute('data-phase', r.phase);
      el.innerHTML = '<span class="p06-up-ico">' + (r.thumb ? '<img src="' + r.thumb + '" alt="">' : icon(r.kind === 'image' ? 'image' : r.kind === 'video' ? 'play' : 'paperclip')) + '</span><span class="cell-2"><span class="cell-title">' + esc(r.name) + '</span><span class="cell-sub" data-up-text>' + esc(text(r)) + '</span></span>' +
        '<span class="pj-progress p06-up-bar' + (r.phase === 'mismatch' ? ' is-bad' : r.phase === 'paused' || r.phase === 'interrupted' ? ' is-warn' : '') + '"><i style="--p:' + pct(r).toFixed(3) + '"></i></span><span class="p06-up-acts">' + acts(r) + '</span>';
    }
    // the system file chooser for resuming lives outside the task view
    var picker = doc.createElement('input'), pickFor = null;
    picker.type = 'file'; picker.hidden = true;
    doc.body.appendChild(picker);
    picker.addEventListener('change', function () {
      var f = picker.files && picker.files[0], r = pickFor;
      picker.value = ''; pickFor = null;
      if (!f || !r) return;
      if (f.name !== r.name || f.size !== r.size) { r.phase = 'mismatch'; paint(r); return; }
      r.file = f; r.phase = 'uploading'; paint(r); run();
    });
    function act(id, a) {
      var r = rows.filter(function (x) { return x.id === id; })[0];
      if (!r) return;
      if (a === 'pause') { r.phase = 'paused'; paint(r); store(); }
      else if (a === 'resume') { r.phase = 'uploading'; paint(r); run(); }
      else if (a === 'pick') { r.phase = 'picking'; paint(r); pickFor = r; picker.click(); }
      else if (a === 'drop') {
        var at = rows.indexOf(r), el = elOf(r);
        rows.splice(at, 1); if (el) el.remove(); store();
        PJ.toast('Odrzucono przesyłanie: ' + r.name + '; serwer zwolni zapisane kawałki', { undo: function () { rows.splice(at, 0, r); mount(); store(); } });
      }
    }
    function mount() { var h = host(); if (!h) return; h.innerHTML = ''; rows.forEach(paint); }
    PJ.ui.get(o.storeKey, PENDING).forEach(function (x) { add({ name: x.name, size: x.size, done: x.done, kind: x.kind, phase: 'interrupted' }); });
    function addFiles(list) {
      Array.prototype.forEach.call(list || [], function (f) { add({ name: f.name, size: f.size, type: f.type, file: f, thumb: /^image\//.test(f.type || '') && window.URL ? URL.createObjectURL(f) : null }); });
    }
    function pasteImages(items) {
      var n = 0;
      Array.prototype.forEach.call(items || [], function (it) {
        if (it.kind !== 'file' || !/^image\//.test(it.type)) return;
        var src = it.getAsFile();
        if (!src) return;
        add({ name: 'schowek-' + D.NOW.replace(/[:T]/g, '-') + '-' + (++n) + '.' + ((it.type.split('/')[1] || 'png').replace(/[^a-z0-9]/g, '') || 'png'), size: src.size, type: it.type, file: src, thumb: window.URL ? URL.createObjectURL(src) : null });
      });
      return n;
    }
    function readClipboard() {
      var cb = navigator.clipboard;
      var fail = function () { PJ.toast('Przeglądarka nie dała dostępu do schowka. Kliknij w zadanie i naciśnij ' + PJ.kbd('Mod+V') + ', aby wkleić zrzut.', { tone: 'info', icon: 'image' }); };
      if (!cb || !cb.read) { fail(); return; }
      cb.read().then(function (list) {
        var found = 0;
        list.forEach(function (item) {
          var t = item.types.filter(function (x) { return /^image\//.test(x); })[0];
          if (!t) return;
          found++;
          item.getType(t).then(function (blob) { add({ name: 'schowek-' + D.NOW.replace(/[:T]/g, '-') + '.' + (t.split('/')[1] || 'png'), size: blob.size, type: t, thumb: URL.createObjectURL(blob) }); });
        });
        if (!found) PJ.toast('W schowku nie ma obrazu. Zrób zrzut ekranu i spróbuj ponownie.', { tone: 'info', icon: 'image' });
      }).catch(fail);
    }
    return { addFiles: addFiles, pasteImages: pasteImages, readClipboard: readClipboard, act: act, mount: mount };
  }
  function attachDone(r) {
    var a = { id: 'a' + (ATT.length + 10) + r.id, name: r.name, kind: r.kind === 'image' ? 'image' : r.kind === 'video' ? 'video' : 'file', size: r.size, by: D.me, at: D.NOW, thumb: r.thumb, dur: 60 };
    ATT.push(a); refreshGallery();
    var c = { t: 'step', at: D.NOW, who: D.me, text: 'dodała załącznik ' + r.name + ' (' + F.bytes(r.size) + ')' };
    ACT.push(c); refreshActs();
    PJ.toast('Dołączono ' + r.name + ' · sha256 ' + r.sha.slice(0, 6) + '…', { icon: 'paperclip', undo: function () { ATT.splice(ATT.indexOf(a), 1); ACT.splice(ACT.indexOf(c), 1); refreshGallery(); refreshActs(); } });
  }

  // =============================================================================
  // Attachment previews: image, text log, the recording with its converted preview, other files (download only)
  // =============================================================================
  function attOf(id) { return ATT.filter(function (a) { return a.id === id; })[0]; }
  function download(a) { PJ.toast('Pobieranie oryginału: ' + a.name + ' (' + F.bytes(a.size) + '). Pozostaw stronę otwartą.', { icon: 'download' }); }
  function previewAtt(a) {
    if (!a) return;
    var foot = '<button class="btn btn-ghost" type="button" data-pv-dl>' + icon('download') + 'Pobierz oryginał</button><button class="btn btn-primary" type="button" data-window-close>Gotowe</button>';
    var meta = '<dl class="pj-props p06-pv-meta"><dt>Dodał</dt><dd>' + esc(personName(a.by)) + ' · ' + F.dt(a.at) + '</dd><dt>Rozmiar</dt><dd>' + F.bytes(a.size) + '</dd>' + (a.note ? '<dt>Opis</dt><dd>' + esc(a.note) + '</dd>' : '') + '</dl>';
    if (a.kind === 'video') { videoWindow(a); return; }
    var inner = a.kind === 'image' ? (a.thumb ? '<img class="p06-pv-img" src="' + a.thumb + '" alt="' + esc(a.name) + '">' : '<div class="p06-shot is-big">' + shotHtml() + '</div>')
      : a.kind === 'text' ? '<pre class="p06-pv-log">' + esc(['2026-12-01 08:41:02 INFO  OpcImportJob start: serwerownia-B-2026-11.xlsx (124 300 wierszy)', '2026-12-01 08:41:02 INFO  mapowanie: domyślne (37 kolumn)', '2026-12-01 08:58:40 INFO  postęp 50 000 / 124 300', '2026-12-01 09:19:12 INFO  postęp 100 000 / 124 300', '2026-12-01 09:19:13 WARN  pamięć procesu 1,98 GB / 2 GB', '2026-12-01 09:19:14 ERROR OutOfMemory w BatchWriter.Flush (transakcja 100 000 wierszy)', '2026-12-01 09:19:14 INFO  stan zadania importu: w toku (brak komunikatu dla operatora)'].join('\n')) + '</pre>'
      : '<div class="pj-empty p06-pv-none">' + icon('file') + '<b>Podglądu nie ma dla tego typu pliku</b><span>Pobierz plik, aby otworzyć go w odpowiedniej aplikacji.</span></div>';
    var w = PJ.window({ title: a.name, icon: a.kind === 'image' ? 'image' : 'file', size: 'lg', body: inner + meta, foot: foot, onOpen: function (bd) { bd.querySelector('[data-pv-dl]').addEventListener('click', function () { download(a); }); } });
    return w;
  }
  // the recording of the test agent: the original (WebM) gets a converted preview with seeking (H.264); the window shows the conversion
  function videoWindow(a) {
    var st = { t: 0, playing: false, speed: 1, timer: 0, conv: converted ? 100 : 0 };
    var w = PJ.window({ title: a.name, icon: 'play', size: 'lg',
      body: '<div class="p06-vid" data-v="root"><div class="p06-vid-stage"><span class="p06-vid-app"><span class="p06-shot-bar"><i></i><i></i><i></i><span>NextApp · Import OPC · test-2.5.0-rc2</span></span><span class="p06-vid-body"><span class="p06-shot-title">Import: arkusz-e2e-124300.xlsx</span><span class="p06-shot-prog"><i data-v="prog" style="--p:0"></i></span><span class="p06-shot-row" data-v="rows">0 / 124 300 wierszy</span><span class="p06-vid-batch" data-v="batch">paczka 1 z 3</span></span></span>' +
        '<button class="p06-vid-big" type="button" data-v="big" aria-label="Odtwórz">' + icon('play') + '</button></div>' +
        '<div class="p06-vid-bar"><button class="pj-icon-btn" type="button" data-v="toggle" aria-label="Odtwórz">' + icon('play') + '</button><span class="p06-vid-time" data-v="time">0:00 / ' + fmtSec(a.dur) + '</span>' +
        '<input class="p06-vid-seek" type="range" min="0" max="' + a.dur + '" value="0" step="1" data-v="seek" aria-label="Przewijanie"><button class="btn btn-ghost btn-sm" type="button" data-v="speed" aria-label="Prędkość">1×</button></div></div>' +
        '<div class="p06-vid-status" data-v="status"></div>' +
        '<dl class="pj-props p06-pv-meta"><dt>Nagrał</dt><dd>' + PJ.who(a.by, { size: 'sm' }) + ' · runda 1 na main · ' + F.dt(a.at) + '</dd><dt>Oryginał</dt><dd>WebM (VP9) 1920×1080 · ' + F.bytes(a.size) + ' · ' + fmtSec(a.dur) + '</dd><dt>Podgląd</dt><dd>H.264 720p z przewijaniem, konwersja na węźle helios</dd></dl>',
      foot: '<button class="btn btn-ghost" type="button" data-v="retry" hidden>' + icon('refresh') + 'Ponów podgląd</button><button class="btn btn-ghost" type="button" data-v="dl">' + icon('download') + 'Pobierz oryginał</button><button class="btn btn-primary" type="button" data-window-close>Gotowe</button>',
      onOpen: function (bd) {
        var $ = function (s) { return bd.querySelector('[data-v="' + s + '"]'); };
        function ready() { return st.conv >= 100; }
        function paintStatus() {
          var s = $('status');
          if (ready()) s.innerHTML = icon('check-circle') + 'Podgląd wideo gotowy · ' + F.dur(Math.round(a.dur / 60)) + ' ' + (a.dur % 60) + ' s · H.264 720p, 18 MB z ' + F.bytes(a.size) + ' oryginału';
          else s.innerHTML = '<span class="pj-progress p06-vid-conv"><i style="--p:' + (st.conv / 100).toFixed(2) + '"></i></span>' + (st.conv < 12 ? 'Podgląd wideo oczekuje w kolejce. Możesz już pobrać oryginał.' : 'Przygotowywanie podglądu wideo z przewijaniem… ' + st.conv + '%');
          s.classList.toggle('is-ready', ready());
          ['toggle', 'big', 'seek', 'speed'].forEach(function (k) { var el = $(k); if (ready()) { el.removeAttribute('aria-disabled'); el.removeAttribute('data-tip'); el.disabled = false; } else { el.setAttribute('aria-disabled', 'true'); el.setAttribute('data-tip', 'Podgląd w konwersji; możesz już pobrać oryginał'); if (k === 'seek') el.disabled = true; } });
        }
        function paintFrame() {
          var k = st.t / a.dur, rows = Math.round(124300 * k);
          $('prog').style.setProperty('--p', k.toFixed(3));
          $('rows').textContent = F.int(rows) + ' / 124 300 wierszy';
          $('batch').textContent = 'paczka ' + Math.min(3, Math.floor(rows / 50000) + 1) + ' z 3 · zapis postępu po każdej paczce';
          $('time').textContent = fmtSec(st.t) + ' / ' + fmtSec(a.dur);
          $('seek').value = st.t;
          var ic = st.playing ? 'pause' : 'play';
          $('toggle').innerHTML = icon(ic); $('toggle').setAttribute('aria-label', st.playing ? 'Pauza' : 'Odtwórz');
          bd.querySelector('.p06-vid').classList.toggle('is-playing', st.playing);
        }
        function play(on) {
          if (!ready()) return;
          st.playing = on;
          clearInterval(st.timer);
          if (on) st.timer = setInterval(function () { if (!bd.isConnected) { clearInterval(st.timer); return; } st.t = Math.min(a.dur, st.t + 0.25 * st.speed); if (st.t >= a.dur) { st.playing = false; clearInterval(st.timer); } paintFrame(); }, 250);
          paintFrame();
        }
        $('toggle').addEventListener('click', function () { if (ready()) play(!st.playing); });
        $('big').addEventListener('click', function () { if (ready()) play(true); });
        $('seek').addEventListener('input', function () { st.t = +$('seek').value; paintFrame(); });
        $('speed').addEventListener('click', function () { if (!ready()) return; st.speed = st.speed === 1 ? 2 : st.speed === 2 ? 4 : 1; $('speed').textContent = st.speed + '×'; });
        $('dl').addEventListener('click', function () { download(a); });
        $('retry').addEventListener('click', function () { st.conv = 0; $('retry').hidden = true; convert(); });
        // conversion of the preview runs on the server; the window polls its state
        function convert() {
          paintStatus();
          if (ready()) return;
          var tm = setInterval(function () {
            if (!bd.isConnected) { clearInterval(tm); return; }
            st.conv = Math.min(100, st.conv + 9);
            if (st.conv >= 100) { clearInterval(tm); converted = true; }
            paintStatus();
          }, 260);
        }
        convert(); paintFrame();
      } });
    return w;
  }

  // =============================================================================
  // Comments: @mentions with suggestions, send, edit and delete one's own, link to a comment
  // =============================================================================
  var MENTIONABLE = D.people.filter(function (p) { return p.id !== 'kw' && p.id !== 'mk'; });
  var ments = [], pop = { open: false, sel: 0, list: [], start: 0 };
  function composer() { return body.querySelector('[data-p06="composer"]'); }
  function paintMents() {
    var host = body.querySelector('[data-p06="ments"]');
    if (!host) return;
    host.innerHTML = ments.map(function (id) { return '<span class="p06-ment">@' + esc(personName(id)) + '<button type="button" data-unment="' + id + '" aria-label="' + esc('Usuń wzmiankę ' + personName(id)) + '">' + icon('x') + '</button></span>'; }).join('');
  }
  function closePop() { var p = body.querySelector('[data-p06="mpop"]'); if (p) p.hidden = true; pop.open = false; }
  function paintPop() {
    var p = body.querySelector('[data-p06="mpop"]');
    p.innerHTML = '<div class="p06-mpop-head">Wspomnij osobę z projektu</div>' + pop.list.map(function (x, i) {
      return '<button type="button" role="option" class="p06-mpop-item' + (i === pop.sel ? ' is-sel' : '') + '" aria-selected="' + (i === pop.sel) + '" data-mpick="' + x.id + '">' + PJ.avatar(x.id, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(x.name) + '</span><span class="cell-sub">' + esc(x.fn) + (x.id === S.lead ? ' · prowadzi zadanie' : '') + '</span></span></button>';
    }).join('') + (pop.list.length ? '' : '<div class="p06-mpop-none">Nikt w projekcie nie pasuje</div>');
    p.hidden = false; pop.open = true;
  }
  function onType() {
    var ta = composer(), pos = ta.selectionStart, before = ta.value.slice(0, pos), m = /(^|\s)@([^\s@]{0,24})$/.exec(before);
    if (!m) { closePop(); return; }
    var qq = PJ.fold(m[2]);
    pop.start = pos - m[2].length - 1;
    pop.list = MENTIONABLE.filter(function (p) { return !qq || PJ.fold(p.name).split(' ').some(function (w) { return w.indexOf(qq) === 0; }); }).slice(0, 6);
    pop.sel = 0;
    paintPop();
  }
  function pick(id) {
    var ta = composer(), p = D.person(id), pos = ta.selectionStart;
    ta.value = ta.value.slice(0, pop.start) + '@' + p.name + ' ' + ta.value.slice(pos);
    var caret = pop.start + p.name.length + 2;
    ta.setSelectionRange(caret, caret); ta.focus();
    if (ments.indexOf(id) < 0) ments.push(id);
    closePop(); paintMents();
  }
  function sendComment() {
    var c = composer(), text = c.value.trim();
    if (!text) { c.focus(); PJ.toast('Wpisz treść komentarza', { tone: 'warn' }); return; }
    var used = ments.filter(function (id) { return text.indexOf('@' + personName(id)) >= 0; });
    var a = { t: 'comment', id: 'c-' + (commentSeq++), at: D.NOW, who: D.me, text: text, mentions: used };
    ACT.push(a); c.value = ''; ments = []; paintMents(); closePop();
    if (actFilter !== 'all' && actFilter !== 'comment') actFilter = 'all';
    refreshActs();
    var left = body.querySelector('[data-p06="left"]'); left.scrollTop = left.scrollHeight;
    var notified = used.map(function (id) { return '@' + personName(id); }).concat([S.lead, 'mn'].filter(function (id) { return id !== D.me && used.indexOf(id) < 0; }).map(personName));
    PJ.toast('Komentarz dodany; powiadomieni: ' + notified.join(', '), { undo: function () { ACT.splice(ACT.indexOf(a), 1); refreshActs(); } });
  }
  function commentOf(id) { return ACT.filter(function (a) { return a.id === id; })[0]; }
  function commentLink(id) { return LINK + '?komentarz=' + id; }
  PJ.registerMenu('p06-comment', function (anchor, id) {
    var a = commentOf(id);
    if (!a) return [];
    var own = a.who === D.me && !locked();
    var items = [{ label: 'Kopiuj link do komentarza', icon: 'link', run: function () { PJ.copy(commentLink(id), 'Link do komentarza skopiowany'); } }];
    if (!locked()) items.push({ label: 'Odpowiedz z cytatem', icon: 'message', run: function () { reply(a); } });
    if (own) items.push({ sep: true }, { label: 'Edytuj', icon: 'edit', run: function () { editComment(a); } }, { label: 'Usuń', icon: 'trash', danger: true, run: function () { deleteComment(a); } });
    else items.push({ sep: true }, { note: 'Edytować i usuwać można tylko własne komentarze.' });
    return items;
  });
  function reply(a) {
    var c = composer();
    c.value = '> ' + a.text.split('\n')[0].slice(0, 120) + '\n@' + personName(a.who) + ' ';
    if (ments.indexOf(a.who) < 0) ments.push(a.who);
    paintMents();
    c.focus(); c.setSelectionRange(c.value.length, c.value.length);
  }
  function editComment(a) {
    var host = body.querySelector('[data-cbody="' + a.id + '"]');
    if (!host) return;
    host.outerHTML = '<div class="p06-cedit" data-cedit="' + a.id + '"><textarea class="textarea" rows="3" aria-label="Edytuj komentarz">' + esc(a.text) + '</textarea><div class="p06-cedit-acts"><span class="pj-muted p06-small">Wzmianki zostają; zmiana zapisze się z dopiskiem „edytowany”.</span><span class="pj-spacer"></span><button class="btn btn-ghost btn-sm" type="button" data-cedit-cancel>Anuluj</button><button class="btn btn-primary btn-sm" type="button" data-cedit-save>' + icon('check') + 'Zapisz</button></div></div>';
    var ed = body.querySelector('[data-cedit="' + a.id + '"]'), ta = ed.querySelector('textarea');
    ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length);
    ed.querySelector('[data-cedit-cancel]').addEventListener('click', refreshActs);
    ed.querySelector('[data-cedit-save]').addEventListener('click', function () {
      var v = ta.value.trim(), was = { text: a.text, edited: a.edited };
      if (!v) { PJ.toast('Komentarz nie może być pusty; aby go usunąć, wybierz „Usuń”', { tone: 'warn' }); return; }
      a.text = v; a.edited = D.NOW; refreshActs();
      PJ.toast('Komentarz zapisany', { undo: function () { a.text = was.text; a.edited = was.edited; refreshActs(); } });
    });
  }
  function deleteComment(a) {
    var at = ACT.indexOf(a);
    ACT.splice(at, 1); refreshActs();
    PJ.toast('Komentarz usunięty', { icon: 'trash', undo: function () { ACT.splice(at, 0, a); refreshActs(); } });
  }
  function focusComment(id) {
    if (actFilter !== 'all' && actFilter !== 'comment') { actFilter = 'all'; refreshActs(); body.querySelectorAll('[data-act-filter]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-act-filter') === 'all'); }); }
    var li = body.querySelector('[data-comment="' + id + '"]');
    if (!li) return;
    li.classList.remove('is-target'); void li.offsetWidth; li.classList.add('is-target');
    li.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' });
  }

  // =============================================================================
  // Handover with a pinned note, "nie będzie realizowane", archive and delete (the shared impact window)
  // =============================================================================
  function handoverWindow(preset) {
    preset = preset || {};
    var cands = D.people.filter(function (p) { return p.functions.indexOf('Developer') >= 0 || p.functions.indexOf('Tester') >= 0; }).filter(function (p) { return p.id !== S.lead; });
    var w = PJ.window({ title: 'Przekaż zadanie ' + K + '', icon: 'forward',
      body: '<div class="pj-form p06-ho"><label>Prowadzący</label><span>' + PJ.who(S.lead, { size: 'sm' }) + ' <span class="pj-muted">teraz</span></span>' +
        '<label>Przekaż do</label><select class="select" name="to">' + cands.map(function (p) { return '<option value="' + p.id + '"' + (p.id === (preset.to || 'ps') ? ' selected' : '') + '>' + esc(p.name) + ' · ' + esc(p.fn) + (p.note ? ' · ' + esc(p.note) : '') + '</option>'; }).join('') + '</select>' +
        '<span class="pj-form-hint">Osoba z prawem edycji zadań w projekcie ' + esc(PROJ.name) + '. Przydział i notatka zapisują się razem.</span>' +
        '<label>Notatka</label><textarea class="textarea" name="note" rows="6" placeholder="Co jest zrobione, co zostało, na co uważać (Markdown)">' + esc(preset.note || '') + '</textarea>' +
        '<label>Wraca do mnie</label><select class="select" name="back"><option value="">nie wraca</option><option value="2026-12-07">pn 07.12 (po dyżurze SLA)</option><option value="2026-12-14">pn 14.12</option></select></div>' +
        '<div class="pj-box p06-ho-fx"><div class="pj-box-title">' + icon('info') + 'Co się stanie</div><ul class="p06-ho-list"><li>Notatka zostanie przypięta na górze zadania i w aktywności.</li><li>Nowy prowadzący dostanie powiadomienie w Skrzynce i e-mail.</li><li>Krok ' + esc(STEP) + ' bez zmian' + (TICKETS.length ? '; zegary zgłoszeń ' + TKEYS + ' liczą dalej' : '') + '.</li></ul></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ho-ok>' + icon('forward') + 'Przekaż</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-ho-ok]').addEventListener('click', function () {
          var to = bd.querySelector('[name="to"]').value, note = bd.querySelector('[name="note"]').value.trim(), back = bd.querySelector('[name="back"]').value;
          if (!note) { bd.querySelector('[name="note"]').focus(); PJ.toast('Napisz notatkę dla nowego prowadzącego', { tone: 'warn' }); return; }
          w.close();
          var was = { lead: S.lead, pin: S.pin }, ev = { t: 'step', at: D.NOW, who: D.me, text: 'przekazała zadanie: ' + personName(S.lead) + ' → ' + personName(to) + ' z przypiętą notatką' + (back ? '; wraca ' + F.date(back) : '') };
          S.lead = to; T.who = to; S.pin = { from: D.me, to: to, at: D.NOW, text: note, back: back || null };
          ACT.push(ev); derive(); persist(); render();
          PJ.toast('Przekazano ' + K + ': ' + personName(to) + ' (powiadomienie i e-mail); notatka przypięta na górze', { icon: 'forward', undo: function () { S.lead = was.lead; T.who = was.lead; S.pin = was.pin; ACT.splice(ACT.indexOf(ev), 1); derive(); persist(); render(); } });
        });
      } });
    return w;
  }
  function stopWindow() {
    var w = PJ.window({ title: 'Nie będzie realizowane · ' + K + '', icon: 'x-circle', size: 'sm',
      body: (TICKETS.length ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Zadanie rozwiązuje zgłoszenia: ' + TKEYS + '</div><div class="pj-box-text">Zgłoszenia zostaną bez poprawki; Koordynator zgłoszeń dostanie powiadomienie, a zegary SLA liczą dalej.</div></div>' : '') +
        '<div class="pj-form" style="margin-top:12px;grid-template-columns:1fr"><label>Powód (zapisany w zadaniu i w historii)</label><textarea class="textarea" name="reason" rows="3" autofocus placeholder="Dlaczego zadanie nie będzie realizowane?"></textarea></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-stop-ok>' + icon('x-circle') + 'Zamknij z powodem</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-stop-ok]').addEventListener('click', function () {
          var r = bd.querySelector('[name="reason"]').value.trim();
          if (!r) { bd.querySelector('[name="reason"]').focus(); PJ.toast('Podaj powód', { tone: 'warn' }); return; }
          w.close();
          var ev = { t: 'step', at: D.NOW, who: D.me, text: 'zamknęła zadanie: nie będzie realizowane (' + r + ')' };
          S.stop = { reason: r, at: D.NOW, by: D.me }; ACT.push(ev); render();
          PJ.toast('Zadanie zamknięte z zapisanym powodem', { undo: function () { S.stop = null; ACT.splice(ACT.indexOf(ev), 1); render(); } });
        });
      } });
    return w;
  }
  function resume() { var was = S.stop; S.stop = null; render(); PJ.toast('Wznowiono ' + K + ' w kroku ' + STEP, { icon: 'restore', undo: function () { S.stop = was; render(); } }); }
  function archive() { S.archived = { at: D.NOW, by: D.me }; render(); PJ.toast('Zarchiwizowano ' + K + '', { icon: 'archive', undo: function () { S.archived = null; render(); } }); }
  function unarchive() { var was = S.archived; S.archived = null; render(); PJ.toast('Przywrócono ' + K + ' z archiwum', { icon: 'restore', undo: function () { S.archived = was; render(); } }); }
  function archiveWindow() {
    var w = PJ.impactWindow({ title: 'Archiwizować ' + K + '?', windowIcon: 'archive', icon: T.type === 'bug' ? 'bug' : 'board', name: K + ' · ' + T.title, kicker: KICK + ' · ' + esc(personName(S.lead)),
      goneTitle: 'Zniknie z widoków', goneIcon: 'eye-off',
      gone: [['board', 'Karta znika z tablicy, listy i backlogu', 'wróci po filtrze „Zarchiwizowane”'], ['workflow', 'Procedura „' + (PROC ? PROC.name : '') + '” wstrzymana w kroku ' + STEP, 'bez przypomnień i eskalacji terminu']],
      stays: [['history', 'Opis, testy, komentarze, załączniki i historia', 'tylko do odczytu, do przywrócenia']].concat(T.branch ? [['git-branch', 'Gałąź i żądania scalenia u dostawcy git', 'u dostawcy git nic się nie zmienia']] : [], TICKETS.length ? [['briefcase', 'Powiązanie ze zgłoszeniami ' + TKEYS, 'zgłoszenia zostają otwarte w pulpicie SLA']] : []),
      extra: RICH ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'EC-118 jest zagrożone</div><div class="pj-box-text">Archiwizacja zadania nie zatrzymuje zegara SLA klienta. Gdy pracy nie da się dokończyć, przekaż zadanie albo zamknij je jako „nie będzie realizowane” z powodem.</div></div>' : '',
      undo: 'Archiwizację cofniesz w toaście albo przyciskiem „Przywróć” w zadaniu. Nic nie jest usuwane.', confirm: 'Archiwizuj', confirmIcon: 'archive', confirmTone: 'primary', onConfirm: archive });
    return w;
  }
  function deleteWindow() {
    var blocks = (T.branch ? ['Historia git: gałąź ' + T.branch + (RICH ? ', !481 (otwarte), !476 (scalone)' : '') + '. Commity i żądania scalenia odwołują się do klucza ' + K + '.'] : []).concat(TICKETS.length ? ['Powiązane zgłoszenia klientów: ' + TKEYS + '. Zadanie jest częścią dowodu SLA.'] : []);
    var w = PJ.impactWindow({ title: 'Usunąć ' + K + '?', icon: T.type === 'bug' ? 'bug' : 'board', name: K + ' · ' + T.title, kicker: KICK + ' · ' + esc(personName(S.lead)),
      blocks: blocks,
      blockTitle: 'Usunięcie zablokowane', blockTip: 'Zadanie z historią git albo powiązanym zgłoszeniem klienta można tylko zarchiwizować', goneTitle: blocks.length ? 'Co by zniknęło' : 'Co zniknie',
      gone: [['board', 'Zadanie ' + K + ' z opisem, polami i relacjami', 'zniknie z tablicy, listy i wyszukiwania'], ['flask', CASES.length + ' ' + PJ.plural(CASES.length, 'przypadek testowy', 'przypadki testowe', 'przypadków testowych') + ' z wynikami', 'razem z zadaniem'], ['message', 'Komentarze i historia kroków', 'razem z zadaniem'], ['paperclip', ATT.length + ' ' + PJ.plural(ATT.length, 'załącznik', 'załączniki', 'załączników'), 'oryginał zostaje, gdy ten sam plik (SHA-256) ma inne zadanie']],
      stays: [['hash', 'Klucz ' + K + ' nie wraca do puli', 'następne zadanie dostanie nowy numer'], ['audit', 'Wpis w dzienniku audytu', 'kto i kiedy usunął zadanie']],
      undo: blocks.length ? 'Archiwizacja ukrywa zadanie ze wszystkich widoków i zachowuje dowody. Cofniesz ją w toaście albo przyciskiem „Przywróć”.' : 'Zadanie trafia do kosza projektu na 30 dni; stamtąd je przywrócisz.', confirm: 'Przenieś do kosza', alt: { label: 'Archiwizuj zamiast tego', icon: 'archive', run: archive },
      onConfirm: function () { D.removeTask(K); location.href = 'p05-zadania.html' + (T.project === 'nextapp' ? '' : '?projekt=' + T.project); } });
    return w;
  }

  // =============================================================================
  // Actions
  // =============================================================================
  body.addEventListener('click', function (e) {
    var rb = e.target.closest && e.target.closest('[data-p06-rel-add], [data-p06-rel-del]');
    if (rb) {
      if (rb.hasAttribute('data-p06-rel-add')) { relWindow(); return; }
      var i = +rb.getAttribute('data-p06-rel-del'), r = RELS[i]; RELS.splice(i, 1); relRepaint();
      PJ.toast('Usunięto relację z ' + r[1], { undo: function () { RELS.splice(i, 0, r); relRepaint(); } }); return;
    }
    var t = e.target, n;
    if (testClick(t)) return;
    if ((n = t.closest('[data-box-toggle]'))) {
      var id = n.getAttribute('data-box-toggle'), box = n.closest('.p06-box'), isOpen = box.getAttribute('data-open') !== 'true';
      box.setAttribute('data-open', String(isOpen)); n.setAttribute('aria-expanded', String(isOpen));
      open[id] = isOpen; PJ.ui.set('sections6', open);
      return;
    }
    if ((n = t.closest('[data-act-filter]'))) {
      actFilter = n.getAttribute('data-act-filter'); PJ.ui.set('actFilter', actFilter);
      n.parentNode.querySelectorAll('button').forEach(function (b) { b.classList.toggle('active', b === n); });
      refreshActs();
      return;
    }
    if ((n = t.closest('[data-up-act]'))) { ups.act(n.closest('[data-up]').getAttribute('data-up'), n.getAttribute('data-up-act')); return; }
    if ((n = t.closest('[data-mpick]'))) { pick(n.getAttribute('data-mpick')); return; }
    if ((n = t.closest('[data-unment]'))) { var at = ments.indexOf(n.getAttribute('data-unment')); if (at >= 0) ments.splice(at, 1); paintMents(); return; }
    if ((n = t.closest('[data-att-open]'))) { previewAtt(attOf(n.getAttribute('data-att-open'))); return; }
    if ((n = t.closest('[data-att-dl]'))) { download(attOf(n.getAttribute('data-att-dl'))); return; }
    if ((n = t.closest('[data-att-rm]'))) {
      var a = attOf(n.getAttribute('data-att-rm')), ai = ATT.indexOf(a);
      ATT.splice(ai, 1); refreshGallery();
      PJ.toast('Usunięto załącznik ' + a.name, { undo: function () { ATT.splice(ai, 0, a); refreshGallery(); } });
      return;
    }
    if ((n = t.closest('[data-desc]'))) {
      var d = n.getAttribute('data-desc');
      if (d === 'edit') { S.editing = true; render(); var ta = body.querySelector('.p06-desc-ta'); ta.focus(); }
      else if (d === 'tpl') { S.desc = templateDesc(false); S.editing = true; render(); body.querySelector('.p06-desc-ta').focus(); }
      else if (d === 'cancel') { S.editing = false; render(); }
      else if (d === 'save') {
        var v = body.querySelector('.p06-desc-ta').value.trim(), was = S.desc;
        S.desc = v; S.editing = false; T.desc = v; D.saveTask(T); render();
        PJ.toast('Opis zapisany', { undo: function () { S.desc = was; T.desc = was; D.saveTask(T); render(); } });
      }
      return;
    }
    if ((n = t.closest('[data-desc-mode]'))) {
      var prev = n.getAttribute('data-desc-mode') === 'preview', wrap = n.closest('.p06-desc-edit');
      wrap.querySelectorAll('[data-desc-mode]').forEach(function (b) { var on = b === n; b.classList.toggle('active', on); b.setAttribute('aria-pressed', String(on)); });
      var pv = wrap.querySelector('.p06-desc-prev'), tx = wrap.querySelector('.p06-desc-ta');
      pv.innerHTML = md(tx.value) || '<p class="pj-muted">Opis jest pusty.</p>'; pv.hidden = !prev; tx.hidden = prev;
      return;
    }
    if (t.closest('[data-p06-unpin]')) { var p = S.pin; S.pin = null; render(); PJ.toast('Notatka przekazania odpięta; zostaje w aktywności', { undo: function () { S.pin = p; render(); } }); return; }
    if (t.closest('[data-p06-handover]')) { handoverWindow(); return; }
    if (t.closest('[data-p06-resume]')) { resume(); return; }
    if ((n = t.closest('[data-p06-step]'))) { stepWindow(n.getAttribute('data-p06-step')); return; }
    if (t.closest('[data-p06-start]')) { startWork(); return; }
    if (t.closest('[data-p06-link-ticket]')) { linkTicketWindow(); return; }
    if (t.closest('[data-p06-retest]')) { stepWindow('next', { to: 'testy' }); return; }
    if ((n = t.closest('[data-fail-case]'))) { openCase[n.getAttribute('data-fail-case')] = true; refreshTests(); var cb = body.querySelector('[data-case="' + n.getAttribute('data-fail-case') + '"]'); if (cb) cb.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' }); return; }
    if (t.closest('[data-p06-pick]')) {
      var drop = body.querySelector('[data-p06="drop"]');
      drop.classList.add('is-picking'); drop.querySelector('span').textContent = 'Wybierz pliki w oknie systemowym…';
      body.querySelector('[data-p06="file"]').click();
      return;
    }
    if (t.closest('[data-p06-paste]')) { ups.readClipboard(); return; }
    if (t.closest('[data-p06-send]')) { sendComment(); return; }
    if (t.closest('[data-p06-hotfix]')) { hotfixWindow(); return; }
    if (t.closest('[data-p06-propose]')) { proposeWindow(); return; }
    if (t.closest('[data-p06-backport]')) {
      backport23 = true; var bp = body.querySelector('[data-p06="bp"]'); bp.innerHTML = backportHtml();
      PJ.toast('Utworzono podzadanie NA-231/2.3: backport do release/2.3 (Paweł Szymański, zastępca Import OPC)', { undo: function () { backport23 = false; bp.innerHTML = backportHtml(); } });
      return;
    }
    if (t.closest('[data-p06-ping]')) { PJ.toast('Przypomnienie o review MR !481 wysłane do Marka Nowaka', { undo: function () {} }); return; }
    if (t.closest('[data-p06-log]')) { logWindow(); }
  });
  body.addEventListener('change', function (e) {
    if (!e.target.matches('[data-p06="file"]')) return;
    ups.addFiles(e.target.files); e.target.value = '';
    var drop = body.querySelector('[data-p06="drop"]');
    drop.classList.remove('is-picking'); drop.querySelector('span').textContent = 'Upuść kolejne pliki albo wklej zrzut ekranu.';
  });
  body.addEventListener('dragover', function (e) { var d = e.target.closest && e.target.closest('[data-p06="drop"]'); if (d) { e.preventDefault(); d.classList.add('is-over'); } });
  body.addEventListener('dragleave', function (e) { var d = e.target.closest && e.target.closest('[data-p06="drop"]'); if (d) d.classList.remove('is-over'); });
  body.addEventListener('drop', function (e) { var d = e.target.closest && e.target.closest('[data-p06="drop"]'); if (!d) return; e.preventDefault(); d.classList.remove('is-over'); ups.addFiles(e.dataTransfer.files); });
  // an image pasted anywhere in the task becomes an attachment; text keeps its normal paste
  doc.addEventListener('paste', function (e) { if (locked() || doc.querySelector('.window-backdrop:not([hidden])')) return; if (ups && ups.pasteImages(e.clipboardData && e.clipboardData.items)) e.preventDefault(); });
  body.addEventListener('input', function (e) { if (e.target.matches('[data-p06="composer"]')) onType(); });
  body.addEventListener('keydown', function (e) {
    if (!e.target.matches('[data-p06="composer"]')) return;
    if (pop.open && pop.list.length) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); pop.sel = (pop.sel + (e.key === 'ArrowDown' ? 1 : -1) + pop.list.length) % pop.list.length; paintPop(); return; }
      if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); pick(pop.list[pop.sel].id); return; }
    }
    if (pop.open && e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closePop(); return; }
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); sendComment(); }
  });
  body.addEventListener('focusout', function (e) { if (e.target.matches('[data-p06="composer"]')) setTimeout(function () { if (!body.contains(doc.activeElement) || !doc.activeElement.closest('.p06-comp-main')) closePop(); }, 150); });
  doc.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    if (e.target.closest('[data-p06-diagram]')) openDiagram();
    else if (e.target.closest('[data-p06-link]')) copyTaskLink();
    else if (e.target.closest('[data-p06-restore]')) unarchive();
    else if (bar.contains(e.target) && e.target.closest('[data-p06-step]')) stepWindow(e.target.closest('[data-p06-step]').getAttribute('data-p06-step'));
    else if (e.target.closest('[data-p06-comment]')) { var c = composer(); var box = c.closest('.p06-composer'); box.classList.remove('is-focus'); void box.offsetWidth; box.classList.add('is-focus'); c.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' }); c.focus({ preventScroll: true }); }
  });
  function hotfixWindow() {
    var w = PJ.window({ title: 'Wydanie poprawki 2.4.3-hotfix.1 dla Energetyki', icon: 'rocket', body:
      '<div class="pj-form"><label>Linia</label><span>2.4 · na bazie 2.4.3 (tag <span class="pj-key">v2.4.3</span>, gałąź <span class="pj-key">hotfix/2.4.3-hotfix.1</span>)</span>' +
      '<label>Zawartość</label><span><button class="pj-key" type="button" data-open-tab="task:' + K + '">' + K + '</button> z MR !481 (cherry-pick po review)</span>' +
      '<label>Odbiorca</label><span>Energetyka Centrum S.A. · produkcja 2.4.3 (tylko ta instalacja)</span>' +
      '<label>Termin</label><select class="select" name="date"><option value="2026-12-04">04.12 (piątek)</option><option value="2026-12-07" selected>07.12 (poniedziałek)</option></select>' +
      '<span class="pj-form-hint">Termin rozwiązania EC-118: 08.12 08:50. Okno serwisowe klienta: pn 06:00-08:00.</span>' +
      '<label>Bramki</label><span>regresja importu OPC (18 przypadków), bezpieczeństwo linii 2.4 (bez High bez decyzji), changelog, zatwierdzenie RM</span>' +
      '<label>Zatwierdza</label><span>' + PJ.who('kd', { size: 'sm' }) + ' <span class="pj-muted">Release Manager, inna osoba niż autor</span></span></div>' +
      '<p style="margin-top:12px;font-size:12px">Po wydaniu 2.4.4 (10.12) Energetyka wraca na zwykłą linię łatkową; 2.4.3-hotfix.1 nie trafia do innych klientów.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-hotfix-ok>' + icon('rocket') + 'Utwórz i wyślij do zatwierdzenia</button>',
      onOpen: function (bd) { bd.querySelector('[data-hotfix-ok]').addEventListener('click', function () {
        var date = bd.querySelector('[name="date"]').value; w.close();
        hotfix = { v: '2.4.3-hotfix.1', date: date }; refreshHint();
        PJ.toast('Utworzono wydanie 2.4.3-hotfix.1 (' + F.date(date) + ') i wysłano do zatwierdzenia: Karolina Dąbrowska', { undo: function () { hotfix = null; refreshHint(); } });
      }); } });
  }
  function proposeWindow() {
    var c = D.client('energetyka');
    var text = 'Dzień dobry,\n\npoprawka błędu importu dużych arkuszy OPC (EC-118) jest gotowa i przechodzi review. Wejdzie do wydania 2.4.4 planowanego na 10.12. Proponujemy przesunięcie terminu rozwiązania na 10.12 12:00; do tego czasu obowiązuje obejście (import w paczkach po 50 tys. wierszy).\n\nProsimy o potwierdzenie.\n\nAnna Kowalska\nSolutio sp. z o.o.';
    var w = PJ.window({ title: 'Nowy termin rozwiązania EC-118', icon: 'mail', body:
      '<div class="pj-form"><label>Do</label><span>' + esc(c.contacts[0].name) + ' <span class="pj-muted">' + esc(c.contacts[0].email) + '</span></span><label>DW</label><span>' + esc(c.contacts[1].name) + ' <span class="pj-muted">kontakt eskalacyjny</span></span>' +
      '<label>Temat</label><input class="input" name="subj" value="EC-118: propozycja terminu rozwiązania"><label>Nowy termin</label><select class="select" name="date"><option value="10.12 12:00" selected>10.12 12:00 (z 2.4.4)</option><option value="09.12 12:00">09.12 12:00 (z wydaniem poprawki)</option></select>' +
      '<label>Treść</label><textarea class="textarea" name="body" rows="9">' + esc(text) + '</textarea></div>' +
      '<div class="pj-box" style="margin-top:12px"><div class="pj-box-title">' + icon('info') + 'Zegar SLA</div><div class="pj-box-text">Propozycja nie zatrzymuje zegara. Gdy klient zaakceptuje, nowy termin zapisze się w EC-118 i trafi do raportu SLA za grudzień jako zmiana uzgodniona z klientem.</div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-propose-ok>' + icon('send') + 'Wyślij e-mail</button>',
      onOpen: function (bd) { bd.querySelector('[data-propose-ok]').addEventListener('click', function () {
        var d = bd.querySelector('[name="date"]').value; w.close();
        proposal = d; refreshHint();
        PJ.toast('E-mail z propozycją terminu ' + d + ' wysłany do Tomasza Grabowskiego', { undo: function () { proposal = null; refreshHint(); } });
      }); } });
  }
  function logWindow() {
    var w = PJ.window({ title: 'Zaloguj czas · ' + K, icon: 'timer', size: 'sm', body: '<div class="pj-form"><label for="p06-lm">Czas</label><select class="select" id="p06-lm" name="m"><option value="15">15 min</option><option value="30">30 min</option><option value="60" selected>1 h</option><option value="120">2 h</option><option value="240">4 h</option><option value="480">8 h</option></select><label for="p06-lw">Osoba</label><select class="select" id="p06-lw" name="who">' + D.people.map(function (x) { return '<option value="' + x.id + '"' + (x.id === (T.who || D.me) ? ' selected' : '') + '>' + esc(x.name) + '</option>'; }).join('') + '</select><label>Krok</label><span>' + esc(STEP) + '</span><label for="p06-ld">Opis</label><input class="input" id="p06-ld" name="d" placeholder="Co zrobiono?"><span class="pj-form-hint">Wpis liczy się do czasu tego zadania i trafia do tygodnia tej osoby w <a class="pj-link" href="p24-czas.html">Czasie</a> (dzień: dziś).</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-log-ok>' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) { bd.querySelector('[data-log-ok]').addEventListener('click', function () {
        var m = +bd.querySelector('[name="m"]').value, e = { task: K, who: bd.querySelector('[name="who"]').value, min: m, step: T.step, desc: bd.querySelector('[name="d"]').value.trim(), at: D.NOW };
        w.close(); LOG.push(e); D.logTime(e); render();
        PJ.toast('Zalogowano ' + F.dur(m) + ' w ' + K + ' dla ' + personName(e.who), { undo: function () { LOG.splice(LOG.indexOf(e), 1); D.unlogTime(e); render(); } });
      }); } });
  }

  // =============================================================================
  // Procedure diagram: the shared window of PJ.procDiagram (pan, zoom, legend)
  // =============================================================================
  function openDiagram() { PJ.procDiagram(T.proc, T.step, { due: T.due }); }

  // =============================================================================
  // What the card keeps: cases with results, attachments, activity, the step log, relations, linked tickets and logged time.
  // A created task stores them in its own record (D.saveTask); a sample task keeps them beside the card (PJ.ui) and gives the
  // board only the fields it shows (step, assignee, description). Written only when something differs from the starting state.
  // =============================================================================
  var LOG = D.timeLog().filter(function (x) { return x.task === K; });
  var BASE = null;
  function snapshot() {
    return { cases: CASES, att: ATT.map(function (a) { var c = {}; Object.keys(a).forEach(function (k) { if (k !== 'thumb') c[k] = a[k]; }); return c; }), act: ACT, log: STEP_LOG, relz: RELS, resolves: T.resolves || [], prio: T.prio || null, branch: T.branch || null };
  }
  function restore() {
    var s = T.added ? (T.cases || T.act || T.log ? T : null) : PJ.ui.get('card:' + K, null);
    if (s) {
      if (s.cases) CASES = s.cases;
      if (s.att && (T.added ? T.att : true)) ATT = s.att;
      if (s.act) ACT = s.act;
      if (s.log) { STEP_LOG = s.log; GEN_LOG = RICH ? null : s.log; STEP_SINCE = STEP_LOG[STEP_LOG.length - 1][1]; }
      if (s.relz) RELS = s.relz;
      if (!T.added) { if (s.resolves) T.resolves = s.resolves; if (s.prio) T.prio = s.prio; if (s.branch) T.branch = s.branch; }
    }
    loadTickets(); derive();
    BASE = JSON.stringify(snapshot());
  }
  function persist() {
    var snap = snapshot();
    if (JSON.stringify(snap) === BASE && !T.added) return;
    if (T.added) { T.cases = snap.cases; T.att = snap.att; T.act = snap.act; T.log = snap.log; T.rels = (T.rels || []).filter(function (r) { return r.kind === 'resolves'; }).concat(RELS.map(function (r) { return { kind: r[0] === 'duplikat' ? 'duplicate' : 'related', target: r[1] }; })); T.resolves = snap.resolves; }
    else PJ.ui.set('card:' + K, snap);
    D.saveTask(T);
  }

  // =============================================================================
  // Moving the task through its procedure: one form for "dalej" and "cofnij" (and for starting work, which also names the branch)
  // =============================================================================
  function stepIdx(id) { return STEPS.map(function (x) { return x.id; }).indexOf(id); }
  // the step the developer works in: the closest earlier step of category "doing" (the way back of a failed test)
  function devStep() {
    for (var i = STEP_AT - 1; i >= 0; i--) if (STEPS[i].cat === 'doing') return STEPS[i];
    return STEP_AT > 0 ? STEPS[STEP_AT - 1] : null;
  }
  function lastWho(stepId) { for (var i = STEP_LOG.length - 1; i >= 0; i--) if (STEP_LOG[i][0] === stepId && STEP_LOG[i][3]) return STEP_LOG[i][3]; return null; }
  function branchName() { return T.branch || K + '-' + T.title.toLowerCase().replace(/ł/g, 'l').normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 32); }
  // applies the move; the undo returns the task, its log and the activity to how they were
  function moveStep(to, who, note, o) {
    o = o || {};
    var was = { step: T.step, who: T.who, stepNote: T.stepNote, branch: T.branch, log: JSON.stringify(STEP_LOG), lead: S.lead, since: STEP_SINCE }, added = [];
    var from = STEP, label = PJ.stepLabel(T.proc, to), back = stepIdx(to) < STEP_AT;
    if (STEP_LOG.length) STEP_LOG[STEP_LOG.length - 1][2] = D.NOW;
    STEP_LOG.push([to, D.NOW, null, who || null]);
    T.step = to; T.who = who || null; T.stepNote = note ? note.split('\n')[0].slice(0, 90) : null; S.lead = T.who; STEP_SINCE = D.NOW;
    if (o.branch) { T.branch = o.branch; added.push({ t: 'git', at: D.NOW, who: D.me, text: 'utworzył gałąź', code: o.branch }); }
    added.push({ t: 'step', at: D.NOW, who: D.me, text: 'krok: ' + from + ' → ' + label + (back ? ' (cofnięte)' : '') + (who ? '; prowadzi ' + personName(who) : '') + (o.why ? ' · ' + o.why : '') });
    if (note) added.push({ t: 'comment', id: 'c-' + (commentSeq++), at: D.NOW, who: D.me, text: note, mentions: who && who !== D.me ? [who] : [] });
    added.forEach(function (a) { ACT.push(a); });
    derive(); persist(); render();
    var undo = function () {
      T.step = was.step; T.who = was.who; T.stepNote = was.stepNote; T.branch = was.branch; STEP_LOG.length = 0; JSON.parse(was.log).forEach(function (r) { STEP_LOG.push(r); }); S.lead = was.lead; STEP_SINCE = was.since;
      added.forEach(function (a) { var i = ACT.indexOf(a); if (i >= 0) ACT.splice(i, 1); });
      derive(); persist(); render();
    };
    if (!o.silent) PJ.toast(K + ': ' + from + ' → ' + label + (who ? ' · ' + personName(who) : '') + '; tablica i nagłówek pokazują nowy krok', { icon: 'workflow', undo: undo });
    return undo;
  }
  function stepWindow(dir, o) {
    o = o || {};
    var nextI = Math.min(STEPS.length - 1, STEP_AT + 1), dev = devStep(), defI = o.to ? stepIdx(o.to) : dir === 'back' ? (dev ? stepIdx(dev.id) : Math.max(0, STEP_AT - 1)) : nextI;
    if (defI === STEP_AT) return null;
    var w = PJ.window({ title: (dir === 'back' ? 'Cofnij ' : o.start ? 'Zacznij pracę nad ' : 'Przenieś ') + K, icon: dir === 'back' ? 'undo' : 'workflow',
      body: '<div class="pj-form"><label>Procedura</label><span><a class="pj-link" href="p13-procedury.html">' + esc(PROC.name) + ' ' + esc(PROC.version) + '</a></span><label>Z kroku</label><span>' + esc(STEP) + (STEP_WHO ? ' <span class="pj-muted">· ' + esc(personName(STEP_WHO)) + '</span>' : '') + '</span>' +
        '<label for="p06-st-to">Do kroku</label><select class="select" id="p06-st-to" name="to">' + STEPS.map(function (s, i) { return i === STEP_AT ? '' : '<option value="' + s.id + '"' + (i === defI ? ' selected' : '') + '>' + esc(s.label) + (i < STEP_AT ? ' (wstecz)' : '') + '</option>'; }).join('') + '</select>' +
        '<label for="p06-st-who">Osoba w kroku</label><select class="select" id="p06-st-who" name="who"></select><span class="pj-form-hint" data-st="rule"></span>' +
        (o.start ? '<label>Gałąź</label><span><span class="pj-key">' + esc(branchName()) + '</span> <span class="pj-muted">powstanie w repozytorium; pierwszy commit potwierdza krok</span></span>' : '') +
        '<label for="p06-st-note" data-st="notel">Notatka</label><textarea class="textarea" id="p06-st-note" name="note" rows="4" placeholder="' + (dir === 'back' ? 'Dlaczego wraca i co trzeba poprawić' : 'Co przekazujesz dalej (opcjonalnie)') + '"></textarea></div>' +
        '<div class="pj-box p06-ho-fx"><div class="pj-box-title">' + icon('info') + 'Co się zmieni</div><ul class="p06-ho-list"><li data-st="fx">Krok w nagłówku karty, w procedurze i na tablicy zadań (P05).</li><li>Osoba w kroku dostaje powiadomienie w Skrzynce; notatka trafia do aktywności jako komentarz.</li></ul></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-st="ok">' + icon('check') + (dir === 'back' ? 'Cofnij zadanie' : 'Przenieś') + '</button>',
      onOpen: function (bd) {
        var to = bd.querySelector('[name="to"]'), who = bd.querySelector('[name="who"]'), note = bd.querySelector('[name="note"]');
        function sync() {
          var st = STEPS[stepIdx(to.value)], r = PJ.stepRule(PROC.id, st.id, T.project), done = st.cat === 'done', pref = o.who || (stepIdx(st.id) < STEP_AT ? lastWho(st.id) : null) || (r.people[0] || {}).id || '';
          var ids = r.people.map(function (p) { return p.id; }), rest = D.people.filter(function (p) { return ids.indexOf(p.id) < 0 && p.kind === 'person' && p.functions.indexOf('Handlowiec') < 0; });
          who.innerHTML = '<option value="">' + (done ? 'bez osoby (krok końcowy)' : 'wybierz osobę') + '</option>' + r.people.map(function (p) { return '<option value="' + p.id + '"' + (p.id === pref ? ' selected' : '') + '>' + esc(p.name) + ' · ' + p.load + '% obciążenia</option>'; }).join('') + (rest.length ? '<optgroup label="Inne osoby">' + rest.map(function (p) { return '<option value="' + p.id + '"' + (p.id === pref ? ' selected' : '') + '>' + esc(p.name) + ' · ' + esc(p.fn) + '</option>'; }).join('') + '</optgroup>' : '');
          bd.querySelector('[data-st="rule"]').textContent = 'Reguła kroku „' + st.label + '”: ' + r.text + (r.people.length ? '' : ' - w projekcie nikt nie ma funkcji ' + r.fn + ', wybierz z pozostałych') + '. Zmienisz ją w Procedurach.';
          bd.querySelector('[data-st="notel"]').textContent = stepIdx(st.id) < STEP_AT ? 'Powód cofnięcia (wymagany)' : 'Notatka';
        }
        to.addEventListener('change', sync); sync();
        bd.querySelector('[data-st="ok"]').addEventListener('click', function () {
          var st = STEPS[stepIdx(to.value)], goesBack = stepIdx(st.id) < STEP_AT, n = note.value.trim();
          if (goesBack && !n) { note.focus(); PJ.toast('Napisz, dlaczego zadanie wraca', { tone: 'warn' }); return; }
          if (st.cat !== 'done' && !who.value) { who.focus(); PJ.toast('Wybierz osobę, która prowadzi krok „' + st.label + '”', { tone: 'warn' }); return; }
          w.close();
          moveStep(st.id, who.value || null, n, { branch: o.start && !T.branch ? branchName() : null });
        });
      } });
    return w;
  }
  function startWork() {
    var i = STEPS.map(function (s, k) { return k > STEP_AT && s.cat === 'doing' ? k : -1; }).filter(function (k) { return k >= 0; })[0];
    if (i === undefined) i = Math.min(STEPS.length - 1, STEP_AT + 1);
    stepWindow('next', { to: STEPS[i].id, start: true });
  }

  // =============================================================================
  // Linking a client ticket to the task (a bug takes the priority of the ticket) and logging time
  // =============================================================================
  function linkTicketWindow() {
    var cands = D.tickets.filter(function (t) { return TICKETS.indexOf(t) < 0; }).sort(function (a, b) { return (a.project === T.project ? 0 : 1) - (b.project === T.project ? 0 : 1) || a.p.localeCompare(b.p); });
    var w = PJ.window({ title: 'Powiąż zgłoszenie klienta z ' + K, icon: 'briefcase', size: 'sm',
      body: '<div class="pj-form" style="grid-template-columns:1fr"><label for="p06-lt">Zgłoszenie z pulpitu SLA</label><select class="select" id="p06-lt">' + cands.map(function (t) { return '<option value="' + t.key + '">' + t.key + ' · ' + t.p + ' · ' + esc(D.client(t.client).short) + ' · ' + esc(t.title) + '</option>'; }).join('') + '</select></div>' +
        '<div class="pj-box" style="margin-top:12px"><div class="pj-box-title">' + icon('info') + 'Co się stanie</div><div class="pj-box-text">Zadanie zacznie rozwiązywać zgłoszenie: termin i zegary SLA zgłoszenia pojawią się w tym zadaniu, a błąd dziedziczy najwyższy priorytet powiązanych zgłoszeń. Zgłoszenia rejestruje Koordynator zgłoszeń w <a class="pj-link" href="p15-sla.html">pulpicie SLA</a>.</div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-lt-ok>' + icon('link') + 'Powiąż</button>',
      onOpen: function (bd) { bd.querySelector('[data-lt-ok]').addEventListener('click', function () {
        var k = bd.querySelector('#p06-lt').value; if (!k) return; w.close();
        var was = { res: (T.resolves || []).slice(), prio: T.prio }, tk = D.ticket(k), ev = { t: 'step', at: D.NOW, who: D.me, text: 'powiązał zgłoszenie ' + k + ' (' + D.client(tk.client).short + ')', ref: 'ticket:' + k };
        T.resolves = (T.resolves || []).concat([k]); loadTickets();
        if (T.type === 'bug') T.prio = TICKETS.map(function (t) { return t.p; }).sort()[0];
        ACT.push(ev); persist(); render();
        PJ.toast(K + ' rozwiązuje teraz ' + k + (T.type === 'bug' ? '; priorytet ' + T.prio + ' z zgłoszenia' : ''), { icon: 'briefcase', undo: function () { T.resolves = was.res; T.prio = was.prio; loadTickets(); ACT.splice(ACT.indexOf(ev), 1); persist(); render(); } });
      }); } });
    return w;
  }

  // =============================================================================
  // Start
  // =============================================================================
  PJ.setHomeTab({ title: K });
  restore();
  render();
  ups = uploader({ storeKey: 'uploads', onDone: attachDone });
  var deep = sc.param('komentarz') || (sc.scene === 'komentarz' && RICH ? 'c-5' : null);
  if (sc.scene === 'diagram') openDiagram();
  else if (sc.scene === 'przekazanie') handoverWindow({ to: 'ps', note: 'Piotr ma dyżur SLA do piątku. Przejmij backport do **release/2.3** po scaleniu !481 i rundę 2 na test-2.4.4.\n\n- termin wewnętrzny 04.12\n- WM-42 (Wodociągi) ma termin 15.12; poprawka wejdzie do 2.3.10 (11.12)' });
  else if (sc.scene === 'testy' && CASES[3]) { openCase[CASES[3].id] = true; refreshTests(); body.querySelector('[data-p06="tests"]').scrollIntoView({ block: 'start' }); resultWindow(CASES[3], 'niezdany'); }
  else if (sc.scene === 'media' && RICH) { var m = body.querySelector('[data-p06="media"]'); if (m) m.scrollIntoView({ block: 'start' }); videoWindow(attOf('a2')); }
  if (deep) setTimeout(function () { focusComment(deep); }, 60);
})();
