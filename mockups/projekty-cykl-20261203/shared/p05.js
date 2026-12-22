// ===== File: p05.js - P05 Zadania: board, grouped list, backlog and Sprint 50, plus the task operations of the module =====
// Dragging a card ends its step; when the step has several outgoing flows (BPMN gateways) a popover asks which one to take,
// and every move ends with a toast offering "Cofnij". Scenes: tablica | lista | backlog (switchable in place) and the operations
// nowe (full "Nowe zadanie" window: type -> procedure with version, markdown description with preview, severity, priority,
// module, versions, parent or epic, relations, clipboard screenshot and resumable upload), usun (NA-231: deletion blocked by
// its git history and client tickets, archive instead through the shared impact window), przenies (NA-221 to Wdrożenie DCIM:
// the key gets an alias, the window lists the effects). Toolbar: freshness of the task index with its lag, task types of the
// project (link to P04), attachment storage (window). Filters: sprint, type, state, severity, "moje", archived; a project
// with subprojects switches the scope "Ten projekt / Z podprojektami".
// Every project shows ITS tasks and tickets (PJ_DATA tasksOf / ticketsOf). A project without sprints has no backlog planning.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var P = PJ.project(), HAS_SPRINTS = !!P.sprint, WITH_CHILDREN = P.children.length > 0;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var body = doc.querySelector('[data-p05="body"]');
  function q(name) { return doc.querySelector('[data-p05="' + name + '"]'); }

  // =============================================================================
  // Data of this screen: task types and their procedures (PJ_DATA.taskTypes), members (PJ_DATA.members), tasks (tasksOf)
  // =============================================================================
  var TYPE_PROC = D.taskTypes.proc;
  var TYPE_ICON = { feature: 'zap', bug: 'bug', tech: 'settings', security: 'shield', client: 'briefcase', epic: 'layers', task: 'check-square' };
  var TYPES_OF = D.taskTypes.byProjectType;
  var INTERNAL = D.people.map(function (p) { return p.id; });
  // members of each project (PJ_DATA.members, the same list as P02 and P04)
  var MEMBERS = {};
  // members whose membership expired (until before today) no longer see the project and lose nothing when a task moves
  Object.keys(D.members).forEach(function (pid) { MEMBERS[pid] = D.members[pid].filter(function (m) { return !(m[2] && m[2].until && m[2].until < D.NOW.slice(0, 10)); }).map(function (m) { return m[0]; }); });
  function procOf(type) { var id = TYPE_PROC[type]; return id ? D.proc(id) : null; }
  function typeIcon(t) { return TYPE_ICON[t] || 'file'; }
  // tasks known only to this screen (archived samples, a not pursued task, tasks created in this session)
  var LOCAL = {};
  function local(t) { t.kind = 'task'; t.project = t.project || P.id; t.local = true; LOCAL[t.key] = t; return t; }
  var EXTRA = P.id === 'nextapp' ? [
    local({ key: 'NA-208', type: 'feature', title: 'Tryb ciemny raportu PDF', who: 'tl', proc: 'rozwoj-funkcji', step: 'wymagania', sprint: 'Sprint 49', module: 'API raportów', created: '2026-11-16', points: 2,
      resolution: { reason: 'Poza zakresem 2.5: raporty PDF przechodzą na nowy silnik w NA-235 (zobowiązanie wobec Energetyki do 31.03.2027).', at: '2026-11-30T15:20', by: 'ak' } }),
    local({ key: 'NA-207', type: 'feature', title: 'Eksport raportu PDF przez wkhtmltopdf', who: null, proc: 'rozwoj-funkcji', step: 'wymagania', sprint: 'Backlog', module: 'API raportów', created: '2026-10-08',
      archived: { at: '2026-11-20T15:10', by: 'ak', note: 'zastąpione przez NA-235' } }),
    local({ key: 'NA-198', type: 'bug', sev: 'mało istotny', title: 'Podwójne powiadomienie o końcu importu', who: 'pz', proc: 'obsluga-bledu', step: 'do-zrobienia', sprint: 'Backlog', module: 'Import OPC', created: '2026-10-21',
      archived: { at: '2026-11-12T09:40', by: 'pz', note: 'nie występuje od 2.4.2' } })
  ] : [];
  var scopeAll = WITH_CHILDREN ? PJ.ui.get('scope', true) !== false : true;
  var TASKS, TICKETS;
  function loadData() { TASKS = D.tasksOf(P.id, scopeAll).concat(EXTRA, created); TICKETS = D.ticketsOf(P.id, scopeAll); }
  var created = [];
  loadData();

  // ----- board columns (step categories) and procedure steps -----
  var CATS = [{ id: 'todo', label: 'Do zrobienia' }, { id: 'doing', label: 'W toku', wip: 6 }, { id: 'review', label: 'Weryfikacja', wip: 5 }, { id: 'done', label: 'Gotowe' }];
  var CAT_LABEL = {};
  CATS.forEach(function (c) { CAT_LABEL[c.id] = c.label; });
  var STEP = {};
  D.procedures.forEach(function (p) { p.steps.forEach(function (s, i) { STEP[p.id + ':' + s.id] = { cat: s.cat, label: s.label, i: i }; }); });
  function stepOf(e) { return STEP[e.proc + ':' + e.step] || { cat: 'todo', label: e.step || 'Bez procedury', i: 0 }; }
  // a task closed as "nie będzie realizowane" sits in the Gotowe column
  function catOf(e) { return e.resolution ? 'done' : stepOf(e).cat; }
  function stateOf(e) { return e.resolution ? 'stop' : catOf(e); }
  function stepLabel(proc, id) { var s = STEP[proc + ':' + id]; return s ? s.label : id; }
  function isArchived(e) { return !!(e.__archived || (e.archived && !e.__restored)); }

  // steps with several outgoing flows (BPMN gateways): a drop asks which one to take
  var EXITS = {
    'obsluga-bledu:do-weryfikacji': [{ label: 'Potwierdzony', note: 'trafia do triage', to: 'triage' }, { label: 'Od razu do poprawki', note: 'waga oczywista, triage pominięty', to: 'do-zrobienia' }],
    'obsluga-bledu:code-review': [{ label: 'Review zatwierdzone', note: 'testy agenta i retest testera równolegle', to: 'testy' }, { label: 'Zmiany wymagane', note: 'wraca do autora, runda review +1', to: 'poprawka' }],
    'obsluga-bledu:testy': [{ label: 'Testy zdane, potrzebny backport', note: 'poprawka na starsze linie', to: 'backport' }, { label: 'Testy zdane, bez backportu', note: 'czeka na wydanie', to: 'wydanie' }, { label: 'Błąd wraca', note: 'retest niezdany', to: 'poprawka' }],
    'rozwoj-funkcji:do-zrobienia': [{ label: 'Implementacja bez projektu UI', note: 'zmiana bez nowego ekranu', to: 'implementacja' }, { label: 'Projekt UI', note: 'Designer projektuje ekran (uiNeeded)', to: 'projekt-ui' }, { label: 'Najpierw wymagania', note: 'analiza przed pracą', to: 'wymagania' }],
    'rozwoj-funkcji:wymagania': [{ label: 'Implementacja bez projektu UI', note: 'zmiana bez nowego ekranu', to: 'implementacja' }, { label: 'Projekt UI', note: 'Designer projektuje ekran (uiNeeded)', to: 'projekt-ui' }],
    'rozwoj-funkcji:code-review': [{ label: 'Review zatwierdzone', note: 'przechodzi do testów', to: 'testy' }, { label: 'Zmiany wymagane', note: 'wraca do implementacji', to: 'implementacja' }],
    'rozwoj-funkcji:testy': [{ label: 'Werdykty pozytywne', note: 'gotowe do wydania', to: 'gotowe' }, { label: 'Do poprawy', note: 'werdykt negatywny wraca do implementacji', to: 'implementacja' }],
    'zgloszenie-sla:diagnoza': [{ label: 'Obejście możliwe', note: 'zegar obejścia liczy dalej', to: 'obejscie' }, { label: 'Od razu rozwiązanie', note: 'bez obejścia', to: 'rozwiazanie' }]
  };
  var RISK_ORDER = { przekroczone: 0, zagrozone: 1, pauza: 2, ok: 3 };
  var STATUS_ORDER = { bad: 0, warn: 1, pause: 2, ok: 3, met: 4, na: 5 };

  // ----- view state -----
  var VIEWS = ['tablica', 'lista', 'backlog'];
  var OPS = { nowe: 'tablica', usun: 'lista', przenies: HAS_SPRINTS ? 'backlog' : 'lista' };
  var op = OPS[sc.scene] ? sc.scene : null;
  var view = op ? OPS[op] : VIEWS.indexOf(sc.scene) >= 0 ? sc.scene : 'tablica';
  if (view === 'backlog' && !HAS_SPRINTS) view = 'tablica';
  var filters = {}, query = '';
  var lanes = PJ.ui.get('lanes', { sla: true, tasks: true });
  var slaExpanded = PJ.ui.get('slaExpanded', {});
  var shownRef = null;
  PJ.on('ctx', function (v) { shownRef = v && v.ref ? v.ref : null; markActive(); });

  // =============================================================================
  // HTML helpers
  // =============================================================================
  // the clock of the nearest unmet target (a new ticket counts its reaction, not the resolution)
  function mainClock(t) { return t.clocks[t.nextClock] || t.clocks.resolve; }
  function worstTicketClock(task) {
    var best = null;
    (task.resolves || []).forEach(function (k) {
      var t = D.ticket(k);
      if (!t) return;
      var def = t.clocks.resolve, st = D.time.clock(def).status;
      if (!best || STATUS_ORDER[st] < STATUS_ORDER[best.st]) best = { def: def, st: st, key: k };
    });
    return best;
  }
  function dueHtml(due) {
    if (!due) return '';
    var days = Math.round((D.time.toMin(due.slice(0, 10)) - D.time.toMin(D.NOW.slice(0, 10))) / 1440);
    return '<span class="p05-due' + (days <= 1 ? ' is-soon' : '') + '" data-tip="Termin wewnętrzny kroku">' + icon('calendar') + F.date(due) + '</span>';
  }
  function mrChip(e) {
    if (!e.mr) return '';
    var m = D.mr(e.mr);
    if (!m) return '';
    return '<button class="p05-mr" type="button" data-open-tab="mr:' + m.id + '" data-tip="' + esc(m.num + ' · pipeline ' + (m.pipeline === 'failed' ? 'czerwony' : 'zielony') + ' · review ' + (D.person(m.review) || {}).name) + '">' + icon('git-pr') + esc(m.num) + '<i class="p05-dot is-' + (m.pipeline === 'failed' ? 'bad' : 'ok') + '"></i></button>';
  }
  function flagHtml(e) {
    if (isArchived(e)) return '<span class="st muted p05-flag">' + icon('archive') + 'zarchiwizowane</span>';
    if (e.resolution) return '<span class="st info p05-flag" data-tip-wide data-tip="' + esc('Nie będzie realizowane: ' + e.resolution.reason) + '">nie będzie realizowane</span>';
    if (e.__new) return '<span class="st info p05-flag">nowe</span>';
    return '';
  }
  function taskCard(e) {
    var s = stepOf(e), wc = worstTicketClock(e), arch = isArchived(e);
    var foot = wc ? '<span class="p05-card-clock" data-tip-wide data-tip="Najpilniejsze powiązane zgłoszenie: ' + esc(wc.key) + '">' + PJ.clock(wc.def) + '</span>' : dueHtml(e.due);
    return '<article class="pj-card p05-card' + (arch ? ' is-archived' : '') + '" data-t="' + e.type + '" data-ref="task:' + e.key + '" data-lane="tasks"' + (arch ? '' : ' draggable="true"') + ' tabindex="0" aria-label="' + esc(e.key + ' ' + e.title) + '">' +
      '<div class="pj-card-top">' + icon(typeIcon(e.type)) + '<span class="pj-key">' + esc(e.key) + '</span>' +
      (e.prio ? PJ.prio(e.prio) : e.sev ? '<span class="p05-sev">' + esc(e.sev) + '</span>' : '') + (e.conf ? '<span class="p05-conf" data-tip="Poufne: tylko funkcje z dostępem poufnym">' + icon('lock') + '</span>' : '') +
      '<span class="pj-spacer"></span><button class="pj-icon-btn is-sm p05-more" type="button" data-menu="p05-card" data-ref="task:' + e.key + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="pj-card-title">' + esc(e.title) + '</div>' +
      '<div class="p05-step">' + icon('workflow') + '<span>' + esc(s.label) + (e.stepNote ? '<span class="pj-muted"> · ' + esc(e.stepNote) + '</span>' : '') + '</span></div>' +
      (flagHtml(e) ? '<div class="p05-flags">' + flagHtml(e) + '</div>' : '') +
      '<div class="pj-card-foot">' + PJ.avatar(e.who, { size: 'sm' }) + (e.who ? '' : '<span class="pj-muted p05-small">przydzieli reguła kroku</span>') + mrChip(e) + '<span class="pj-spacer"></span>' + foot + '</div></article>';
  }
  function restText(hidden) {
    var by = {};
    hidden.forEach(function (t) { by[t.risk] = (by[t.risk] || 0) + 1; });
    var parts = [['ok', 'w terminie'], ['pauza', 'w pauzie'], ['zagrozone', 'zagrożone'], ['przekroczone', 'przekroczone']].filter(function (x) { return by[x[0]]; });
    return parts.length === 1 ? ' ' + parts[0][1] : ' (' + parts.map(function (x) { return by[x[0]] + ' ' + x[1]; }).join(', ') + ')';
  }
  function ticketCard(t) {
    var c = D.client(t.client);
    return '<article class="pj-card p05-card is-ticket" data-t="client" data-ref="ticket:' + t.key + '" data-lane="sla" draggable="true" tabindex="0" aria-label="' + esc(t.key + ' ' + t.title) + '">' +
      '<div class="pj-card-top">' + icon('briefcase') + '<span class="pj-key">' + esc(t.key) + '</span>' + PJ.prio(t.p) + '<span class="p05-client">' + esc(c.short) + '</span><span class="pj-spacer"></span>' +
      '<button class="pj-icon-btn is-sm p05-more" type="button" data-menu="p05-card" data-ref="ticket:' + t.key + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="pj-card-title">' + esc(t.title) + '</div>' +
      '<div class="pj-card-foot">' + PJ.avatar(t.who, { size: 'sm' }) + '<span class="pj-muted">' + esc(stepLabel(t.proc, t.step)) + '</span><span class="pj-spacer"></span>' + PJ.clock(mainClock(t)) + '</div></article>';
  }

  // =============================================================================
  // Filters: sprint, type, "moje", state, severity, who, module, archived
  // =============================================================================
  function taskMatches(e) {
    if (e.__gone || e.type === 'epic') return false;
    var arch = isArchived(e);
    if (filters.arch === 'only' ? !arch : (filters.arch !== 'with' && arch)) return false;
    if (filters.sprint && e.sprint !== filters.sprint) return false;
    if (filters.typ && e.type !== filters.typ) return false;
    if (filters.mine && e.who !== D.me) return false;
    if (filters.stan && stateOf(e) !== filters.stan) return false;
    if (filters.waga && e.sev !== filters.waga) return false;
    if (filters.kto && (filters.kto === 'none' ? e.who : e.who !== filters.kto)) return false;
    if (filters.modul && e.module !== filters.modul) return false;
    return textMatches(e.key + ' ' + e.title + ' ' + (e.module || ''));
  }
  function ticketMatches(t) {
    if (t.__gone || filters.waga || filters.arch === 'only') return false;
    if (filters.mine && t.who !== D.me) return false;
    if (filters.stan && (filters.stan === 'stop' || catOf(t) !== filters.stan)) return false;
    if (filters.kto && (filters.kto === 'none' ? t.who : t.who !== filters.kto)) return false;
    if (filters.typ && filters.typ !== 'client') return false;
    return textMatches(t.key + ' ' + t.title + ' ' + D.client(t.client).short);
  }
  function textMatches(s) { var qq = PJ.fold(query.trim()); return !qq || PJ.fold(s).indexOf(qq) >= 0; }
  var chips = null;
  function buildChips() {
    var host = q('chips'), fresh = host.cloneNode(false);
    host.replaceWith(fresh);
    var tasks = TASKS.filter(function (t) { return t.type !== 'epic' && !t.__gone; }), live = tasks.filter(function (t) { return !isArchived(t); });
    var cnt = function (fn) { return live.filter(fn).length; };
    var people = {}, mods = {}, types = {};
    live.forEach(function (t) { if (t.who) people[t.who] = (people[t.who] || 0) + 1; if (t.module) mods[t.module] = (mods[t.module] || 0) + 1; types[t.type] = 1; });
    var typeKeys = (TYPES_OF[P.type] || ['task']).filter(function (k) { return k !== 'epic' && types[k]; });
    var defs = [
      HAS_SPRINTS && { key: 'sprint', label: 'Sprint', icon: 'sprint', pinned: true, options: ['Sprint 49', 'Sprint 50', 'Backlog'].map(function (s) { return { v: s, label: s, count: cnt(function (t) { return t.sprint === s; }) }; }) },
      { key: 'typ', label: 'Typ', icon: 'layers', pinned: true, options: typeKeys.map(function (k) { return { v: k, label: D.typeLabel[k], count: cnt(function (t) { return t.type === k; }) }; }).concat(view === 'tablica' && TICKETS.length ? [{ v: 'client', label: 'Zgłoszenie klienta', count: TICKETS.length }] : []) },
      { key: 'mine', label: 'Moje', icon: 'user', options: [{ v: 'me', label: 'Przypisane do mnie (' + D.person(D.me).name + ')', count: cnt(function (t) { return t.who === D.me; }) }] },
      { key: 'stan', label: 'Stan', icon: 'workflow', options: CATS.map(function (c) { return { v: c.id, label: c.label, count: cnt(function (t) { return stateOf(t) === c.id; }) }; }).concat([{ v: 'stop', label: 'Nie będzie realizowane', count: cnt(function (t) { return !!t.resolution; }) }]) },
      { key: 'waga', label: 'Waga', icon: 'alert', options: ['krytyczny', 'istotny', 'mało istotny'].map(function (s) { return { v: s, label: s, count: cnt(function (t) { return t.sev === s; }) }; }) },
      { key: 'kto', label: 'Kto', icon: 'users', options: Object.keys(people).map(function (id) { return { v: id, label: D.person(id).name, count: people[id] }; }).concat([{ v: 'none', label: 'Nieprzypisane', count: cnt(function (t) { return !t.who; }) }]) },
      { key: 'modul', label: 'Moduł', icon: 'package', options: Object.keys(mods).map(function (m) { return { v: m, label: m, count: mods[m] }; }) },
      { key: 'arch', label: 'Zarchiwizowane', icon: 'archive', options: [{ v: 'with', label: 'Pokaż zarchiwizowane', count: tasks.filter(isArchived).length }, { v: 'only', label: 'Tylko zarchiwizowane', count: tasks.filter(isArchived).length }] }
    ];
    defs = defs.filter(Boolean);
    if (view === 'backlog') defs = defs.filter(function (d) { return d.key !== 'sprint'; });
    chips = PJ.filterChips(fresh, { name: 'zadania:' + view, value: view === 'tablica' && HAS_SPRINTS ? { sprint: P.sprint.name } : {}, defs: defs, onChange: function (v) { filters = v; render(); } });
    filters = chips.values();
  }
  q('search').addEventListener('input', function (e) { query = e.target.value; if (view === 'lista' && table) table.setSearch(query); else render(); });

  // =============================================================================
  // Board
  // =============================================================================
  function render() {
    if (view === 'tablica') renderBoard();
    else if (view === 'lista') renderList();
    else renderBacklog();
  }
  function renderBoard() {
    var tasks = TASKS.filter(taskMatches);
    var tickets = TICKETS.filter(ticketMatches);
    var byCat = function (list) { var m = { todo: [], doing: [], review: [], done: [] }; list.forEach(function (e) { m[catOf(e)].push(e); }); return m; };
    var tc = byCat(tasks), kc = byCat(tickets);
    var allTasks = byCat(TASKS.filter(function (t) { return t.type !== 'epic' && !t.__gone && !isArchived(t) && (!filters.sprint || t.sprint === filters.sprint); }));
    var sp = P.sprint, f = { atRisk: 0, breached: 0, paused: 0, ok: 0, open: TICKETS.length };
    TICKETS.forEach(function (t) { f[{ zagrozone: 'atRisk', przekroczone: 'breached', pauza: 'paused', ok: 'ok' }[t.risk]]++; });
    var bindOn = P.id === 'nextapp';
    var head = '<div class="p05-cols-head">' + CATS.map(function (c) {
      var n = allTasks[c.id].length, over = c.wip && n > c.wip, at = c.wip && n === c.wip;
      return '<div class="p05-col-head"><span class="p05-col-name">' + c.label + '</span><span class="pj-panel-count">' + n + '</span>' +
        (c.wip ? '<span class="p05-wip' + (over ? ' is-over' : at ? ' is-at' : '') + '" data-tip="Limit WIP kolumny: ' + c.wip + ' zadań">' + n + ' / ' + c.wip + '</span>' : '') + '</div>';
    }).join('') + '</div>';
    var slaOpen = lanes.sla !== false, tasksOpen = lanes.tasks !== false;
    var slaHead = '<header class="p05-lane-head"><button class="p05-lane-toggle" type="button" data-lane-toggle="sla" aria-expanded="' + slaOpen + '">' + icon('chevron-d') + icon('gauge') + '<b>Zgłoszenia klientów z SLA</b></button>' +
      '<span class="p05-lane-sum"><span class="st warn"><b' + (bindOn ? ' data-bind="sla.atRisk"' : '') + '>' + f.atRisk + '</b> zagrożone</span><span class="st bad"><b' + (bindOn ? ' data-bind="sla.breached"' : '') + '>' + f.breached + '</b> przekroczone</span>' +
      '<span class="st muted"><b' + (bindOn ? ' data-bind="sla.paused"' : '') + '>' + f.paused + '</b> w pauzie</span><span class="st ok"><b' + (bindOn ? ' data-bind="sla.ok"' : '') + '>' + f.ok + '</b> w terminie</span><span class="pj-muted">razem <b' + (bindOn ? ' data-bind="sla.open"' : '') + '>' + f.open + '</b></span></span>' +
      '<span class="pj-spacer"></span><a class="pj-link p05-lane-link" href="' + (P.type === 'produkt' ? 'p15-sla.html' : 'p15-sla.html?projekt=' + P.id) + '">Pulpit SLA' + icon('arrow-r', 'icon-sm') + '</a></header>';
    var slaBody = '<div class="p05-lane-grid">' + CATS.map(function (c) {
      var list = kc[c.id].slice().sort(function (a, b) { return RISK_ORDER[a.risk] - RISK_ORDER[b.risk] || (a.clocks.resolve.due || '').localeCompare(b.clocks.resolve.due || ''); });
      var open = !!slaExpanded[c.id], shown = open ? list : list.slice(0, 3), rest = list.length - shown.length;
      return '<div class="p05-cell" data-cell="sla:' + c.id + '" data-cat="' + c.id + '">' + shown.map(ticketCard).join('') +
        (rest > 0 ? '<button class="p05-more-cards" type="button" data-sla-more="' + c.id + '">+' + rest + ' ' + PJ.plural(rest, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń') + restText(list.slice(shown.length)) + '</button>' : open && list.length > 3 ? '<button class="p05-more-cards" type="button" data-sla-more="' + c.id + '">Zwiń</button>' : '') +
        (!list.length ? '<div class="p05-empty-cell">-</div>' : '') + '</div>';
    }).join('') + '</div>';
    var laneTitle = filters.sprint || (WITH_CHILDREN ? (scopeAll ? 'Zadania z podprojektami' : 'Zadania tego projektu') : P.id === 'wd' ? 'Zadania wdrożenia' : P.method === 'Kanban' ? 'Tablica Kanban' : 'Wszystkie zadania');
    var taskHead = '<header class="p05-lane-head"><button class="p05-lane-toggle" type="button" data-lane-toggle="tasks" aria-expanded="' + tasksOpen + '">' + icon('chevron-d') + icon('board') + '<b>' + esc(laneTitle) + '</b></button>' +
      (HAS_SPRINTS && filters.sprint === sp.name ? '<span class="pj-muted">' + F.date(sp.from) + '-' + F.date(sp.to) + ' · dzień <b data-bind="sprint.day">' + sp.day + '</b> z <span data-bind="sprint.days">' + sp.days + '</span></span><span class="pj-progress p05-sprint-bar"><i style="--p:' + (sp.day / sp.days) + '"></i></span>' : '') +
      '<span class="pj-muted">' + tasks.length + ' ' + PJ.plural(tasks.length, 'zadanie', 'zadania', 'zadań') + '</span></header>';
    var emptyHint = !TASKS.length && WITH_CHILDREN && !scopeAll ? 'Projekt nie ma własnych zadań: przełącz zakres na „Z podprojektami”' : 'Upuść tutaj albo dodaj zadanie';
    var taskBody = '<div class="p05-lane-grid">' + CATS.map(function (c) {
      var list = tc[c.id];
      return '<div class="p05-cell" data-cell="tasks:' + c.id + '" data-cat="' + c.id + '">' + list.map(taskCard).join('') + (!list.length ? '<div class="p05-empty-cell">' + (c.id === 'todo' ? esc(emptyHint) : '-') + '</div>' : '') + '</div>';
    }).join('') + '</div>';
    body.innerHTML = '<div class="p05-board" data-board>' + head +
      (TICKETS.length ? '<section class="p05-lane is-sla" data-open="' + slaOpen + '" aria-label="Zgłoszenia klientów z SLA">' + slaHead + slaBody + '</section>' : '') +
      '<section class="p05-lane" data-open="' + tasksOpen + '" aria-label="Zadania sprintu">' + taskHead + taskBody + '</section></div>';
    PJ.hydrate(body);
    markActive();
  }
  function markActive() {
    doc.querySelectorAll('.p05-card.is-active, .p05-brow.is-active').forEach(function (n) { n.classList.remove('is-active'); });
    if (!shownRef) return;
    doc.querySelectorAll('[data-ref="' + shownRef + '"].p05-card, [data-ref="' + shownRef + '"].p05-brow').forEach(function (n) { n.classList.add('is-active'); });
  }

  // ----- a click on a card: the context panel -----
  body.addEventListener('click', function (e) {
    var t = e.target;
    var tog = t.closest('[data-lane-toggle]');
    if (tog) { var id = tog.getAttribute('data-lane-toggle'); lanes[id] = lanes[id] === false; PJ.ui.set('lanes', lanes); render(); return; }
    var more = t.closest('[data-sla-more]');
    if (more) { var c = more.getAttribute('data-sla-more'); slaExpanded[c] = !slaExpanded[c]; PJ.ui.set('slaExpanded', slaExpanded); render(); return; }
    if (t.closest('button, a, [data-menu]')) return;
    var card = t.closest('.p05-card, .p05-brow');
    if (!card) return;
    showRef(card.getAttribute('data-ref'));
  });
  body.addEventListener('keydown', function (e) {
    if (e.key !== 'Enter' || !e.target.matches('.p05-card, .p05-brow')) return;
    e.preventDefault();
    showRef(e.target.getAttribute('data-ref'));
  });

  // the context panel: the shared entity view, or the view of a task known only to this screen; its "⋯" is the menu of this screen
  function entityOf(ref) {
    if (!ref) return null;
    var e = D.entity(ref);
    if (e) return e;
    return ref.indexOf('task:') === 0 ? LOCAL[ref.slice(5)] || null : null;
  }
  function isLocal(ref) { return !D.entity(ref) && !!entityOf(ref); }
  function showRef(ref, o) {
    o = o || {};
    var e = entityOf(ref);
    if (!e) return;
    var v = isLocal(ref) ? localView(e) : PJ.viewOf(ref);
    if (!v) return;
    v.menu = function () { return cardMenu(ref); };
    PJ.ctx(v, o);
    shownRef = ref;
    markActive();
  }
  function localView(e) {
    var p = procOf(e.type), arch = isArchived(e);
    return { type: D.typeLabel[e.type], icon: typeIcon(e.type), key: e.key, title: e.title, sub: PJ.typeBadge(e.type) + (e.sev ? ' <span class="pj-muted">' + esc(e.sev) + '</span>' : '') + (e.prio ? ' ' + PJ.prio(e.prio) : '') + ' ' + flagHtml(e),
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        var box = '';
        if (arch) { var a = e.__archived || e.archived; box = '<div class="pj-box"><div class="pj-box-title">' + icon('archive') + 'Zarchiwizowane ' + F.dt(a.at) + '</div><div class="pj-box-text">' + esc((D.person(a.by) || {}).name || '') + (a.note ? ': ' + esc(a.note) : '') + '. Historia i załączniki są zachowane; przywróć zadanie przed zmianami.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p05-restore="' + e.key + '">' + icon('restore') + 'Przywróć</button></div></div>'; }
        else if (e.resolution) box = '<div class="pj-box"><div class="pj-box-title">' + icon('info') + 'Nie będzie realizowane · ' + F.dt(e.resolution.at) + '</div><div class="pj-box-text">' + esc(e.resolution.reason) + ' (' + esc(D.person(e.resolution.by).name) + ')</div></div>';
        else if (e.__new) box = '<div class="pj-box"><div class="pj-box-title">' + icon('info') + 'Nowe zadanie</div><div class="pj-box-text">' + (e.who ? 'Prowadzi ' + esc(D.person(e.who).name) + '.' : 'Osobę wybierze reguła kroku (najmniej obciążony developer modułu).') + '</div></div>';
        return (p ? PJ.procHtml({ proc: p.id, step: e.step, who: e.who }) : '<div class="pj-box"><div class="pj-box-text">Epik nie ma procedury: grupuje zadania, a postęp liczy się z nich.</div></div>') + box +
          '<dl class="pj-props" style="margin-top:12px"><dt>Moduł</dt><dd>' + esc(e.module || '-') + '</dd><dt>Sprint</dt><dd>' + esc(e.sprint || '-') + '</dd>' + (e.epic ? '<dt>Epik</dt><dd><span class="pj-key">' + esc(e.epic) + '</span></dd>' : '') +
          (e.affected && e.affected.length ? '<dt>Wersje dotknięte</dt><dd>' + esc(e.affected.join(', ')) + '</dd>' : '') + (e.fixIn && e.fixIn.length ? '<dt>Wersje docelowe</dt><dd>' + esc(e.fixIn.join(', ')) + '</dd>' : '') +
          (e.rels && e.rels.length ? '<dt>Relacje</dt><dd>' + e.rels.map(function (r) { return esc(REL_KINDS[r.kind]) + ' <span class="pj-key">' + esc(r.target) + '</span>'; }).join('<br>') + '</dd>' : '') + '<dt>Utworzone</dt><dd>' + F.date(e.created || D.NOW) + '</dd></dl>';
      } }] };
  }
  function refreshCtx(ref) { if (shownRef === ref) showRef(ref, { open: false }); }
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-p05-restore]');
    if (b) restore(LOCAL[b.getAttribute('data-p05-restore')] || D.task(b.getAttribute('data-p05-restore')));
  });

  // =============================================================================
  // Moving: drag and drop or the card menu; several flows = a choice in a popover
  // =============================================================================
  var drag = null;
  body.addEventListener('dragstart', function (e) {
    var card = e.target.closest && e.target.closest('.p05-card[draggable="true"], .p05-brow[draggable="true"]');
    if (!card) return;
    drag = { ref: card.getAttribute('data-ref'), lane: card.getAttribute('data-lane'), el: card };
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', drag.ref);
    setTimeout(function () { if (drag && drag.el === card) card.classList.add('is-dragging'); }, 0);
    body.classList.add('is-dragging-' + drag.lane);
  });
  body.addEventListener('dragend', function () {
    if (drag && drag.el) drag.el.classList.remove('is-dragging');
    body.classList.remove('is-dragging-tasks', 'is-dragging-sla', 'is-dragging-backlog', 'is-dragging-sprint');
    doc.querySelectorAll('.is-over').forEach(function (n) { n.classList.remove('is-over'); });
    drag = null;
  });
  function dropTarget(e) {
    if (!drag) return null;
    var cell = e.target.closest && e.target.closest('[data-cell], [data-drop]');
    if (!cell) return null;
    if (cell.hasAttribute('data-cell')) return cell.getAttribute('data-cell').split(':')[0] === drag.lane ? cell : null;
    return (drag.lane === 'backlog' || drag.lane === 'sprint') && cell.getAttribute('data-drop') !== drag.lane ? cell : null;
  }
  body.addEventListener('dragover', function (e) {
    var cell = dropTarget(e);
    if (!cell) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'move';
    doc.querySelectorAll('.is-over').forEach(function (n) { if (n !== cell) n.classList.remove('is-over'); });
    cell.classList.add('is-over');
  });
  body.addEventListener('dragleave', function (e) { var cell = e.target.closest && e.target.closest('[data-cell], [data-drop]'); if (cell && !cell.contains(e.relatedTarget)) cell.classList.remove('is-over'); });
  body.addEventListener('drop', function (e) {
    var cell = dropTarget(e);
    if (!cell) return;
    e.preventDefault();
    cell.classList.remove('is-over');
    var ref = drag.ref, el = drag.el;
    if (cell.hasAttribute('data-drop')) { moveSprint(ref, cell.getAttribute('data-drop')); return; }
    requestMove(ref, cell.getAttribute('data-cat'), el, { x: e.clientX, y: e.clientY });
  });

  // target step: the flows of the current step, otherwise the next step in the column's category
  function requestMove(ref, cat, anchorEl, point) {
    var e = entityOf(ref);
    if (!e) return;
    if (!e.proc) { PJ.toast(e.key + ' nie ma procedury: epik zmienia stan razem ze swoimi zadaniami', { tone: 'info' }); return; }
    var from = catOf(e);
    if (from === cat) { PJ.toast(e.key + ' jest już w kolumnie ' + CAT_LABEL[cat], { tone: 'info' }); return; }
    var exits = EXITS[e.proc + ':' + e.step];
    if (exits) {
      var anchor = point ? { left: point.x, right: point.x, top: point.y, bottom: point.y, width: 0, height: 0 } : anchorEl;
      var items = [{ header: e.key + ': ' + stepLabel(e.proc, e.step) + ' kończy się. Którym przepływem?' }].concat(exits.map(function (x) {
        var tcat = STEP[e.proc + ':' + x.to].cat;
        return { label: x.label + ' → ' + stepLabel(e.proc, x.to), icon: tcat === cat ? 'check-circle' : 'route', run: function () { applyMove(ref, x.to, x.label); } };
      })).concat([{ sep: true }, { note: 'Przepływy z procedury „' + D.proc(e.proc).name + '” ' + D.proc(e.proc).version + '. Kolumnę wyznacza krok, do którego prowadzi przepływ.' }]);
      PJ.menu(anchor, items);
      return;
    }
    var p = D.proc(e.proc), cur = stepOf(e).i, target = null;
    for (var i = cur + 1; i < p.steps.length; i++) if (p.steps[i].cat === cat) { target = p.steps[i]; break; }
    if (!target) target = p.steps.filter(function (s) { return s.cat === cat; })[0];
    if (!target) { PJ.toast('Procedura „' + p.name + '” nie ma kroku w kolumnie ' + CAT_LABEL[cat], { tone: 'warn' }); return; }
    applyMove(ref, target.id, null);
  }
  function applyMove(ref, toStep, flow) {
    var e = entityOf(ref), before = { step: e.step, stepNote: e.stepNote };
    e.step = toStep;
    if (e.kind === 'task') e.stepNote = flow ? 'przepływ: ' + flow.toLowerCase() : '';
    render();
    refreshCtx(ref);
    var cat = catOf(e), wip = CATS.filter(function (c) { return c.id === cat; })[0].wip;
    var n = e.kind === 'task' ? TASKS.filter(function (t) { return t.type !== 'epic' && !t.__gone && !isArchived(t) && t.sprint === e.sprint && catOf(t) === cat; }).length : 0;
    var text = e.key + ': ' + stepLabel(e.proc, before.step) + ' → ' + stepLabel(e.proc, toStep) + (flow ? ' (' + flow.toLowerCase() + ')' : '');
    PJ.toast(wip && n > wip ? text + '. Limit WIP kolumny ' + CAT_LABEL[cat] + ' przekroczony: ' + n + ' / ' + wip : text,
      { tone: wip && n > wip ? 'warn' : undefined, undo: function () { e.step = before.step; e.stepNote = before.stepNote; render(); refreshCtx(ref); } });
  }

  // =============================================================================
  // The "⋯" menu of a task or ticket (cards, list rows, context panel, entity tabs)
  // =============================================================================
  function linkOf(e) { return 'https://tentaflow.solutio.pl/projekty/' + (e.project || P.id) + '/zadania/' + e.key; }
  function cardMenu(ref) {
    var e = entityOf(ref);
    if (!e) return [];
    var isTicket = ref.indexOf('ticket:') === 0, loc = isLocal(ref), arch = !isTicket && isArchived(e);
    var base = PJ.itemMenu(ref), pick = function (label) { return base.filter(function (it) { return it.label === label; })[0]; };
    var cat = catOf(e);
    var moveItems = [{ header: 'Przenieś do kolumny' }].concat(CATS.filter(function (c) { return c.id !== cat; }).map(function (c) {
      return { label: c.label, icon: 'arrow-r', run: function () { var card = doc.querySelector('.p05-card[data-ref="' + ref + '"]'); requestMove(ref, c.id, card || q('body')); } };
    }));
    var items = [];
    if (!loc) items.push(pick('Otwórz w karcie'), { sep: true });
    if (!arch) items.push(loc ? { label: 'Edytuj…', icon: 'edit', run: function () { editLocal(e); } } : pick('Edytuj…'), pick('Przypisz'), loc ? null : pick('Przekaż z komentarzem…'));
    if (!arch && e.proc && !e.resolution) items.push({ label: 'Przenieś do kolumny', icon: 'board', items: moveItems });
    if (e.proc) items.push({ label: 'Pokaż diagram procedury', icon: 'workflow', run: function () { PJ.procDiagram(e.proc, e.step, { due: e.due }); } });
    items.push({ sep: true });
    if (isTicket) {
      items.push({ label: 'Otwórz w pulpicie SLA', icon: 'gauge', href: 'p15-sla.html' }, pick('Kopiuj link'), { sep: true },
        { label: 'Archiwizuj', icon: 'archive', disabled: 'Zgłoszenie klienta archiwizuje się dopiero po zamknięciu w pulpicie SLA' },
        { label: 'Usuń', icon: 'trash', danger: true, disabled: 'Zgłoszenia klienta nie usuwa się: jest dowodem SLA. Zamyka się je w pulpicie SLA z powodem i odbiorem klienta.' });
      return items.filter(Boolean);
    }
    if (!arch) items.push({ label: 'Przenieś do innego projektu…', icon: 'move', run: function () { transferWindow(ref); } });
    items.push({ label: 'Kopiuj link do zadania', icon: 'link', run: function () { PJ.copy(linkOf(e), 'Link do ' + e.key + ' skopiowany'); } }, { sep: true });
    items.push(arch ? { label: 'Przywróć z archiwum', icon: 'restore', run: function () { restore(e); } } : { label: 'Archiwizuj…', icon: 'archive', run: function () { archiveWindow(ref); } });
    items.push({ label: 'Usuń…', icon: 'trash', danger: true, run: function () { deleteWindow(ref); } });
    return items.filter(Boolean);
  }
  // the shared edit window knows only the tasks of PJ_DATA; a task of this screen is edited here
  function editLocal(e) {
    var w = PJ.window({ title: 'Edytuj ' + e.key, icon: 'edit', size: 'sm', body: '<div class="pj-form"><label>Tytuł</label><input class="input" name="title" value="' + esc(e.title) + '" autofocus></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p05-save>Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p05-save]').addEventListener('click', function () {
          var v = bd.querySelector('[name="title"]').value.trim(), was = e.title;
          if (!v) { PJ.toast('Wpisz tytuł', { tone: 'warn' }); return; }
          w.close(); e.title = v; render(); refreshCtx('task:' + e.key);
          PJ.toast('Zapisano tytuł ' + e.key, { undo: function () { e.title = was; render(); refreshCtx('task:' + e.key); } });
        });
      } });
  }
  PJ.registerMenu('p05-card', function (anchor, ref) { return cardMenu(ref); });
  // entity tabs and other "⋯" of this screen use the same menu for tasks and tickets
  PJ.registerMenu('item', function (anchor, ref) { return ref && /^(task|ticket):/.test(ref) && entityOf(ref) ? cardMenu(ref) : PJ.itemMenu(ref); });
  PJ.on('action', function (d) {
    if (!d.ref || !/^(task|ticket):/.test(d.ref)) return;
    var e = entityOf(d.ref);
    if (!e) return;
    if (d.action === 'assign' && e.kind === 'task') { var was = e.who; e.who = d.value; render(); refreshCtx(d.ref); PJ.toast('Przypisano ' + e.key + ': ' + D.person(d.value).name, { undo: function () { e.who = was; render(); refreshCtx(d.ref); } }); }
    else if (d.action === 'edit' && d.value) { e.title = d.value; render(); refreshCtx(d.ref); }
  });

  // =============================================================================
  // Archive and delete: the shared impact window (PJ.impactWindow). Archiving is reversible (toast "Cofnij", filter
  // "Zarchiwizowane"). Deleting moves the task to the project trash, but only without git history and without client tickets.
  // =============================================================================
  function factsOf(e) {
    var mrs = D.mrs.filter(function (m) { return m.task === e.key; });
    var git = (e.branch ? ['gałąź ' + e.branch] : []).concat(mrs.map(function (m) { return m.num + ' (' + (m.state === 'scalone' ? 'scalone' : 'otwarte') + ')'; }));
    var tickets = (e.resolves || []).map(function (k) { return D.ticket(k); }).filter(Boolean);
    return { git: git, mrs: mrs, tickets: tickets, psirt: e.psirt || null, children: TASKS.filter(function (t) { return t.epic === e.key && !t.__gone; }) };
  }
  function kickerOf(e) { return esc(D.typeLabel[e.type]) + ' · ' + esc(e.proc ? stepLabel(e.proc, e.step) : 'bez procedury') + ' · ' + esc(e.who ? D.person(e.who).name : 'nieprzypisane'); }
  function archive(e, quiet) {
    var ref = 'task:' + e.key;
    e.__archived = { at: D.NOW, by: D.me };
    delete e.__restored;
    render(); refreshCtx(ref);
    if (!quiet) PJ.toast('Zarchiwizowano ' + e.key + ': ' + e.title, { icon: 'archive', undo: function () { delete e.__archived; render(); refreshCtx(ref); } });
  }
  function restore(e) {
    if (!e) return;
    var ref = 'task:' + e.key, was = { a: e.__archived, r: e.__restored };
    delete e.__archived; if (e.archived) e.__restored = true;
    render(); refreshCtx(ref);
    PJ.toast('Przywrócono ' + e.key + ' z archiwum', { icon: 'restore', undo: function () { e.__archived = was.a; e.__restored = was.r; render(); refreshCtx(ref); } });
  }
  function archiveWindow(ref) {
    var e = entityOf(ref);
    if (!e) return null;
    var f = factsOf(e), p = e.proc ? D.proc(e.proc) : null;
    var gone = [['board', 'Karta znika z tablicy, listy i backlogu', 'wróci po filtrze „Zarchiwizowane”']];
    if (p) gone.push(['workflow', 'Procedura „' + esc(p.name) + '” ' + p.version + ' wstrzymana w kroku ' + esc(stepLabel(e.proc, e.step)), 'bez przypomnień i eskalacji terminu wewnętrznego']);
    if (e.sprint && e.sprint !== 'Backlog' && e.points) gone.push(['sprint', 'Zwalnia ' + e.points + ' pkt w ' + esc(e.sprint), 'plan sprintu przelicza pojemność']);
    if (f.children.length) gone.push(['layers', f.children.length + ' ' + PJ.plural(f.children.length, 'zadanie zostaje', 'zadania zostają', 'zadań zostaje') + ' bez epiku', 'zadania nie są archiwizowane razem z epikiem']);
    var stays = [['history', 'Opis, komentarze, załączniki i historia', 'tylko do odczytu, do przywrócenia'], ['link', 'Klucz ' + esc(e.key) + ' i odnośniki', 'linki z komentarzy, commitów i Skrzynki prowadzą do zadania']];
    if (f.git.length) stays.push(['git-branch', esc(f.git.join(', ')), 'u dostawcy git nic się nie zmienia']);
    if (f.tickets.length) stays.push(['briefcase', 'Powiązanie ze zgłoszeniami ' + esc(f.tickets.map(function (t) { return t.key; }).join(', ')), 'zgłoszenia zostają otwarte w pulpicie SLA']);
    var risky = f.tickets.filter(function (t) { return t.risk === 'zagrozone' || t.risk === 'przekroczone'; });
    var w = PJ.impactWindow({
      title: 'Archiwizować ' + e.key + '?', windowIcon: 'archive', icon: typeIcon(e.type), name: e.key + ' · ' + e.title, kicker: kickerOf(e),
      goneTitle: 'Zniknie z widoków', goneIcon: 'eye-off', gone: gone, stays: stays,
      extra: risky.length ? '<div class="pj-box is-warn p05-imp-warn"><div class="pj-box-title">' + icon('alert') + esc(risky.map(function (t) { return t.key; }).join(', ')) + ' ' + (risky.length > 1 ? 'są zagrożone' : 'jest zagrożone') + '</div><div class="pj-box-text">Archiwizacja zadania nie zatrzymuje zegara SLA klienta. Gdy pracy nie da się dokończyć, przekaż zadanie albo zamknij je jako „nie będzie realizowane” z powodem.</div></div>' : '',
      undo: 'Archiwizację cofniesz w toaście albo później: filtr „Zarchiwizowane” → Przywróć. Nic nie jest usuwane.',
      confirm: 'Archiwizuj', confirmIcon: 'archive', confirmTone: 'primary',
      onConfirm: function () { archive(e); }
    });
    return w;
  }
  function deleteWindow(ref) {
    var e = entityOf(ref);
    if (!e) return null;
    var f = factsOf(e), blocks = [];
    if (f.git.length) blocks.push('Historia git: ' + f.git.join(', ') + '. Commity i żądania scalenia odwołują się do klucza ' + e.key + '.');
    if (f.tickets.length) blocks.push('Powiązane zgłoszenia klientów: ' + f.tickets.map(function (t) { return t.key + ' (' + D.client(t.client).short + ')'; }).join(', ') + '. Zadanie jest częścią dowodu SLA.');
    if (f.psirt) blocks.push('Poprawka sprawy PSIRT ' + f.psirt + ': dowód CRA przechowywany ' + D.retention.craYears + ' lat.');
    var until = F.date(D.time.addWork(D.NOW.slice(0, 10) + 'T00:00', D.retention.trash * 1440, '24/7'));
    var w = PJ.impactWindow({
      title: 'Usunąć ' + e.key + '?', icon: typeIcon(e.type), name: e.key + ' · ' + e.title, kicker: kickerOf(e),
      blocks: blocks, blockTitle: 'Usunięcie zablokowane', blockTip: 'Zadanie z historią git albo powiązanym zgłoszeniem klienta można tylko zarchiwizować',
      goneTitle: blocks.length ? 'Co by zniknęło' : 'Trafi do kosza projektu',
      gone: [['board', 'Zadanie ' + esc(e.key) + ' z opisem, polami i relacjami', 'zniknie z tablicy, listy i wyszukiwania'], ['message', 'Komentarze i historia kroków', 'razem z zadaniem'],
        ['paperclip', 'Załączniki zadania', 'oryginał zostaje, gdy ten sam plik (SHA-256) ma inne zadanie']],
      stays: [['hash', 'Klucz ' + esc(e.key) + ' nie wraca do puli', 'następne zadanie dostanie nowy numer'], ['audit', 'Wpis w dzienniku audytu', 'kto i kiedy usunął zadanie']],
      undo: blocks.length ? 'Archiwizacja ukrywa zadanie ze wszystkich widoków i zachowuje dowody. Cofniesz ją w toaście albo filtrem „Zarchiwizowane”.'
        : 'Zadanie czeka ' + D.retention.trash + ' dni w koszu projektu (do ' + until + ', Ustawienia projektu → Retencja). Przywrócisz je w Koszu z historią i załącznikami.',
      confirm: 'Przenieś do kosza', alt: blocks.length ? { label: 'Archiwizuj zamiast tego', icon: 'archive', run: function () { archive(e); } } : null,
      onConfirm: function () {
        e.__gone = true; render();
        if (shownRef === ref) PJ.ctx(null);
        PJ.toast('Usunięto ' + e.key + ' do kosza projektu · do ' + until, { icon: 'trash', undo: function () { delete e.__gone; render(); }, action: { label: 'Kosz', run: function () { window.open('p28-kosz.html?projekt=' + P.id, '_blank'); } } });
      }
    });
    return w;
  }
  // =============================================================================
  // Transfer to another project: the key gets an alias, the window lists checks and effects
  // =============================================================================
  function nextKeyIn(dest) {
    var max = 0, re = new RegExp('^' + dest.key + '-(\\d+)$');
    D.tasksOf(dest.id, false).concat(D.ticketsOf(dest.id, false)).forEach(function (t) { var m = re.exec(t.key); if (m) max = Math.max(max, +m[1]); });
    return dest.key + '-' + (max + 1);
  }
  function transferWindow(ref, preset) {
    var e = entityOf(ref);
    if (!e) return null;
    var dests = D.projects.filter(function (p) { return p.id !== (e.project || P.id) && p.key && p.modules.indexOf('zadania') >= 0; });
    var st = { dest: preset || '', dropWho: false, wider: false };
    var opts = '<option value="">wybierz projekt…</option>' + dests.map(function (p) { return '<option value="' + p.id + '"' + (p.id === st.dest ? ' selected' : '') + '>' + esc(p.fullName) + ' (' + esc(p.key) + ')</option>'; }).join('');
    var w = PJ.window({ title: 'Przenieś ' + e.key + ' do innego projektu', icon: 'move',
      body: '<div class="p05t"><div class="pj-del-target"><span class="pj-del-target-ico">' + icon(typeIcon(e.type)) + '</span><span class="cell-2"><span class="cell-title">' + esc(e.key + ' · ' + e.title) + '</span><span class="cell-sub">' + kickerOf(e) + ' · ' + esc(D.project(e.project || P.id).fullName) + '</span></span></div>' +
        '<div class="pj-form p05t-form"><label>Projekt docelowy</label><select class="select" data-t="dest">' + opts + '</select><span class="pj-form-hint">Projekty z modułem Zadania, w których możesz tworzyć zadania.</span></div>' +
        '<div data-t="preview"></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-t="go">' + icon('move') + 'Przenieś</button>',
      onOpen: function (bd) {
        var sel = bd.querySelector('[data-t="dest"]'), host = bd.querySelector('[data-t="preview"]'), go = bd.querySelector('[data-t="go"]');
        function paint() {
          var dest = D.project(st.dest);
          if (!dest) { host.innerHTML = '<div class="pj-empty p05t-empty">' + icon('move') + '<b>Wybierz projekt docelowy</b><span>Okno pokaże nowy klucz, sprawdzenia i skutki przeniesienia.</span></div>'; lock('Wybierz projekt docelowy'); return; }
          var types = TYPES_OF[dest.type] || ['task'], newType = types.indexOf(e.type) >= 0 ? e.type : (e.type === 'feature' || e.type === 'tech') && types.indexOf('task') >= 0 ? 'task' : null;
          var members = MEMBERS[dest.id] || [], srcMembers = MEMBERS[e.project || P.id] || INTERNAL;
          var whoOk = !e.who || members.indexOf(e.who) >= 0 || D.person(e.who).kind === 'agent' || st.dropWho;
          var extra = members.filter(function (id) { return srcMembers.indexOf(id) < 0; }), lost = srcMembers.filter(function (id) { return members.indexOf(id) < 0; });
          var newKey = nextKeyIn(dest), f = factsOf(e), oldP = procOf(e.type), newP = newType ? procOf(newType) : null;
          var checks = [
            [!!newType, newType ? 'Typ: ' + D.typeLabel[e.type] + (newType !== e.type ? ' → ' + D.typeLabel[newType] : ' (bez zmian)') : 'W projekcie docelowym brakuje wymaganego aktywnego typu zadania (' + (TYPES_OF[dest.type] || []).map(function (t) { return D.typeLabel[t]; }).join(', ') + ').'],
            [whoOk, !e.who ? 'Zadanie bez wykonawcy' : st.dropWho && members.indexOf(e.who) < 0 ? 'Przypisanie zostanie zdjęte: krok przydzieli reguła w ' + dest.name : whoOk ? D.person(e.who).name + ' jest członkiem ' + dest.fullName : 'Obecny wykonawca (' + D.person(e.who).name + ') nie może odczytać projektu docelowego. Przed przeniesieniem rozwiąż kwestię przypisania.'],
            [!f.children.length, f.children.length ? 'Hierarchię zadań trzeba przenieść razem: ' + f.children.length + ' ' + PJ.plural(f.children.length, 'zadanie', 'zadania', 'zadań') + ' epiku' : 'Brak podzadań: przenosi się 1 zadanie'],
            [!isArchived(e), isArchived(e) ? 'Zadanie jest zarchiwizowane.' : 'Zadanie jest aktywne']
          ];
          var blocked = checks.some(function (c) { return !c[0]; });
          var effects = [['hash', 'Nowy klucz <b>' + esc(newKey) + '</b>; ' + esc(e.key) + ' zostaje aliasem', 'stare odnośniki, commity i powiadomienia prowadzą do ' + esc(newKey)]];
          if (newP && oldP && newP.id === oldP.id) effects.push(['workflow', 'Procedura „' + esc(newP.name) + '” ' + newP.version + ' bez zmian', 'zadanie zostaje w kroku ' + esc(stepLabel(e.proc, e.step))]);
          else if (newP) effects.push(['workflow', 'Nowa instancja procedury „' + esc(newP.name) + '” ' + newP.version, 'od kroku ' + esc(newP.steps[0].label)]);
          if (e.sprint && e.sprint !== 'Backlog' && !dest.sprint) effects.push(['sprint', 'Opuszcza ' + esc(e.sprint) + (e.points ? ': pojemność planu ' + e.points + ' pkt mniej' : ''), esc(dest.name) + ' nie planuje sprintów']);
          if (e.epic) effects.push(['layers', 'Epik ' + esc(e.epic) + ' zostaje w ' + esc(P.name), 'powiązanie z epikiem zamienia się w relację „Powiązane” między projektami']);
          if (lost.length) effects.push(['eye-off', 'Wgląd traci ' + lost.length + ' ' + PJ.plural(lost.length, 'osoba', 'osoby', 'osób'), esc(lost.map(function (id) { return D.person(id).name; }).join(', '))]);
          var stays = [['history', 'Opis, komentarze, czas pracy i historia', 'wpis „przeniesione z ' + esc(P.name) + ' (' + esc(e.key) + ')”'], ['paperclip', 'Załączniki', 'te same oryginały (SHA-256), bez ponownego wysyłania']];
          if (f.git.length) stays.push(['git-branch', esc(f.git.join(', ')), 'zostają w repozytorium ' + esc(P.name) + '; commity z kluczem ' + esc(e.key) + ' podpinają się przez alias']);
          if (f.tickets.length) stays.push(['briefcase', 'Rozwiązuje ' + esc(f.tickets.map(function (t) { return t.key; }).join(', ')), 'relacja ze zgłoszeniami przechodzi razem z zadaniem']);
          host.innerHTML = '<div class="p05t-key"><span class="pj-key p05t-old">' + esc(e.key) + '</span>' + icon('arrow-r') + '<span class="pj-key p05t-new">' + esc(newKey) + '</span><span class="pj-muted">' + esc(dest.fullName) + '</span></div>' +
            '<section class="pj-del-sec"><div class="pj-sec-title">' + icon('check-circle') + 'Sprawdzenia</div>' + checks.map(function (c) { return '<div class="p05t-check is-' + (c[0] ? 'ok' : 'bad') + '">' + icon(c[0] ? 'check-circle' : 'x-circle') + '<span>' + esc(c[1]) + '</span></div>'; }).join('') +
            (e.who && members.indexOf(e.who) < 0 && D.person(e.who).kind !== 'agent' ? '<label class="p05t-opt"><input type="checkbox" data-t="dropwho"' + (st.dropWho ? ' checked' : '') + '><span>Zdejmij przypisanie przy przeniesieniu</span></label>' : '') + '</section>' +
            '<section class="pj-del-sec is-warn"><div class="pj-sec-title">' + icon('route') + 'Co się zmieni</div>' + effects.map(delLine).join('') + '</section>' +
            '<section class="pj-del-sec is-ok"><div class="pj-sec-title">' + icon('check-circle') + 'Zostaje</div>' + stays.map(delLine).join('') + '</section>' +
            (extra.length ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Cel udostępnia zadanie szerszemu gronu</div><div class="pj-box-text">Wgląd dostaną: ' + esc(extra.map(function (id) { return D.person(id).name; }).join(', ')) + '.</div><label class="p05t-opt"><input type="checkbox" data-t="wider"' + (st.wider ? ' checked' : '') + '><span>Zgadzam się na szerszą widoczność</span></label></div>' : '');
          host.querySelectorAll('[data-t="dropwho"], [data-t="wider"]').forEach(function (c) { c.addEventListener('change', function () { st[c.getAttribute('data-t') === 'wider' ? 'wider' : 'dropWho'] = c.checked; paint(); }); });
          if (blocked) lock('Nie można wykonać przeniesienia. Najpierw usuń wskazane przeszkody.');
          else if (extra.length && !st.wider) lock('Potwierdź szerszą widoczność zadania');
          else { go.removeAttribute('aria-disabled'); go.removeAttribute('data-tip'); }
          st.plan = { dest: dest, newKey: newKey, newType: newType };
        }
        function lock(why) { go.setAttribute('aria-disabled', 'true'); go.setAttribute('data-tip', why); }
        sel.addEventListener('change', function () { st.dest = sel.value; st.wider = false; st.dropWho = false; paint(); });
        go.addEventListener('click', function () {
          if (go.getAttribute('aria-disabled') === 'true') return;
          var pl = st.plan, was = e.who;
          w.close();
          e.__gone = true; if (st.dropWho) e.who = null;
          render();
          if (shownRef === ref) PJ.ctx(null);
          PJ.toast('Przeniesiono ' + e.key + ' do ' + pl.dest.fullName + ' jako ' + pl.newKey + '. Stary klucz ' + e.key + ' prowadzi do ' + pl.newKey, { icon: 'move', undo: function () { delete e.__gone; e.who = was; render(); } });
        });
        paint();
      } });
    return w;
  }
  function delLine(r) { return '<div class="pj-del-line">' + icon(r[0]) + '<span class="cell-2"><span class="cell-title">' + r[1] + '</span>' + (r[2] ? '<span class="cell-sub">' + r[2] + '</span>' : '') + '</span></div>'; }

  // =============================================================================
  // List: a 9-column table grouped by step (a click on a group header folds it)
  // =============================================================================
  var table = null, grouped = PJ.ui.get('grouped', true), collapsed = PJ.ui.get('collapsedGroups', {});
  function groupRows(list) {
    var groups = {};
    list.forEach(function (e) {
      var s = stepOf(e), key = e.resolution ? 'Nie będzie realizowane' : s.label, cat = catOf(e);
      if (!groups[key]) groups[key] = { label: key, cat: cat, order: CATS.map(function (c) { return c.id; }).indexOf(cat) * 100 + (e.resolution ? 99 : s.i), rows: [] };
      groups[key].rows.push(e);
    });
    var out = [];
    Object.keys(groups).map(function (k) { return groups[k]; }).sort(function (a, b) { return a.order - b.order; }).forEach(function (g) {
      out.push({ __group: true, key: 'g:' + g.label, label: g.label, cat: g.cat, n: g.rows.length });
      if (!collapsed[g.label]) out = out.concat(g.rows);
    });
    return out;
  }
  function cellTask(r) {
    if (r.__group) return '<button class="p05-grp-btn" type="button" data-grp="' + esc(r.label) + '" aria-expanded="' + !collapsed[r.label] + '">' + icon('chevron-d') + '<b>' + esc(r.label) + '</b><span class="pj-panel-count">' + r.n + '</span><span class="pj-muted">' + esc(CAT_LABEL[r.cat]) + '</span></button>';
    return '<span class="cell-ico" data-t="' + r.type + '">' + icon(typeIcon(r.type)) + '</span><span class="cell-2"><span class="cell-title"' + (r.local ? '' : ' data-peek="task:' + r.key + '"') + '>' + esc(r.title) + (r.conf ? ' ' + icon('lock', 'icon-sm') : '') + '</span><span class="cell-sub"><span class="pj-key">' + esc(r.key) + '</span>' + (r.module ? ' · ' + esc(r.module) : '') + (flagHtml(r) ? ' ' + flagHtml(r) : '') + '</span></span>';
  }
  function g(fn) { return function (r) { return r.__group ? '' : fn(r); }; }
  var COLS = [
    { key: 'task', label: 'Zadanie', flex: 200, grow: 3, pri: 1, sort: function (r) { return r.key; }, render: cellTask },
    { key: 'type', label: 'Typ', width: 116, pri: 4, sort: function (r) { return r.type; }, render: g(function (r) { return PJ.typeBadge(r.type); }) },
    { key: 'step', label: 'Krok', width: 128, pri: 2, sort: function (r) { return CATS.map(function (c) { return c.id; }).indexOf(catOf(r)) * 100 + stepOf(r).i; }, render: g(function (r) { return '<span class="cell-2"><span class="cell-title p05-small">' + esc(stepOf(r).label) + '</span><span class="cell-sub">' + esc(r.proc ? D.proc(r.proc).name : 'bez procedury') + '</span></span>'; }) },
    { key: 'who', label: 'Kto', width: 120, pri: 3, sort: function (r) { return r.who ? D.person(r.who).name : '~'; }, render: g(function (r) { return PJ.who(r.who, { size: 'sm', short: true, noModel: true }); }) },
    { key: 'prio', label: 'Priorytet', width: 70, pri: 5, sort: function (r) { return r.prio || (r.sev ? 'P' + ({ krytyczny: 2, istotny: 3, 'mało istotny': 4 }[r.sev] || 5) : 'P9'); }, render: g(function (r) { return r.prio ? PJ.prio(r.prio) : r.sev ? '<span class="p05-small pj-muted">' + esc(r.sev) + '</span>' : '<span class="pj-muted">-</span>'; }) },
    { key: 'due', label: 'Termin', width: 74, pri: 4, sort: function (r) { return r.due || '9'; }, render: g(function (r) { return r.due ? dueHtml(r.due) : '<span class="pj-muted">-</span>'; }) },
    { key: 'tickets', label: 'Zgłoszenia', width: 150, pri: 6, sort: function (r) { var w = worstTicketClock(r); return w ? STATUS_ORDER[w.st] : 9; }, render: g(function (r) {
      var w = worstTicketClock(r);
      return w ? '<span class="cell-2"><span class="cell-title p05-small">' + r.resolves.map(function (k) { return '<button class="pj-key" type="button" data-entity="ticket:' + k + '">' + k + '</button>'; }).join(', ') + '</span><span class="cell-sub">' + PJ.clock(w.def) + '</span></span>' : '<span class="pj-muted">-</span>';
    }) },
    { key: 'code', label: 'Kod', width: 80, pri: 7, sort: function (r) { return r.mr || '~'; }, render: g(function (r) { return r.mr ? mrChip(r) : r.branch ? '<span class="pj-muted p05-small" data-tip="' + esc(r.branch) + '">' + icon('git-branch', 'icon-sm') + ' gałąź</span>' : '<span class="pj-muted">-</span>'; }) },
    { key: 'sprint', label: 'Sprint', width: 76, pri: 8, sort: function (r) { return r.sprint || '~'; }, render: g(function (r) { return '<span class="p05-small">' + esc(r.sprint || '-') + '</span>'; }) },
    { key: 'more', label: '', width: 36, pri: 1, sort: false, render: g(function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p05-card" data-ref="task:' + r.key + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; }) }
  ];
  function listRows() {
    var list = TASKS.filter(taskMatches);
    return grouped ? groupRows(list) : list;
  }
  function renderList() {
    if (table && table.__grouped === grouped && body.querySelector('.pj-table')) { table.setRows(listRows()); return; }
    body.innerHTML = '';
    var cols = COLS.map(function (c) { var x = {}; for (var k in c) x[k] = c[k]; if (grouped) x.sort = false; return x; });
    table = PJ.table(body, {
      // rows tall enough for a title in two lines (nothing cut at 1280)
      name: grouped ? 'zadania-grupy' : 'zadania', label: 'Zadania ' + P.name, rows: listRows(), columns: cols, selectable: true, rowHeight: 54,
      id: function (r) { return r.__group ? r.key : 'task:' + r.key; },
      rowClass: function (r) { return r.__group ? 'p05-grp' : isArchived(r) ? 'is-archived' : ''; },
      search: function (r) { return r.__group ? '' : r.key + ' ' + r.title + ' ' + (r.module || ''); },
      onOpen: function (r) { if (r.__group) toggleGroup(r.label); else showRef('task:' + r.key); },
      onEnter: function (r) { if (!r.__group) { if (r.local) showRef('task:' + r.key); else PJ.openTab({ ref: 'task:' + r.key }); } },
      foot: function (v) {
        var rows = v.filter(function (r) { return !r.__group; }), all = TASKS.filter(function (t) { return t.type !== 'epic' && !t.__gone && !isArchived(t); });
        var by = { todo: 0, doing: 0, review: 0, done: 0 };
        TASKS.filter(taskMatches).forEach(function (t) { by[catOf(t)]++; });
        return '<span><b>' + rows.length + '</b> z ' + all.length + ' zadań</span>' + CATS.map(function (c) { return '<span class="pj-sep-dot"></span><span>' + c.label + ' ' + by[c.id] + '</span>'; }).join('') +
          '<span class="pj-spacer"></span><span>' + (grouped ? 'Grupowanie po kroku · klik w grupę zwija' : 'Bez grupowania · sortowanie po kolumnie') + '</span>';
      },
      empty: function () { return '<div class="pj-empty">' + icon('board') + '<b>Nic nie pasuje do filtrów</b><span>' + (filters.mine ? esc(D.person(D.me).name) + ' nie ma przypisanych zadań w tym widoku.' : 'Zmień filtry albo wyszukiwanie.') + '</span></div>'; },
      bulk: [
        { label: 'Przypisz', icon: 'user-plus', menu: function (rows) { return [{ header: 'Przypisz do' }].concat(D.people.filter(function (p) { return p.functions.indexOf('Developer') >= 0; }).map(function (p) { return { label: p.name, html: PJ.avatar(p.id, { size: 'sm' }), run: function () { bulkSet(rows, 'who', p.id, 'Przypisano do ' + p.name); } }; })); } },
        { label: 'Sprint', icon: 'sprint', menu: function (rows) { return [{ header: 'Przenieś do' }].concat(['Sprint 49', 'Sprint 50', 'Backlog'].map(function (s) { return { label: s, run: function () { bulkSet(rows, 'sprint', s, 'Przeniesiono do: ' + s); } }; })); } },
        { label: 'Archiwizuj', icon: 'archive', run: function (rows) { bulkSet(rows, '__archived', { at: D.NOW, by: D.me }, 'Zarchiwizowano'); } }
      ]
    });
    table.__grouped = grouped;
  }
  function bulkSet(rows, key, value, text) {
    rows = rows.filter(function (r) { return !r.__group; });
    var before = rows.map(function (r) { return r[key]; });
    rows.forEach(function (r) { r[key] = value; });
    table.clearSelection();
    render();
    PJ.toast(text + ': ' + rows.length + ' ' + PJ.plural(rows.length, 'zadanie', 'zadania', 'zadań'), { undo: function () { rows.forEach(function (r, i) { if (before[i] === undefined) delete r[key]; else r[key] = before[i]; }); render(); } });
  }
  function toggleGroup(label) { collapsed[label] = !collapsed[label]; PJ.ui.set('collapsedGroups', collapsed); table.setRows(listRows()); }
  body.addEventListener('click', function (e) {
    var b = e.target.closest('[data-grp]');
    if (!b) return;
    e.stopPropagation();
    toggleGroup(b.getAttribute('data-grp'));
  }, true);

  // =============================================================================
  // Backlog and Sprint 50: team capacity, warning when exceeded
  // =============================================================================
  // capacity: average velocity of the last 3 sprints x team availability in the days of Sprint 50
  var SPRINT50 = { name: 'Sprint 50', from: '2026-12-07', to: '2026-12-18', velocity: 27, availability: 0.78,
    people: [['mn', 6, 'runda 2.5.0 i review'], ['pz', 4, 'dyżur SLA i backporty NA-231'], ['ps', 5, ''], ['tl', 3, 'projekt UI 2.6'], ['jw', 3, 'nieobecny 07-08.12']] };
  SPRINT50.capacity = SPRINT50.people.reduce(function (s, p) { return s + p[1]; }, 0);
  function points(t) { return t.points || 0; }
  function liveTask(t) { return t.type !== 'epic' && !t.__gone && !isArchived(t); }
  function backlogRow(t, lane) {
    var cm = t.commitment && D.entity('commitment:' + t.commitment);
    return '<div class="p05-brow" data-ref="task:' + t.key + '" data-lane="' + lane + '" draggable="true" tabindex="0">' +
      '<span class="p05-grip" aria-hidden="true">' + icon('grip') + '</span><span class="cell-ico" data-t="' + t.type + '">' + icon(typeIcon(t.type)) + '</span>' +
      '<span class="cell-2"><span class="cell-title">' + esc(t.title) + '</span><span class="cell-sub"><span class="pj-key">' + esc(t.key) + '</span> · ' + esc(stepOf(t).label) + (t.cra ? ' · CRA ' + esc(t.cra) : '') + '</span></span>' +
      (cm ? '<span class="st warn p05-commit" data-peek="commitment:' + cm.id + '">' + icon('flag') + esc(D.client(cm.client).short) + ' do ' + F.date(cm.due) + '</span>' : '') +
      PJ.avatar(t.who, { size: 'sm' }) + '<span class="p05-pts' + (t.points ? '' : ' is-none') + '" data-tip="' + (t.points ? 'Punkty historii' : 'Nieoszacowane') + '">' + (t.points || '?') + '</span>' +
      '<button class="pj-icon-btn is-sm" type="button" data-move-sprint="' + t.key + '" aria-label="' + (lane === 'backlog' ? 'Do Sprintu 50' : 'Do backlogu') + '" data-tip="' + (lane === 'backlog' ? 'Do Sprintu 50' : 'Do backlogu') + '">' + icon(lane === 'backlog' ? 'arrow-r' : 'arrow-l') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p05-card" data-ref="task:' + t.key + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div>';
  }
  function renderBacklog() {
    if (!HAS_SPRINTS) { body.innerHTML = '<div class="pj-empty">' + icon('sprint') + '<b>' + esc(P.name) + ' nie planuje sprintów</b><span>' + (P.method === 'Kanban' ? 'Projekt pracuje w Kanbanie: zadania czekają w kolumnie „Do zrobienia” tablicy.' : 'Moduł Sprinty i backlog nie jest włączony w tym projekcie.') + '</span></div>'; return; }
    var all = TASKS.filter(liveTask);
    var back = all.filter(function (t) { return t.sprint === 'Backlog' && taskMatches(t); });
    var sprint = all.filter(function (t) { return t.sprint === 'Sprint 50'; });
    var shown = sprint.filter(taskMatches);
    var planned = sprint.reduce(function (s, t) { return s + points(t); }, 0), cap = SPRINT50.capacity, over = planned - cap;
    var epics = TASKS.filter(function (t) { return t.type === 'epic' && !t.__gone; });
    var groups = epics.map(function (ep) { return { ep: ep, rows: back.filter(function (t) { return t.epic === ep.key; }) }; }).filter(function (gr) { return gr.rows.length; });
    var loose = back.filter(function (t) { return !t.epic || !epics.some(function (ep) { return ep.key === t.epic; }); });
    var backPts = back.reduce(function (s, t) { return s + points(t); }, 0), unest = back.filter(function (t) { return !t.points; }).length;
    var left = '<section class="pj-panel p05-bl" data-drop="backlog" aria-label="Backlog"><header class="pj-panel-head">' + icon('layers') + '<span class="pj-panel-title">Backlog</span><span class="pj-muted p05-small">' + backPts + ' pkt' + (unest ? ' · ' + unest + ' nieoszacowane' : '') + '</span><span class="pj-panel-count">' + back.length + '</span></header><div class="pj-panel-body">' +
      groups.map(function (gr) { return '<div class="pj-panel-group">' + icon('layers', 'icon-sm') + ' Epik ' + esc(gr.ep.key) + ' · ' + esc(gr.ep.title) + '</div>' + gr.rows.map(function (t) { return backlogRow(t, 'backlog'); }).join(''); }).join('') +
      (loose.length ? '<div class="pj-panel-group">Bez epiku</div>' + loose.map(function (t) { return backlogRow(t, 'backlog'); }).join('') : '') +
      (!back.length ? '<div class="pj-empty">' + icon('check-circle') + '<b>Backlog pusty</b><span>Nic nie pasuje do filtrów.</span></div>' : '') +
      '<div class="p05-drop-hint">' + icon('grip', 'icon-sm') + ' przeciągnij zadanie między backlogiem a sprintem</div></div></section>';
    var perPerson = SPRINT50.people.map(function (p) {
      var mine = sprint.filter(function (t) { return t.who === p[0]; }).reduce(function (s, t) { return s + points(t); }, 0), cls = mine > p[1] ? 'is-bad' : mine === p[1] ? 'is-warn' : 'is-ok';
      return '<div class="pj-load" data-peek="person:' + p[0] + '">' + PJ.who(p[0], { size: 'sm' }) + '<span class="pj-progress ' + cls + '"><i style="--p:' + Math.min(1, p[1] ? mine / p[1] : 0) + '"></i></span><span class="pj-load-v ' + cls + '" data-tip="' + esc((p[2] ? p[2] + ' · ' : '') + 'zaplanowane / dostępne') + '">' + mine + '/' + p[1] + '</span></div>';
    }).join('');
    var unassigned = sprint.filter(function (t) { return !t.who; }).reduce(function (s, t) { return s + points(t); }, 0);
    var warn = over > 0 ? '<div class="pj-box is-bad p05-over"><div class="pj-box-title">' + icon('alert') + 'Pojemność przekroczona o ' + over + ' pkt</div><div class="pj-box-text">Zaplanowano ' + planned + ' pkt przy pojemności ' + cap + ' pkt. Przenieś do backlogu zadanie za co najmniej ' + over + ' pkt albo zmniejsz zakres.</div><div class="pj-box-acts">' +
      sprint.filter(function (t) { return points(t) >= over; }).sort(function (a, b) { return (a.who ? 1 : 0) - (b.who ? 1 : 0) || points(a) - points(b); }).slice(0, 2).map(function (t) { return '<button class="btn btn-sm" type="button" data-move-sprint="' + t.key + '">' + icon('arrow-l') + esc(t.key) + ' do backlogu (' + points(t) + ' pkt)</button>'; }).join('') + '</div></div>'
      : '<div class="pj-box p05-fit"><div class="pj-box-title">' + icon('check-circle') + 'Plan mieści się w pojemności</div><div class="pj-box-text">Zapas ' + (cap - planned) + ' pkt.</div></div>';
    var right = '<section class="pj-panel p05-sp" data-drop="sprint" aria-label="Sprint 50"><header class="pj-panel-head">' + icon('sprint') + '<span class="pj-panel-title">Sprint 50 · ' + F.date(SPRINT50.from) + '-' + F.date(SPRINT50.to) + '</span><span class="pj-panel-count">' + sprint.length + '</span></header>' +
      '<div class="pj-panel-body"><div class="p05-cap"><div class="p05-cap-nums"><span class="p05-cap-big' + (over > 0 ? ' is-bad' : '') + '">' + planned + '</span><span class="pj-muted">/ ' + cap + ' pkt pojemności</span><span class="pj-spacer"></span>' +
      '<button class="pj-link p05-small" type="button" data-p05-cap>Jak liczymy?</button></div>' +
      '<div class="p05-cap-bar"><i class="' + (over > 0 ? 'is-bad' : 'is-ok') + '" style="--p:' + Math.min(1, planned / Math.max(planned, cap)) + '"></i><span class="p05-cap-line" style="--p:' + (cap / Math.max(planned, cap)) + '" data-tip="Pojemność ' + cap + ' pkt"></span></div>' + warn + '</div>' +
      '<div class="pj-panel-group">Zadania' + (shown.length !== sprint.length ? ' (pokazano ' + shown.length + ')' : '') + '</div>' + shown.map(function (t) { return backlogRow(t, 'sprint'); }).join('') +
      '<div class="pj-panel-group">Obciążenie w sprincie</div>' + perPerson + (unassigned ? '<div class="pj-panel-note">' + unassigned + ' pkt nieprzypisane: osobę wybierze reguła kroku przy starcie zadania.</div>' : '') + '</div></section>';
    body.innerHTML = '<div class="p05-backlog">' + left + right + '</div>';
    PJ.hydrate(body);
    markActive();
    var pb = q('primary').querySelector('[data-p05-start]');
    if (pb) pb.setAttribute('data-over', String(over > 0 ? over : 0));
  }
  function moveSprint(ref, toLane) {
    var t = entityOf(ref);
    if (!t) return;
    var from = t.sprint, to = toLane === 'sprint' ? 'Sprint 50' : 'Backlog';
    if (from === to) return;
    t.sprint = to;
    render();
    PJ.toast(t.key + ' → ' + to + ' (' + (t.points || '?') + ' pkt)', { undo: function () { t.sprint = from; render(); } });
  }
  body.addEventListener('click', function (e) {
    var b = e.target.closest('[data-move-sprint]');
    if (b) { var t = entityOf('task:' + b.getAttribute('data-move-sprint')); moveSprint('task:' + t.key, t.sprint === 'Sprint 50' ? 'backlog' : 'sprint'); return; }
    if (e.target.closest('[data-p05-cap]')) capWindow();
  });
  function capWindow() {
    PJ.window({ title: 'Pojemność Sprintu 50', icon: 'gauge', size: 'sm', body: '<dl class="pj-props"><dt>Prędkość</dt><dd>' + SPRINT50.velocity + ' pkt (średnia Sprintów 46-48)</dd><dt>Dostępność</dt><dd>' + Math.round(SPRINT50.availability * 100) + '% dni roboczych zespołu</dd><dt>Pojemność</dt><dd><b>' + SPRINT50.capacity + ' pkt</b></dd></dl>' +
      '<table class="pj-matrix" style="margin-top:14px"><thead><tr><th>Osoba</th><th>Pkt</th><th>Uwagi</th></tr></thead><tbody>' + SPRINT50.people.map(function (p) { return '<tr><td>' + PJ.who(p[0], { size: 'sm' }) + '</td><td>' + p[1] + '</td><td class="pj-muted">' + esc(p[2] || '-') + '</td></tr>'; }).join('') + '</tbody></table>' });
  }
  function startWindow() {
    var sprint = TASKS.filter(function (t) { return t.sprint === 'Sprint 50' && liveTask(t); }), planned = sprint.reduce(function (s, t) { return s + points(t); }, 0), over = planned - SPRINT50.capacity;
    var w = PJ.window({ title: 'Zaplanuj Sprint 50', icon: 'sprint', size: 'sm',
      body: (over > 0 ? '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('alert') + 'Plan przekracza pojemność o ' + over + ' pkt</div><div class="pj-box-text">Zespół zwykle nie kończy sprintu powyżej pojemności; ryzyko przeniesienia zadań do Sprintu 51.</div></div>' : '') +
        '<p style="margin-top:12px">Sprint 49 kończy się ' + F.date(PJ.project().sprint.to) + '. Sprint 50 wystartuje ' + F.date(SPRINT50.from) + ' 09:00 z ' + sprint.length + ' zadaniami (' + planned + ' pkt). Zadania niedokończone w Sprincie 49 zapytają przy zamknięciu, dokąd iść.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Wróć do planowania</button><button class="btn btn-primary" type="button" data-p05-confirm>' + icon('check') + (over > 0 ? 'Zaplanuj mimo to' : 'Zaplanuj') + '</button>',
      onOpen: function (bd) { bd.querySelector('[data-p05-confirm]').addEventListener('click', function () { w.close(); PJ.toast('Sprint 50 zaplanowany: start ' + F.date(SPRINT50.from) + ' 09:00, ' + planned + ' pkt', { undo: function () {} }); }); } });
  }
  doc.addEventListener('click', function (e) { if (e.target.closest && e.target.closest('[data-p05-start]')) startWindow(); });

  // =============================================================================
  // Markdown (description preview): headings, lists, bold, italics, code, links; text is escaped first
  // =============================================================================
  function md(src) { return PJ.md(src); }

  // =============================================================================
  // Resumable uploads: SHA-256 first, then 512 KiB chunks with a server offset; pause and resume in the session; an upload
  // interrupted by a reload is remembered (pj.ui) and resumes when the same file is chosen again. Clipboard images paste in.
  // =============================================================================
  var CHUNK = 512 * 1024, upSeq = 0;
  function fakeSha(s) { var h = 2166136261, out = ''; for (var i = 0; i < 64; i++) { h ^= s.charCodeAt(i % s.length) + i; h = Math.imul(h, 16777619) >>> 0; out += (h & 15).toString(16); } return out; }
  function uploader(host, o) {
    var rows = [], timer = 0;
    function store() { if (o.storeKey) PJ.ui.set(o.storeKey, rows.filter(function (r) { return r.phase !== 'done'; }).map(function (r) { return { name: r.name, size: r.size, done: r.done, kind: r.kind }; })); }
    function kindOf(name, type) { return /^image\//.test(type || '') || /\.(png|jpe?g|gif|webp)$/i.test(name) ? 'image' : /^video\//.test(type || '') || /\.(mp4|webm|mov|mkv)$/i.test(name) ? 'video' : 'file'; }
    function add(f) {
      var r = { id: 'u' + (++upSeq), name: f.name, size: Math.max(1, f.size || 1), kind: f.kind || kindOf(f.name, f.type), thumb: f.thumb || null, shot: !!f.shot, done: f.done || 0, hashed: f.phase && f.phase !== 'hashing' ? f.size : 0, phase: f.phase || 'hashing', file: f.file || null };
      if (r.phase === 'done') r.sha = fakeSha(r.name + r.size);
      rows.push(r); paint(r); store(); run(); changed();
      return r;
    }
    function changed() { if (o.onChange) o.onChange(); }
    function run() { if (!timer && rows.some(busy)) timer = setInterval(step, 120); }
    function busy(r) { return r.phase === 'hashing' || r.phase === 'uploading'; }
    function step() {
      var act = rows.filter(busy);
      if (!act.length || !host.isConnected) { if (!host.isConnected) { act.forEach(function (r) { r.phase = 'paused'; }); store(); } clearInterval(timer); timer = 0; return; }
      act.forEach(function (r) {
        if (r.phase === 'hashing') { r.hashed = Math.min(r.size, r.hashed + Math.max(r.size / 5, 1)); if (r.hashed >= r.size) { r.phase = 'uploading'; r.sha = fakeSha(r.name + r.size); paint(r); } else bar(r); return; }
        r.done = Math.min(r.size, r.done + Math.max(r.size / 24, CHUNK));
        if (r.done >= r.size) { r.phase = 'done'; paint(r); store(); changed(); if (o.onDone) o.onDone(r); } else bar(r);
      });
    }
    function pct(r) { return r.phase === 'hashing' ? r.hashed / r.size : r.done / r.size; }
    function text(r) {
      var p = Math.round(pct(r) * 100), bytes = F.bytes(r.done) + ' / ' + F.bytes(r.size);
      return { hashing: 'Sprawdzanie pliku (SHA-256) · ' + p + '%', uploading: 'Przesyłanie · ' + p + '% · ' + bytes + ' · kawałki po 512 KiB', paused: 'Wstrzymane · ' + bytes + ' zapisane na serwerze; wznowisz od tego miejsca',
        interrupted: 'Przerwane w poprzedniej sesji · ' + bytes + ' na serwerze · wybierz ten sam plik, aby wznowić', picking: 'Wybierz plik „' + r.name + '” w oknie systemowym…',
        mismatch: 'To inny plik. Wybierz oryginalny plik „' + r.name + '” (' + F.bytes(r.size) + '), aby wznowić', done: 'Przesłano · ' + F.bytes(r.size) + ' · sha256 ' + (r.sha || '').slice(0, 6) + '…' + (r.sha || '').slice(-4) }[r.phase];
    }
    function bar(r) {
      var el = host.querySelector('[data-up="' + r.id + '"]');
      if (!el) return;
      el.querySelector('.p05-up-bar > i').style.setProperty('--p', pct(r).toFixed(3));
      el.querySelector('[data-up-text]').textContent = text(r);
    }
    function ico(r) {
      if (r.thumb) return '<img src="' + r.thumb + '" alt="">';
      if (r.shot) return '<span class="p05-up-shot"><i></i><i></i><i></i></span>';
      return icon(r.kind === 'image' ? 'image' : r.kind === 'video' ? 'play' : 'paperclip');
    }
    function acts(r) {
      var b = function (a, ic, label) { return '<button class="btn btn-ghost btn-sm" type="button" data-up-act="' + a + '">' + icon(ic) + label + '</button>'; };
      if (busy(r)) return b('pause', 'pause', 'Wstrzymaj');
      if (r.phase === 'paused') return b('resume', 'play', 'Wznów') + b('drop', 'x', 'Odrzuć');
      if (r.phase === 'interrupted' || r.phase === 'mismatch' || r.phase === 'picking') return b('pick', 'upload', 'Wybierz ten sam plik') + b('drop', 'x', 'Odrzuć');
      return '<button class="pj-icon-btn is-sm" type="button" data-up-act="remove" aria-label="Usuń załącznik" data-tip="Usuń załącznik">' + icon('x') + '</button>';
    }
    function paint(r) {
      var el = host.querySelector('[data-up="' + r.id + '"]');
      if (!el) { el = doc.createElement('div'); el.className = 'p05-up'; el.setAttribute('data-up', r.id); host.appendChild(el); }
      el.setAttribute('data-phase', r.phase);
      el.innerHTML = '<span class="p05-up-ico" data-kind="' + r.kind + '">' + ico(r) + '</span><span class="cell-2"><span class="cell-title">' + esc(r.name) + '</span><span class="cell-sub" data-up-text>' + esc(text(r)) + '</span></span>' +
        '<span class="pj-progress p05-up-bar' + (r.phase === 'done' ? ' is-ok' : r.phase === 'mismatch' ? ' is-bad' : r.phase === 'paused' || r.phase === 'interrupted' ? ' is-warn' : '') + '"><i style="--p:' + pct(r).toFixed(3) + '"></i></span><span class="p05-up-acts">' + acts(r) + '</span>';
    }
    var picker = doc.createElement('input');
    picker.type = 'file'; picker.hidden = true; picker.setAttribute('data-up-picker', '');
    host.after(picker);
    var pickFor = null;
    picker.addEventListener('change', function () {
      var f = picker.files && picker.files[0], r = pickFor;
      picker.value = ''; pickFor = null;
      if (!f || !r) return;
      if (f.name !== r.name || f.size !== r.size) { r.phase = 'mismatch'; paint(r); return; }
      r.file = f; r.phase = 'uploading'; paint(r); run();
    });
    host.addEventListener('click', function (e) {
      var b = e.target.closest('[data-up-act]');
      if (!b) return;
      var r = rows.filter(function (x) { return x.id === b.closest('[data-up]').getAttribute('data-up'); })[0];
      if (!r) return;
      var a = b.getAttribute('data-up-act');
      if (a === 'pause') { r.phase = 'paused'; paint(r); store(); changed(); }
      else if (a === 'resume') { r.phase = 'uploading'; paint(r); run(); changed(); }
      else if (a === 'pick') { r.phase = 'picking'; paint(r); pickFor = r; picker.click(); }
      else if (a === 'drop' || a === 'remove') {
        var at = rows.indexOf(r), el = host.querySelector('[data-up="' + r.id + '"]');
        rows.splice(at, 1); el.remove(); store(); changed();
        PJ.toast((a === 'drop' ? 'Odrzucono przesyłanie: ' : 'Usunięto załącznik: ') + r.name, { undo: function () { rows.splice(at, 0, r); paint(r); host.insertBefore(host.querySelector('[data-up="' + r.id + '"]'), host.children[at] || null); store(); changed(); } });
      }
    });
    // uploads interrupted by a reload of this window (stored per screen)
    (o.storeKey ? PJ.ui.get(o.storeKey, []) : []).forEach(function (x) { add({ name: x.name, size: x.size, done: x.done, kind: x.kind, phase: 'interrupted' }); });
    function addFiles(list) {
      Array.prototype.forEach.call(list || [], function (f) {
        var isImg = /^image\//.test(f.type || '');
        add({ name: f.name, size: f.size, type: f.type, file: f, thumb: isImg && window.URL && URL.createObjectURL ? URL.createObjectURL(f) : null });
      });
    }
    // a clipboard image becomes a file named after the moment of pasting
    function pasteImages(items) {
      var n = 0;
      Array.prototype.forEach.call(items || [], function (it) {
        if (it.kind !== 'file' || !/^image\//.test(it.type)) return;
        var src = it.getAsFile();
        if (!src) return;
        var ext = (it.type.split('/')[1] || 'png').replace(/[^a-z0-9]/g, '') || 'png';
        add({ name: 'schowek-' + D.NOW.replace(/[:T]/g, '-') + '-' + (++n) + '.' + ext, size: src.size, type: it.type, file: src, thumb: window.URL && URL.createObjectURL ? URL.createObjectURL(src) : null });
      });
      return n;
    }
    function readClipboard() {
      var cb = navigator.clipboard;
      var fail = function () { PJ.toast('Przeglądarka nie dała dostępu do schowka. Kliknij w okno i naciśnij ' + PJ.kbd('Mod+V') + ', aby wkleić zrzut.', { tone: 'info', icon: 'image' }); };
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
    return { add: add, addFiles: addFiles, pasteImages: pasteImages, readClipboard: readClipboard, rows: function () { return rows; }, busy: function () { return rows.some(busy); }, stop: function () { clearInterval(timer); timer = 0; } };
  }

  // =============================================================================
  // "Nowe zadanie": the full window. The type chooses the procedure (setting of the project, with the version).
  // =============================================================================
  var REL_KINDS = { resolves: 'Rozwiązuje zgłoszenie', related: 'Powiązane', duplicate: 'Duplikat', fs: 'Koniec → początek (FS)', ss: 'Początek → początek (SS)', ff: 'Koniec → koniec (FF)', sf: 'Początek → koniec (SF)' };
  var SEVS = ['krytyczny', 'istotny', 'mało istotny'];
  var seq = 237;
  // affected: released versions and those installed at clients (also candidates on test); target: planned releases
  function versionsOf(pid) {
    var rel = D.releasesOf(pid), prod = pid === 'tentaflow' ? 'tentaflow' : 'nextapp', seen = {};
    var aff = rel.filter(function (r) { return r.state === 'wydane'; }).map(function (r) { return r.v; }).concat(D.installs.filter(function (i) { return i.product === prod; }).map(function (i) { return i.version; }));
    aff = aff.filter(function (v) { if (seen[v]) return false; seen[v] = 1; return true; }).sort().reverse();
    return { affected: aff, target: rel.filter(function (r) { return r.state !== 'wydane'; }).map(function (r) { return r.v; }).sort().reverse() };
  }
  var NEW_PRESET = { type: 'bug', title: 'Eksport CSV gubi polskie znaki w nazwach urządzeń', sev: 'istotny', module: 'OMS / Widok szafy', sprint: 'Sprint 50', affected: ['2.4.3'], target: ['2.4.4', '2.5.0'],
    rels: [{ kind: 'resolves', target: 'SW-17' }],
    desc: 'Eksport listy urządzeń do CSV zapisuje nazwy bez polskich znaków (**Łódź-Bałuty** → `?d?-Ba?uty`). Zgłosił Szpital w SW-17.\n\n**Kroki odtworzenia**\n1. Otwórz *OMS / Widok szafy* → Eksport → CSV.\n2. Otwórz plik w Excelu albo w edytorze tekstu.\n\n**Oczekiwane:** UTF-8 z BOM, poprawne znaki w nazwach i opisach.',
    uploads: [{ name: 'zrzut-eksport-csv.png', size: 286000, kind: 'image', shot: true, phase: 'done' }, { name: 'nagranie-eksport-csv.webm', size: 24600000, kind: 'video', done: 9400000, phase: 'paused' }] };
  function openNewTask(preset) {
    preset = preset || {};
    var projects = [P].concat(P.children.map(function (id) { return D.project(id); })).filter(function (p) { return p.modules.indexOf('zadania') >= 0; });
    var st = { project: projects[0].id, type: preset.type || null, rels: (preset.rels || []).slice(), affected: (preset.affected || []).slice(), target: (preset.target || []).slice(), mode: 'edit', conf: false };
    function typesHere() { return TYPES_OF[D.project(st.project).type] || ['task']; }
    if (!st.type || typesHere().indexOf(st.type) < 0) st.type = typesHere()[0];
    var epics = TASKS.filter(function (t) { return t.type === 'epic' && !t.__gone; });
    var people = D.people.filter(function (p) { return p.id !== 'mk' && p.id !== 'kw'; });
    var bodyHtml = '<div class="p05n">' +
      '<div class="p05n-main"><input class="input p05n-title" name="title" autocomplete="off" placeholder="Tytuł: co trzeba zrobić?" aria-label="Tytuł zadania" autofocus>' +
      '<div class="p05n-head"><span class="pj-sec-title">Opis</span><div class="segmented p05n-seg" role="group" aria-label="Opis"><button type="button" data-n-mode="edit" class="active" aria-pressed="true">' + icon('edit') + 'Edytuj</button><button type="button" data-n-mode="preview" aria-pressed="false">' + icon('eye') + 'Podgląd</button></div>' +
      '<span class="p05n-hint">Markdown: **pogrubienie**, *kursywa*, `kod`, listy, [link](https://…)</span></div>' +
      '<textarea class="textarea p05n-desc" name="desc" rows="9" placeholder="Co się dzieje, kroki odtworzenia, oczekiwany wynik" aria-label="Opis w Markdown"></textarea><div class="p05n-preview pj-prose" data-n="preview" hidden></div>' +
      '<div class="p05n-head"><span class="pj-sec-title">Załączniki</span><span class="pj-spacer"></span><button class="btn btn-sm" type="button" data-n="pick">' + icon('upload') + 'Dodaj pliki</button><button class="btn btn-sm" type="button" data-n="paste">' + icon('image') + 'Wklej zrzut</button></div>' +
      '<div class="p05n-drop" data-n="drop">' + icon('upload') + '<span>Przeciągnij pliki tutaj albo wklej zrzut ekranu (<kbd data-kbd="Mod+V">Ctrl+V</kbd>). Duże pliki idą w kawałkach po 512 KiB; przerwane przesyłanie wznowisz.</span></div>' +
      '<input type="file" multiple hidden data-n="file"><div class="p05n-ups" data-n="ups"></div></div>' +
      '<aside class="p05n-side"><div class="pj-sec-title">Typ i procedura</div><div class="p05n-types" role="radiogroup" aria-label="Typ zadania" data-n="types"></div><div class="p05n-proc" data-n="proc"></div>' +
      '<div class="pj-form p05n-form">' +
      (projects.length > 1 ? '<label>Projekt</label><select class="select" name="project">' + projects.map(function (p) { return '<option value="' + p.id + '">' + esc(p.fullName) + '</option>'; }).join('') + '</select>' : '') +
      '<label data-n-only="bug">Waga</label><select class="select" name="sev" data-n-only="bug">' + SEVS.map(function (s) { return '<option' + (s === (preset.sev || 'istotny') ? ' selected' : '') + '>' + s + '</option>'; }).join('') + '</select>' +
      '<label>Priorytet</label><select class="select" name="prio"><option value="">-</option>' + ['P1', 'P2', 'P3', 'P4'].map(function (p) { return '<option>' + p + '</option>'; }).join('') + '</select><span class="pj-form-hint" data-n="prio-hint"></span>' +
      '<label>Moduł</label><select class="select" name="module"><option value="">-</option>' + (P.id === 'nextapp' ? D.productModules : Object.keys(TASKS.reduce(function (m, t) { if (t.module) m[t.module] = 1; return m; }, {}))).map(function (m) { return '<option' + (m === preset.module ? ' selected' : '') + '>' + esc(m) + '</option>'; }).join('') + '</select>' +
      (HAS_SPRINTS ? '<label>Sprint</label><select class="select" name="sprint">' + ['Sprint 49', 'Sprint 50', 'Backlog'].map(function (s) { return '<option' + (s === (preset.sprint || 'Backlog') ? ' selected' : '') + '>' + s + '</option>'; }).join('') + '</select>' : '') +
      '<label>Przypisz</label><select class="select" name="who"><option value="">według reguły kroku</option>' + people.map(function (p) { return '<option value="' + p.id + '">' + esc(p.name) + ' · ' + esc(p.fn) + '</option>'; }).join('') + '</select>' +
      '<label>Rodzic / epik</label><select class="select" name="epic"><option value="">-</option>' + epics.map(function (t) { return '<option value="' + t.key + '">' + esc(t.key + ' · ' + t.title) + '</option>'; }).join('') + '</select></div>' +
      '<div class="pj-sec-title p05n-gap">Wersje</div><div class="p05n-vers"><span>Dotknięte</span><div class="p05n-chips" data-n="affected"></div><span>Docelowe</span><div class="p05n-chips" data-n="target"></div></div>' +
      '<div class="pj-sec-title p05n-gap">Relacje<span class="pj-spacer"></span><button class="pj-link" type="button" data-n="rel-add">' + icon('plus', 'icon-sm') + 'Dodaj</button></div><div data-n="rels"></div>' +
      '<div class="p05n-reladd" data-n="rel-form" hidden><select class="select" data-n="rel-kind">' + Object.keys(REL_KINDS).map(function (k) { return '<option value="' + k + '">' + esc(REL_KINDS[k]) + '</option>'; }).join('') + '</select><select class="select" data-n="rel-target"></select>' +
      '<label class="p05n-lag" data-n="rel-lag" hidden>opóźnienie <input class="input" type="number" value="0" step="1" data-n="rel-lag-v" aria-label="Opóźnienie w dniach"> dni</label><button class="btn btn-sm" type="button" data-n="rel-ok">Dodaj relację</button></div>' +
      '<div class="toggle-row p05n-conf"><span class="toggle" role="switch" aria-checked="false" tabindex="0" data-n="conf"></span>Poufne: tylko funkcje z dostępem poufnym, model lokalny</div></aside></div>';
    var key = (D.project(st.project).key || 'NA') + '-' + seq;
    var w = PJ.window({ title: 'Nowe zadanie', icon: 'board', size: 'lg', body: bodyHtml,
      foot: '<span class="p05n-foot">' + icon('hash', 'icon-sm') + 'Klucz po zapisaniu: <b class="pj-key" data-n="key">' + esc(key) + '</b></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn" type="button" data-n="create-show">Utwórz i pokaż</button><button class="btn btn-primary" type="button" data-n="create">' + icon('check') + 'Utwórz</button>',
      onOpen: function (bd) { wire(bd); } });
    function wire(bd) {
      var $ = function (s) { return bd.querySelector(s); };
      bd.querySelector('.window').classList.add('p05n-window');
      var title = $('[name="title"]'), desc = $('[name="desc"]'), prev = $('[data-n="preview"]');
      if (preset.title) title.value = preset.title;
      if (preset.desc) desc.value = preset.desc;
      // a draft with its own uploads (the scene) replaces what an earlier window left
      if (preset.uploads) PJ.ui.set('newTaskUploads', []);
      var ups = uploader($('[data-n="ups"]'), { storeKey: 'newTaskUploads', onChange: syncCreate });
      (preset.uploads || []).forEach(function (u) { ups.add(u); });
      // ----- type -> procedure -----
      function paintTypes() {
        $('[data-n="types"]').innerHTML = typesHere().map(function (t) {
          return '<button type="button" class="p05n-type" role="radio" data-t="' + t + '" data-n-type="' + t + '" aria-checked="' + (t === st.type) + '">' + icon(typeIcon(t)) + '<span>' + esc(D.typeLabel[t]) + '</span></button>';
        }).join('');
        var p = procOf(st.type), pr = $('[data-n="proc"]');
        if (!p) pr.innerHTML = '<div class="p05n-proc-head">' + icon('layers') + '<b>Bez procedury</b></div><div class="p05n-proc-note">Epik grupuje zadania; jego postęp liczy się z ich kroków.</div>';
        else pr.innerHTML = '<div class="p05n-proc-head">' + icon('workflow') + '<b>' + esc(p.name) + '</b><span class="pj-label">' + p.version + '</span>' + (p.mandatory ? '<span class="st conf" data-tip="Procedurę obowiązkową zmienia tylko właściciel procesów">' + icon('lock') + 'obowiązkowa</span>' : '') +
          '<span class="pj-spacer"></span><button class="pj-link" type="button" data-n="diagram">Diagram</button></div>' +
          '<div class="p05n-steps">' + p.steps.map(function (s, i) { return '<span class="p05n-step' + (i === 0 ? ' is-start' : '') + '">' + esc(s.label) + '</span>'; }).join(icon('chevron-r', 'icon-sm')) + '</div>' +
          '<div class="p05n-proc-note">Typ „' + esc(D.typeLabel[st.type]) + '” uruchamia tę procedurę z ustawień projektu ' + esc(D.project(st.project).name) + '; zadanie zacznie w kroku „' + esc(p.steps[0].label) + '”. <a class="pj-link" href="p04-ustawienia.html?scene=procedury' + (st.project === 'nextapp' ? '' : '&projekt=' + st.project) + '">Ustawienia → Procedury</a>' +
          (st.type === 'client' ? '<br>Zgłoszenie klienta rejestruje Koordynator zgłoszeń z kanału (e-mail, telefon, monitoring): <a class="pj-link" href="p15-sla.html?scene=nowe">Zarejestruj w pulpicie SLA</a>.' : '') + '</div>';
        bd.querySelectorAll('[data-n-only]').forEach(function (n) { n.hidden = n.getAttribute('data-n-only') !== st.type; });
        if (st.type === 'security') setConf(true);
        paintPrioHint();
      }
      $('[data-n="types"]').addEventListener('click', function (e) { var b = e.target.closest('[data-n-type]'); if (!b) return; st.type = b.getAttribute('data-n-type'); paintTypes(); });
      $('[data-n="proc"]').addEventListener('click', function (e) { if (e.target.closest('[data-n="diagram"]')) { var p = procOf(st.type); PJ.procDiagram(p.id, p.steps[0].id); } });
      var projSel = $('[name="project"]');
      if (projSel) projSel.addEventListener('change', function () { st.project = projSel.value; if (typesHere().indexOf(st.type) < 0) st.type = typesHere()[0]; key = (D.project(st.project).key || 'NA') + '-' + seq; $('[data-n="key"]').textContent = key; paintTypes(); });
      // ----- markdown edit / preview -----
      bd.querySelector('.p05n-seg').addEventListener('click', function (e) {
        var b = e.target.closest('[data-n-mode]');
        if (!b) return;
        st.mode = b.getAttribute('data-n-mode');
        bd.querySelectorAll('[data-n-mode]').forEach(function (x) { var on = x === b; x.classList.toggle('active', on); x.setAttribute('aria-pressed', String(on)); });
        desc.hidden = st.mode === 'preview'; prev.hidden = st.mode !== 'preview';
        prev.innerHTML = md(desc.value) || '<p class="pj-muted">Opis jest pusty.</p>';
      });
      // ----- versions -----
      var vers = versionsOf(P.id);
      function paintVers() {
        [['affected', vers.affected], ['target', vers.target]].forEach(function (x) {
          $('[data-n="' + x[0] + '"]').innerHTML = x[1].length ? x[1].map(function (v) { var on = st[x[0]].indexOf(v) >= 0; return '<button type="button" class="p05n-chip" data-n-ver="' + x[0] + ':' + v + '" aria-pressed="' + on + '">' + (on ? icon('check', 'icon-sm') : '') + esc(v) + '</button>'; }).join('') : '<span class="pj-muted">projekt nie ma wydań</span>';
        });
      }
      bd.querySelector('.p05n-vers').addEventListener('click', function (e) {
        var b = e.target.closest('[data-n-ver]');
        if (!b) return;
        var pr = b.getAttribute('data-n-ver').split(':'), list = st[pr[0]], at = list.indexOf(pr[1]);
        if (at >= 0) list.splice(at, 1); else list.push(pr[1]);
        paintVers();
      });
      // ----- relations (a resolved client ticket gives the bug its priority) -----
      function relTargets(kind) {
        if (kind === 'resolves') return D.tickets.map(function (t) { return [t.key, t.key + ' · ' + t.p + ' · ' + t.title]; });
        return TASKS.filter(function (t) { return !t.__gone && t.type !== 'epic'; }).map(function (t) { return [t.key, t.key + ' · ' + t.title]; });
      }
      function paintRels() {
        $('[data-n="rels"]').innerHTML = st.rels.length ? st.rels.map(function (r, i) {
          var tk = r.kind === 'resolves' ? D.ticket(r.target) : entityOf('task:' + r.target);
          return '<div class="p05n-rel">' + icon(r.kind === 'resolves' ? 'briefcase' : 'link') + '<span class="cell-2"><span class="cell-title"><span class="pj-key">' + esc(r.target) + '</span> ' + esc(tk ? tk.title : '') + '</span><span class="cell-sub">' + esc(REL_KINDS[r.kind]) + (r.lag ? ' · opóźnienie ' + r.lag + ' dni' : '') + (r.kind === 'resolves' && tk ? ' · ' + tk.p + ' · ' + esc(D.client(tk.client).short) : '') + '</span></span>' +
            '<button class="pj-icon-btn is-sm" type="button" data-n-unrel="' + i + '" aria-label="Usuń powiązanie" data-tip="Usuń powiązanie">' + icon('x') + '</button></div>';
        }).join('') : '<div class="p05n-empty">Brak relacji. Błąd, który rozwiązuje zgłoszenie klienta, dziedziczy jego priorytet.</div>';
        paintPrioHint();
      }
      function paintRelTargets() {
        var k = $('[data-n="rel-kind"]').value;
        $('[data-n="rel-target"]').innerHTML = relTargets(k).map(function (x) { return '<option value="' + x[0] + '">' + esc(x[1]) + '</option>'; }).join('');
        $('[data-n="rel-lag"]').hidden = ['fs', 'ss', 'ff', 'sf'].indexOf(k) < 0;
      }
      $('[data-n="rel-add"]').addEventListener('click', function () { var f = $('[data-n="rel-form"]'); f.hidden = !f.hidden; if (!f.hidden) paintRelTargets(); });
      $('[data-n="rel-kind"]').addEventListener('change', paintRelTargets);
      $('[data-n="rel-ok"]').addEventListener('click', function () {
        var k = $('[data-n="rel-kind"]').value, t = $('[data-n="rel-target"]').value, lag = +$('[data-n="rel-lag-v"]').value || 0;
        if (!t) return;
        if (st.rels.some(function (r) { return r.kind === k && r.target === t; })) { PJ.toast('Ta relacja już jest', { tone: 'info' }); return; }
        st.rels.push({ kind: k, target: t, lag: ['fs', 'ss', 'ff', 'sf'].indexOf(k) >= 0 ? lag : 0 });
        $('[data-n="rel-form"]').hidden = true;
        paintRels();
      });
      $('[data-n="rels"]').addEventListener('click', function (e) { var b = e.target.closest('[data-n-unrel]'); if (!b) return; st.rels.splice(+b.getAttribute('data-n-unrel'), 1); paintRels(); });
      function paintPrioHint() {
        var tk = st.rels.filter(function (r) { return r.kind === 'resolves'; }).map(function (r) { return D.ticket(r.target); }).filter(Boolean);
        var hint = $('[data-n="prio-hint"]'), sel = $('[name="prio"]');
        if (tk.length && st.type === 'bug') {
          var best = tk.map(function (t) { return t.p; }).sort()[0];
          sel.value = best; sel.disabled = true;
          hint.textContent = 'Priorytet ' + best + ' z ' + tk.filter(function (t) { return t.p === best; }).map(function (t) { return t.key; }).join(', ') + ': błąd dziedziczy najwyższy priorytet powiązanych zgłoszeń.';
        } else { sel.disabled = false; hint.textContent = st.type === 'bug' ? 'Waga opisuje skutek błędu; priorytet przyjdzie ze zgłoszeń klientów.' : ''; }
      }
      // ----- confidential -----
      var conf = $('[data-n="conf"]');
      function setConf(on) { st.conf = on; conf.classList.toggle('on', on); conf.setAttribute('aria-checked', String(on)); }
      conf.addEventListener('click', function () { if (st.type === 'security' && st.conf) { PJ.toast('Zadanie bezpieczeństwa jest zawsze poufne', { tone: 'info', icon: 'lock' }); return; } setConf(!st.conf); });
      // ----- media: files, drop, clipboard -----
      var fileIn = $('[data-n="file"]'), drop = $('[data-n="drop"]');
      $('[data-n="pick"]').addEventListener('click', function () { drop.classList.add('is-picking'); drop.querySelector('span').textContent = 'Wybierz pliki w oknie systemowym…'; fileIn.click(); });
      fileIn.addEventListener('change', function () { ups.addFiles(fileIn.files); fileIn.value = ''; drop.classList.remove('is-picking'); drop.querySelector('span').textContent = 'Przeciągnij kolejne pliki albo wklej zrzut ekranu.'; });
      $('[data-n="paste"]').addEventListener('click', function () { ups.readClipboard(); });
      bd.addEventListener('paste', function (e) { if (ups.pasteImages(e.clipboardData && e.clipboardData.items)) e.preventDefault(); });
      ['dragenter', 'dragover'].forEach(function (ev) { drop.addEventListener(ev, function (e) { e.preventDefault(); drop.classList.add('is-over'); }); });
      drop.addEventListener('dragleave', function () { drop.classList.remove('is-over'); });
      drop.addEventListener('drop', function (e) { e.preventDefault(); drop.classList.remove('is-over'); ups.addFiles(e.dataTransfer.files); });
      // ----- create -----
      function syncCreate() {
        // the uploader reports uploads restored from an earlier window while it is still being created
        if (!ups) return;
        bd.querySelectorAll('[data-n="create"], [data-n="create-show"]').forEach(function (b) {
          if (ups.busy()) { b.setAttribute('aria-disabled', 'true'); b.setAttribute('data-tip', 'Trwa przesyłanie załączników: poczekaj albo je wstrzymaj'); }
          else { b.removeAttribute('aria-disabled'); b.removeAttribute('data-tip'); }
        });
      }
      function create(show) {
        var t = title.value.trim();
        if (!t) { title.focus(); title.classList.add('is-err'); PJ.toast('Wpisz tytuł zadania', { tone: 'warn' }); return; }
        if (ups.busy()) return;
        var p = procOf(st.type), f = function (n) { var el = $('[name="' + n + '"]'); return el && !el.closest('[hidden]') && !el.hidden ? el.value : ''; };
        var done = ups.rows().filter(function (r) { return r.phase === 'done'; }), pending = ups.rows().filter(function (r) { return r.phase !== 'done'; });
        var n = local({ key: key, project: st.project, __new: true, type: st.type, title: t, desc: desc.value, proc: p ? p.id : null, step: p ? p.steps[0].id : null, sprint: f('sprint') || null, who: f('who') || null, module: f('module'),
          sev: st.type === 'bug' ? f('sev') : null, prio: f('prio') || $('[name="prio"]').value || null, epic: f('epic') || null, affected: st.affected.slice(), fixIn: st.target.slice(), rels: st.rels.slice(), conf: st.conf,
          resolves: st.rels.filter(function (r) { return r.kind === 'resolves'; }).map(function (r) { return r.target; }), attachments: done.length, created: D.NOW });
        if (!n.resolves.length) delete n.resolves;
        ups.stop();
        PJ.ui.set('newTaskUploads', []);
        w.close();
        seq++;
        created.push(n); TASKS.push(n);
        if (view === 'tablica' && filters.sprint && n.sprint !== filters.sprint && chips) chips.set('sprint', undefined);
        render();
        if (show) showRef('task:' + n.key);
        PJ.toast('Utworzono ' + n.key + ': ' + t + (p ? ' · procedura ' + p.name + ' ' + p.version : '') + (done.length ? ' · ' + done.length + ' ' + PJ.plural(done.length, 'załącznik', 'załączniki', 'załączników') : '') + (pending.length ? ' · ' + pending.length + ' niedokończone przesyłanie zostaje do wznowienia w zadaniu' : ''),
          { undo: function () { n.__gone = true; render(); if (shownRef === 'task:' + n.key) PJ.ctx(null); } });
      }
      $('[data-n="create"]').addEventListener('click', function (e) { if (e.currentTarget.getAttribute('aria-disabled') !== 'true') create(false); });
      $('[data-n="create-show"]').addEventListener('click', function (e) { if (e.currentTarget.getAttribute('aria-disabled') !== 'true') create(true); });
      title.addEventListener('input', function () { title.classList.remove('is-err'); });
      bd.querySelector('.window-close').addEventListener('click', function () { ups.stop(); });
      paintTypes(); paintVers(); paintRels(); syncCreate();
    }
    return w;
  }
  // the toolbar, "+ Nowe" and the palette open the full window on this screen
  PJ.command('new.task', { title: 'Nowe zadanie', icon: 'board', run: function () { openNewTask(); } });
  PJ.registerMenu('new', function () {
    return [{ header: 'Nowe' }, { label: 'Zadanie', icon: 'board', run: function () { openNewTask(); } }, { label: 'Zgłoszenie klienta', icon: 'briefcase', href: 'p15-sla.html?scene=nowe' },
      { label: 'Element danych', icon: 'database', run: function () { PJ.newItem('item'); } }, { label: 'Sprawa PSIRT', icon: 'shield-alert', run: function () { PJ.newItem('psirt'); } },
      { sep: true }, { label: 'Projekt', icon: 'folder', href: 'p35-nowy-projekt.html' }];
  });

  // =============================================================================
  // Toolbar: index freshness with its lag, task types (link to P04), attachment storage (window)
  // =============================================================================
  // revisions of the task index: the source moved on by two changes the index has not applied yet
  var IDX = { at: '2026-12-03T10:29', sec: 40, source: 4182, applied: 4180 };
  function idxLag() { return Math.max(0, IDX.source - IDX.applied); }
  function idxHtml() {
    var lag = idxLag();
    return '<button class="p05-idx' + (lag ? ' is-lag' : '') + '" type="button" data-p05-idx aria-haspopup="menu" data-tip-wide data-tip="' + esc('Indeks zadań: ' + F.dt(IDX.at) + (lag ? ' · zmiany oczekujące na indeks: ' + lag : ' · aktualny')) + '"><i class="p05-idx-dot"></i><span class="p05-idx-t">Indeks </span><span class="p05-idx-time">' + IDX.at.slice(11) + '</span>' + (lag ? '<b class="p05-idx-n">+' + lag + '</b>' : '') + '</button>';
  }
  function paintIdx() { var b = doc.querySelector('[data-p05-idx]'); if (b) b.outerHTML = idxHtml(); }
  function applyIdx() { IDX.applied = IDX.source; IDX.at = D.NOW; IDX.sec = 0; paintIdx(); }
  // the background indexer applies the waiting changes (a process, so it may take its time)
  setTimeout(function () { if (idxLag()) { IDX.applied++; paintIdx(); setTimeout(function () { if (idxLag()) applyIdx(); }, 4000); } }, 6000);
  var USAGE = { total: 1.84e9, files: 312, free: 412e9, disk: 1e12, node: 'helios', missing: 0,
    largest: [['zrzut-pamieci-import-opc.dmp', 'NA-231', 180e6], ['nagranie-agent-eksplorator-ustawienia.webm', 'NA-233', 96e6], ['nagranie-runda1-e2e-import.webm', 'NA-231', 61e6], ['makieta-gora-szafy-v4.fig', 'NA-228', 44e6], ['arkusz-serwerownia-B-2026-11.xlsx', 'NA-231', 38e6]],
    perTask: [['NA-231', 5, 279.6e6], ['NA-233', 14, 214e6], ['NA-226', 21, 140e6], ['NA-228', 9, 88e6], ['NA-219', 3, 12e6]] };
  function usageWindow() {
    var u = USAGE;
    PJ.window({ title: 'Zajętość załączników · ' + P.name, icon: 'paperclip', size: 'lg',
      body: '<div class="pj-kpis p05u-kpis"><div class="pj-kpi"><span class="pj-kpi-label">Zapisane oryginały</span><span class="pj-kpi-value">' + F.bytes(u.total) + '</span><span class="pj-kpi-sub">każdy plik liczony raz (SHA-256)</span></div>' +
        '<div class="pj-kpi"><span class="pj-kpi-label">Pliki</span><span class="pj-kpi-value">' + u.files + '</span><span class="pj-kpi-sub">zadania, komentarze, rundy testów</span></div>' +
        '<div class="pj-kpi"><span class="pj-kpi-label">Wolne miejsce na dysku</span><span class="pj-kpi-value">' + F.bytes(u.free) + '</span><span class="pj-kpi-sub">z ' + F.bytes(u.disk) + ' · węzeł ' + esc(u.node) + '</span></div></div>' +
        '<div class="p05u-grid"><section><div class="pj-sec-title">' + icon('paperclip') + 'Największe pliki oryginalne</div><table class="pj-matrix p05u-table"><thead><tr><th>Plik</th><th>Rekord</th><th>Rozmiar</th><th></th></tr></thead><tbody>' +
        u.largest.map(function (r) { return '<tr><td class="p05u-file">' + esc(r[0]) + '</td><td><button class="pj-key" type="button" data-p05u-task="' + r[1] + '">' + r[1] + '</button></td><td>' + F.bytes(r[2]) + '</td><td><button class="pj-icon-btn is-sm" type="button" data-p05u-dl="' + esc(r[0]) + '" aria-label="Pobierz oryginał" data-tip="Pobierz oryginał">' + icon('download') + '</button></td></tr>'; }).join('') + '</tbody></table></section>' +
        '<section><div class="pj-sec-title">' + icon('list') + 'Zajętość według zadań</div><table class="pj-matrix p05u-table"><thead><tr><th>Zadanie</th><th>Pliki</th><th>Rozmiar</th></tr></thead><tbody>' +
        u.perTask.map(function (r) { return '<tr><td><button class="pj-key" type="button" data-p05u-task="' + r[0] + '">' + r[0] + '</button> <span class="pj-muted">' + esc((D.task(r[0]) || {}).title || '') + '</span></td><td>' + r[1] + '</td><td>' + F.bytes(r[2]) + '</td></tr>'; }).join('') + '</tbody></table></section></div>' +
        '<p class="p05u-note">Suma projektu liczy każdy oryginał raz. Sumy zadań obejmują historyczne i zarchiwizowane załączniki, więc plik współdzielony może wystąpić w kilku zadaniach. Automatyczna retencja ani usuwanie nie są włączone.</p>',
      onOpen: function (bd) {
        bd.addEventListener('click', function (e) {
          var t = e.target.closest('[data-p05u-task]'), dl = e.target.closest('[data-p05u-dl]');
          if (t) { PJ.closeWindow(); showRef('task:' + t.getAttribute('data-p05u-task')); }
          else if (dl) PJ.toast('Pobieranie oryginału: ' + dl.getAttribute('data-p05u-dl') + '. Pozostaw stronę otwartą.', { icon: 'download' });
        });
      } });
  }
  function typeItems() {
    return (TYPES_OF[P.type] || ['task']).map(function (t) {
      var p = procOf(t);
      return { label: D.typeLabel[t], icon: typeIcon(t), end: p ? p.name + ' ' + p.version : 'bez procedury', run: function () { if (p) PJ.procDiagram(p.id, p.steps[0].id); else PJ.toast('Epik nie ma procedury: grupuje zadania', { tone: 'info' }); } };
    }).concat([{ sep: true }, { note: 'Typ wybiera procedurę z wersją. Zmiana dotyczy tylko nowych zadań.' }, { label: 'Typy i procedury w Ustawieniach projektu', icon: 'settings', href: 'p04-ustawienia.html?scene=procedury' + (P.id === 'nextapp' ? '' : '&projekt=' + P.id) }]);
  }
  // the secondary tools of the module live in one "⋯" of the toolbar: task types (to P04) and attachment storage
  PJ.registerMenu('p05-view', function () {
    return [{ header: 'Zadania · ' + P.name }, { label: 'Typy zadań i procedury', icon: 'layers', items: [{ header: 'Typy zadań · ' + P.name }].concat(typeItems()) },
      { label: 'Zajętość załączników…', icon: 'paperclip', end: F.bytes(USAGE.total), run: usageWindow }, { sep: true },
      { label: 'Indeks zadań: ' + (idxLag() ? idxLag() + ' w kolejce' : 'aktualny'), icon: 'refresh', run: function () { var b = doc.querySelector('[data-p05-idx]'); if (b) b.click(); } }];
  });
  doc.addEventListener('click', function (e) {
    var t = e.target.closest && e.target.closest('[data-p05-idx]');
    if (!t) return;
    var lag = idxLag();
    PJ.menu(t, [{ header: 'Indeks zadań' }, { note: 'Ostatnia aktualizacja ' + F.dt(IDX.at) + (IDX.sec ? ':' + IDX.sec : '') + '. Rewizja źródła ' + IDX.source + ', zastosowana ' + IDX.applied + '.' },
      { note: lag ? 'Zmiany oczekujące na indeks: ' + lag + '. Wyszukiwanie i filtry mogą ich jeszcze nie widzieć.' : 'Indeks jest aktualny: filtry i wyszukiwanie widzą wszystkie zmiany.' },
      { sep: true }, { label: lag ? 'Zastosuj teraz' : 'Sprawdź ponownie', icon: 'refresh', run: function () { var was = lag; applyIdx(); PJ.toast(was ? 'Indeks zadań zaktualizowany: zastosowano ' + was + ' ' + PJ.plural(was, 'zmianę', 'zmiany', 'zmian') : 'Indeks zadań jest aktualny', { tone: 'info' }); } }], { align: 'end' });
  });

  // =============================================================================
  // View switch, scope and toolbar
  // =============================================================================
  function setView(v, first) {
    view = v;
    q('views').querySelectorAll('[data-view]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-view') === v); b.setAttribute('aria-pressed', String(b.getAttribute('data-view') === v)); });
    var mark = first && op ? op : v;
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === mark); });
    doc.body.setAttribute('data-scene', mark);
    if (!first) { try { history.replaceState(null, '', location.pathname.split('/').pop() + '?scene=' + v + (sc.param('projekt') ? '&projekt=' + sc.param('projekt') : '')); } catch (err) { /* file:// without history */ } }
    q('primary').innerHTML = v === 'backlog' ? '<button class="btn btn-primary" type="button" data-p05-start>' + icon('sprint') + '<span class="pj-btn-text">Zaplanuj Sprint 50</span></button>'
      : '<button class="btn btn-primary" type="button" data-cmd="new.task">' + icon('plus') + '<span class="pj-btn-text">Nowe zadanie</span></button>';
    q('tools').innerHTML = '<span class="p05-tools">' + idxHtml() +
      (v === 'lista' ? '<button class="btn btn-ghost btn-sm" type="button" data-p05-group aria-haspopup="menu">' + icon('layers') + (grouped ? 'Grupuj: krok' : 'Bez grupowania') + '</button><button class="pj-icon-btn" type="button" data-p05-cols aria-label="Kolumny" data-tip="Kolumny" aria-haspopup="menu">' + icon('columns') + '</button>' : '') +
      '<button class="pj-icon-btn" type="button" data-menu="p05-view" data-menu-align="end" aria-label="Typy zadań i zajętość załączników" data-tip="Typy zadań, zajętość załączników" aria-haspopup="menu">' + icon('more') + '</button></span>';
    q('search').value = query;
    table = null;
    body.innerHTML = '';
    buildChips();
    render();
  }
  q('views').addEventListener('click', function (e) { var b = e.target.closest('[data-view]'); if (b) setView(b.getAttribute('data-view')); });
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-p05-group], [data-p05-cols]');
    if (!b) return;
    if (b.hasAttribute('data-p05-cols')) { if (table) table.columnsMenu(b); return; }
    PJ.menu(b, [{ header: 'Grupowanie' }, { label: 'Krok procedury', checked: grouped, run: function () { setGrouped(true); } }, { label: 'Bez grupowania', checked: !grouped, run: function () { setGrouped(false); } }]);
  });
  function setGrouped(v) { grouped = v; PJ.ui.set('grouped', v); setView('lista'); }
  // scope of a project with subprojects: its own tasks or the whole tree
  if (WITH_CHILDREN) {
    var scope = doc.createElement('div');
    scope.className = 'segmented p05-scope';
    scope.setAttribute('role', 'group'); scope.setAttribute('aria-label', 'Zakres');
    scope.innerHTML = '<button type="button" data-scope="own">Ten projekt</button><button type="button" data-scope="all">Z podprojektami</button>';
    q('views').after(scope);
    var paintScope = function () { scope.querySelectorAll('[data-scope]').forEach(function (b) { var on = (b.getAttribute('data-scope') === 'all') === scopeAll; b.classList.toggle('active', on); b.setAttribute('aria-pressed', String(on)); }); };
    scope.addEventListener('click', function (e) { var b = e.target.closest('[data-scope]'); if (!b) return; scopeAll = b.getAttribute('data-scope') === 'all'; PJ.ui.set('scope', scopeAll); loadData(); paintScope(); setView(view); });
    paintScope();
  }

  // =============================================================================
  // Start
  // =============================================================================
  // a project without sprints has no backlog view
  if (!HAS_SPRINTS) { var bb = q('views').querySelector('[data-view="backlog"]'); if (bb) bb.remove(); }
  setView(view, true);
  // operation scenes: the window over the view that leads to it
  function firstTask(fn) { return TASKS.filter(function (t) { return liveTask(t) && fn(t); })[0]; }
  if (op === 'nowe') openNewTask(P.id === 'nextapp' ? NEW_PRESET : {});
  else if (op === 'usun') {
    var del = entityOf('task:NA-231') && P.id === 'nextapp' ? D.task('NA-231') : firstTask(function () { return true; });
    if (del) { if (table) table.activate('task:' + del.key, { open: false, scroll: true }); showRef('task:' + del.key); deleteWindow('task:' + del.key); }
  } else if (op === 'przenies') {
    var mv = P.id === 'nextapp' ? D.task('NA-221') : firstTask(function (t) { return !t.local; });
    if (mv) { showRef('task:' + mv.key); transferWindow('task:' + mv.key, P.id === 'nextapp' ? 'wd' : ''); }
  }
})();
