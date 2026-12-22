// ===== File: p28.js - P28 Kosz i usuwanie: the project trash, the organisation trash of projects and the ONE deletion window of the set =====
// The deletion window is the shared PJ.effectsWindow (pj.js): what disappears (numbers from the data), what stays, whether and until
// when it can be undone, the legal locks with their reason. An irreversible deletion asks for the name; a reversible one (moving an
// element to the trash, PJ.deleteItemWindow) needs no typing and ends in a toast with "Cofnij".
// Scenes: kosz | usun-element (window for "Specyfikacja funkcjonalna NextApp 2.5.pdf") | usun-projekt (Przetargi 2026, signed in as
// its owner MK; ?projekt=<id> for another project) | blokada (NextApp: CRA evidence and open PSIRT cases, archive offered instead).
// The trashed objects, retention, graph facts, chats and documents come from PJ_DATA (trash, orgTrash, retention, items[].graphFacts).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  if (sc.scene === 'usun-projekt') {
    var target = D.project(sc.param('projekt') || 'przetargi') || D.project('przetargi');
    PJ.setMe(target.pm);
    if (PJ.project().id !== target.id) PJ.setProject(target.id);
  } else if ((sc.scene === 'blokada' || sc.scene === 'usun-element') && PJ.project().id !== 'nextapp') PJ.setProject('nextapp');
  function q(k) { return doc.querySelector('[data-p28="' + k + '"]'); }

  // =============================================================================
  // Data of the trash (PJ_DATA): retention, graph facts, the trashed objects
  // =============================================================================
  var LOCAL = {
    trashDays: D.retention.trash, orgTrashDays: D.retention.orgTrash, craYears: D.retention.craYears,
    linkedTasks: D.linkedTasks, trash: D.trash, orgTrash: D.orgTrash,
    chats: {}, docs: {}
  };
  Object.keys(D.projectCounts).forEach(function (k) { LOCAL.chats[k] = D.projectCounts[k].chats; LOCAL.docs[k] = D.projectCounts[k].docs; });
  var KIND_LABEL = { item: 'Element danych', task: 'Zadanie', doc: 'Dokument', project: 'Projekt' };

  // =============================================================================
  // Time and numbers
  // =============================================================================
  var todayMin = D.time.toMin(D.NOW.slice(0, 10));
  function isoOf(min) { return new Date(min * 60000).toISOString().slice(0, 10); }
  function expiry(at, daysKept) { return isoOf(D.time.toMin(at.slice(0, 10)) + (daysKept || LOCAL.trashDays) * 1440); }
  function left(r) { return Math.round((D.time.toMin(expiry(r.at, r.kind === 'project' ? LOCAL.orgTrashDays : LOCAL.trashDays)) - todayMin) / 1440); }
  function leftText(n) { return n <= 0 ? 'znika dziś' : 'zostało ' + n + ' ' + PJ.plural(n, 'dzień', 'dni', 'dni'); }
  function graphFacts(it) { return ['bez-grafu', 'pominiete', 'blad', 'czeka'].indexOf(it.state) >= 0 ? 0 : D.graphFactsOf(it); }
  function fmtFull(iso) { var p = iso.split('-'); return p[2] + '.' + p[1] + '.' + p[0]; }
  function iconOf(r) {
    if (r.kind === 'project') return D.types[r.type].icon;
    if (r.kind === 'task') return { feature: 'zap', bug: 'bug', tech: 'settings' }[r.type] || 'board';
    if (r.kind === 'doc') return 'book';
    return (D.itemTypes[r.type] || D.itemTypes.file).icon;
  }

  // =============================================================================
  // The ONE deletion window: target, what disappears, what stays, undo, legal locks, optional name confirmation
  // =============================================================================
  var effectsWindow = PJ.effectsWindow;
  function foot(cancel, extra, go) { return '<button class="btn btn-ghost" type="button" data-window-close>' + (cancel || 'Anuluj') + '</button>' + (extra || '') + (go || ''); }

  // ----- moving a live data element to the trash: the shared window, here the trash table gets the new row -----
  function deleteElementWindow(it) {
    var until = expiry(D.NOW);
    return PJ.deleteItemWindow(it, { onConfirm: function () {
      var r = { id: 'x-' + it.id, kind: 'item', type: it.type, name: it.name, from: it.from, pages: it.pages, bytes: it.bytes, chunks: it.chunks, facts: graphFacts(it), cited: it.cited, tasks: LOCAL.linkedTasks[it.id] || [], by: D.me, at: D.NOW, why: 'usunięte z Danych' };
      setView('projekt');
      tables.projekt.addRows([r], { top: true, flash: true });
      afterChange();
      PJ.toast('Przeniesiono do kosza: ' + it.name + ' · do ' + fmtFull(until), { icon: 'trash', undo: function () { removeRows('projekt', [r]); } });
    } });
  }

  // ----- permanent deletion from the trash (irreversible: the name) -----
  function purgeWindow(rows, viewName) {
    var one = rows.length === 1 ? rows[0] : null, p = PJ.project();
    var name = one ? one.name : viewName === 'org' ? 'kosz organizacji' : p.name;
    var chunks = rows.reduce(function (s, r) { return s + (r.chunks || 0); }, 0), facts = rows.reduce(function (s, r) { return s + (r.facts || 0); }, 0), cited = rows.reduce(function (s, r) { return s + (r.cited || 0); }, 0);
    var tasks = rows.filter(function (r) { return r.kind === 'task'; }), items = rows.filter(function (r) { return r.kind === 'item'; }), docs = rows.filter(function (r) { return r.kind === 'doc'; }), projs = rows.filter(function (r) { return r.kind === 'project'; });
    var gone = [];
    if (items.length) gone.push(['database', '<b>' + items.length + '</b> ' + PJ.plural(items.length, 'element danych', 'elementy danych', 'elementów danych') + ' z oryginałami', F.int(chunks) + ' ' + PJ.plural(chunks, 'fragment', 'fragmenty', 'fragmentów') + ' i ' + F.int(facts) + ' ' + PJ.plural(facts, 'fakt', 'fakty', 'faktów') + ' grafu trzymanych w koszu']);
    if (tasks.length) gone.push(['board', '<b>' + tasks.length + '</b> ' + PJ.plural(tasks.length, 'zadanie', 'zadania', 'zadań') + ': ' + tasks.map(function (t) { return '<span class="pj-key">' + t.key + '</span>'; }).join(', '), 'opis, komentarze i historia kroków; klucze nie wrócą do użytku']);
    if (docs.length) gone.push(['book', '<b>' + docs.length + '</b> ' + PJ.plural(docs.length, 'dokument', 'dokumenty', 'dokumentów') + ' z wersjami', docs.map(function (d) { return esc(d.name); }).join(', ')]);
    if (projs.length) gone.push(['folder', '<b>' + projs.length + '</b> ' + PJ.plural(projs.length, 'projekt', 'projekty', 'projektów') + ' z danymi, wektorami i grafem', projs.map(function (d) { return esc(d.name) + ' (' + F.bytes(d.bytes) + ')'; }).join(', ')]);
    return effectsWindow({
      title: one ? 'Usunąć trwale?' : 'Usunąć trwale ' + rows.length + ' ' + PJ.plural(rows.length, 'pozycję', 'pozycje', 'pozycji') + '?', icon: 'alert',
      target: { icon: one ? iconOf(one) : 'trash', name: one ? one.name : (viewName === 'org' ? 'Kosz organizacji' : 'Kosz projektu ' + p.name), sub: one ? esc(KIND_LABEL[one.kind]) + ' · w koszu od ' + F.date(one.at) + ' · ' + leftText(left(one)) : rows.length + ' ' + PJ.plural(rows.length, 'pozycja', 'pozycje', 'pozycji') },
      intro: '<b>Tego nie da się cofnąć.</b> Kosz to ostatnie miejsce, z którego da się coś odzyskać.',
      gone: gone,
      stays: [cited ? ['message', 'Przypisy w <b>' + cited + '</b> ' + PJ.plural(cited, 'odpowiedzi', 'odpowiedziach', 'odpowiedziach') + ' Chatu', 'zostają z dopiskiem „źródło usunięte”'] : null, ['audit', 'Wpis w dzienniku audytu', 'kto, kiedy i co usunął trwale']].filter(Boolean),
      noLocks: 'Blokady: brak. Nic z tego nie jest dowodem wydania, sprawy PSIRT ani zgłoszenia pod SLA.',
      confirmName: name,
      foot: foot(null, '', '<button class="btn btn-danger" type="button" data-del="go" aria-disabled="true">' + icon('trash') + 'Usuń trwale</button>'),
      onConfirm: function () {
        var vn = viewName || view;
        removeRows(vn, rows);
        PJ.toast('Usunięto trwale: ' + (one ? one.name : rows.length + ' ' + PJ.plural(rows.length, 'pozycja', 'pozycje', 'pozycji')), { tone: 'danger', icon: 'trash' });
      }
    });
  }

  // ----- deleting a project: effects from the data, legal locks (CRA evidence, open PSIRT, SLA evidence), export, the name -----
  function planOf(p) {
    var items = D.itemsOf(p.id), chunks = 0, facts = 0, cited = 0, bytes = 0, members = {};
    // facts in the graph from the one source of TentaGraf numbers (PJ_DATA.graphOf), as in P03 and P04
    facts = D.graphOf(p.id).facts;
    items.forEach(function (it) { chunks += it.chunks || 0; cited += it.cited || 0; bytes += it.bytes || 0; if (it.added.by && it.added.by !== 'auto') members[it.added.by] = 1; });
    members[p.pm] = 1;
    var tasks = D.tasksOf(p.id), openTasks = tasks.filter(function (t) { return t.type !== 'epic' && ['gotowe', 'wydanie'].indexOf(t.step) < 0; }).length, blocks = [];
    var prod = p.id === 'nextapp' || p.id === 'tentaflow' ? p.id : null;
    if (prod) {
      var rel = D.releases.filter(function (r) { return (r.product || 'nextapp') === prod && r.state === 'wydane'; }).sort(function (a, b) { return a.released < b.released ? 1 : -1; });
      var lines = D.lines.filter(function (l) { return l.product === prod && l.supportTo; }).map(function (l) { return l.supportTo; }).sort().reverse();
      if (rel.length) {
        var keep = (+rel[0].released.slice(0, 4) + LOCAL.craYears) + rel[0].released.slice(4), until = lines[0] && lines[0] > keep ? lines[0] : keep;
        blocks.push({ kind: 'cra', icon: 'badge-check', title: 'Dowody wydań: polityka przechowywania do ' + fmtFull(until),
          text: 'Dokumentacja techniczna (' + (prod === 'nextapp' ? D.facts.cra.docsReady + ' z ' + D.facts.cra.docs + ' sekcji dla 2.5' : 'profil CRA w ocenie') + '), SBOM i VEX wydań, deklaracja zgodności i wyniki testów bezpieczeństwa przechowujemy ' + LOCAL.craYears + ' lat od wprowadzenia wydania do obrotu albo przez okres wsparcia, jeśli dłuższy. To polityka organizacji i zobowiązania umowne (wzorem CRA art. 13 ust. 13); jako przepis obejmie wydania wprowadzone od 11.12.2027. Ostatnie wydanie: ' + esc(rel[0].v) + ' z ' + F.date(rel[0].released) + (lines[0] ? '; wsparcie linii do ' + fmtFull(lines[0]) : '') + '.',
          act: prod === 'nextapp' ? '<a class="btn btn-sm" href="p16-zgodnosc.html">' + icon('badge-check') + 'Zgodność CRA</a>' : '' });
      }
    }
    var cases = D.psirt.filter(function (c) { return (c.products || []).indexOf(p.id) >= 0; });
    if (cases.length) blocks.push({ kind: 'psirt', icon: 'shield-alert', title: cases.length === 1 ? 'Otwarta sprawa PSIRT ' + cases[0].key : 'Otwarte sprawy PSIRT: ' + cases.map(function (c) { return c.key; }).join(', '),
      text: cases.map(function (c) { return '<b>' + esc(c.key) + '</b> ' + esc(c.title) + (c.clocks.final ? ' · raport końcowy do ENISA do ' + F.dt(c.clocks.final.due) : c.clocks.report ? '' : ' · ocena w toku'); }).join('<br>') + '<br>Blokada prawna (CRA art. 14, stosowany od 11.09.2026): dopóki sprawa jest otwarta, jej dowody i powiązane wydania muszą zostać; po zamknięciu obowiązuje polityka przechowywania organizacji.',
      act: '<a class="btn btn-sm" href="p12-psirt.html">' + icon('shield-alert') + 'Sprawa PSIRT</a>' });
    if (p.client && p.contract) {
      var k = D.contract(p.contract), tk = D.tickets.filter(function (t) { return t.project === p.id; });
      blocks.push({ kind: 'sla', icon: 'gauge', title: 'Umowa ' + k.id + ' trwa do ' + fmtFull(k.to), text: (tk.length ? tk.length + ' ' + PJ.plural(tk.length, 'otwarte zgłoszenie jest', 'otwarte zgłoszenia są', 'otwartych zgłoszeń jest') + ' dowodem SLA; ' : '') + 'zgłoszenia i raporty SLA przechowujemy przez czas umowy i rozliczeń. Projekt z umową można zarchiwizować po jej zakończeniu.',
        act: '<a class="btn btn-sm" href="p14-umowy.html">' + icon('contract') + 'Umowa</a>' });
    }
    return { items: items.length, chunks: chunks, facts: facts, cited: cited, bytes: bytes, members: Object.keys(members), tasks: tasks.length, openTasks: openTasks, cases: cases.length, tickets: D.tickets.filter(function (t) { return t.project === p.id; }).length, chats: LOCAL.chats[p.id] || 0, docs: LOCAL.docs[p.id] || 0, blocks: blocks };
  }
  function deleteProjectWindow(p) {
    var pl = planOf(p), t = D.types[p.type], until = expiry(D.NOW, LOCAL.orgTrashDays);
    var gone = [['database', '<b>' + F.int(pl.items) + '</b> ' + PJ.plural(pl.items, 'element danych', 'elementy danych', 'elementów danych') + ' (' + F.bytes(pl.bytes) + ')', F.int(pl.chunks) + ' ' + PJ.plural(pl.chunks, 'fragment', 'fragmenty', 'fragmentów') + ' z wektorami, ' + F.int(pl.facts) + ' ' + PJ.plural(pl.facts, 'fakt', 'fakty', 'faktów') + ' w grafie']];
    if (pl.tasks) gone.push(['board', '<b>' + pl.openTasks + '</b> ' + PJ.plural(pl.openTasks, 'otwarte zadanie', 'otwarte zadania', 'otwartych zadań') + ' (' + pl.tasks + ' razem, z historią)', 'kroki procedur, komentarze, powiązania z gałęziami']);
    if (pl.docs) gone.push(['book', '<b>' + pl.docs + '</b> ' + PJ.plural(pl.docs, 'dokument', 'dokumenty', 'dokumentów') + ' z wersjami', 'moduł Dokumentacja']);
    if (pl.chats) gone.push(['message', '<b>' + pl.chats + '</b> ' + PJ.plural(pl.chats, 'rozmowa', 'rozmowy', 'rozmów') + ' w Chacie projektu', 'prywatne rozmowy członków; każdy widział tylko swoje']);
    gone.push(['users', '<b>' + pl.members.length + '</b> ' + PJ.plural(pl.members.length, 'osoba traci', 'osoby tracą', 'osób traci') + ' dostęp', pl.members.map(function (id) { return esc(D.person(id).name); }).join(', ')]);
    if (p.modules.indexOf('ml') >= 0) gone.push(['brain', 'Powiązanie z ML Studio', 'role nadane przez projekt zostaną odebrane; projekt ML zostaje']);
    var expSize = F.bytes(pl.bytes * 0.82);
    var exportHtml = '<section class="p28-sec is-info"><div class="pj-sec-title">' + icon('download') + 'Eksport przed usunięciem</div>' +
      '<div class="p28-export"><button class="toggle on" type="button" role="switch" aria-checked="true" data-p28w="exp" aria-label="Pobierz eksport przed usunięciem"></button><span class="cell-2"><span class="cell-title">Pobierz eksport projektu przed usunięciem</span><span class="cell-sub">ZIP z manifestem SHA-256, około ' + expSize + '; sekrety środowisk wyczyszczone, harmonogramy wyłączone</span></span>' +
      '<button class="btn btn-sm" type="button" data-p28w="exp-now">' + icon('download') + 'Eksportuj teraz</button></div><div class="p28-exp-prog" data-p28w="exp-prog" hidden><span class="pj-progress"><i style="--p:0"></i></span><span data-p28w="exp-text">przygotowanie</span></div></section>';
    return effectsWindow({
      title: 'Usunąć projekt ' + p.name + '?', icon: 'alert',
      target: { icon: t.icon, name: p.name, sub: esc(t.label) + (p.key ? ' · ' + p.key : '') + ' · PM ' + esc(D.person(p.pm).name) },
      intro: 'Projekt trafi na <b>' + LOCAL.orgTrashDays + ' dni</b> do kosza organizacji, potem zniknie trwale razem z plikami, wektorami i grafem.',
      gone: gone,
      stays: [pl.cited ? ['message', 'Przypisy w <b>' + F.int(pl.cited) + '</b> ' + PJ.plural(pl.cited, 'odpowiedzi', 'odpowiedziach', 'odpowiedziach') + ' Chatu innych projektów', 'pytania do kilku źródeł zostają z dopiskiem „źródło usunięte”'] : null,
        ['audit', 'Dziennik audytu organizacji', 'kto, kiedy i co usunął']].filter(Boolean),
      extra: exportHtml,
      undo: { ok: true, title: 'Da się cofnąć do ' + fmtFull(until), text: 'Przez ' + LOCAL.orgTrashDays + ' dni projekt przywraca właściciel albo administrator organizacji (Kosz → Projekty organizacji). Po tym terminie usunięcie jest nieodwracalne.' },
      noLocks: 'Blokady: brak. Projekt nie ma dowodów wydań, spraw PSIRT ani zgłoszeń pod SLA.',
      confirmName: p.name,
      foot: foot(null, '', '<button class="btn btn-danger" type="button" data-del="go" aria-disabled="true">' + icon('trash') + 'Usuń projekt</button>'),
      onOpen: function (bd) {
        var exp = bd.querySelector('[data-p28w="exp"]'), now = bd.querySelector('[data-p28w="exp-now"]');
        exp.addEventListener('click', function () { var on = !exp.classList.contains('on'); exp.classList.toggle('on', on); exp.setAttribute('aria-checked', String(on)); });
        now.addEventListener('click', function () { runExport(bd, p); });
      },
      onConfirm: function (bd) {
        var wantExport = bd.querySelector('[data-p28w="exp"]').classList.contains('on') && !exported[p.id];
        var r = { id: 'xp-' + p.id + '-' + Date.now().toString(36), kind: 'project', type: p.type, name: p.name, from: D.types[p.type].label + ' · ' + pl.items + ' ' + PJ.plural(pl.items, 'element danych', 'elementy danych', 'elementów danych'), items: pl.items, bytes: pl.bytes, by: D.me, at: D.NOW, why: 'usunięty przez właściciela' };
        setView('org');
        tables.org.addRows([r], { top: true, flash: true });
        afterChange();
        PJ.toast((wantExport ? 'Eksport ' + slug(p) + '.zip pobrany. ' : '') + 'Projekt ' + p.name + ' w koszu organizacji do ' + fmtFull(until), { icon: 'trash', undo: function () { removeRows('org', [r]); } });
      }
    });
  }
  var exported = {};
  function slug(p) { return PJ.fold(p.name).replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, ''); }
  function runExport(bd, p) {
    var box = bd.querySelector('[data-p28w="exp-prog"]'), bar = box.querySelector('i'), txt = bd.querySelector('[data-p28w="exp-text"]'), btn = bd.querySelector('[data-p28w="exp-now"]');
    if (exported[p.id]) { PJ.toast('Eksport już pobrany: ' + slug(p) + '.zip', { icon: 'download' }); return; }
    box.hidden = false; btn.setAttribute('aria-disabled', 'true'); btn.setAttribute('data-tip', 'Eksport w toku');
    var steps = ['baza projektu (VACUUM INTO)', 'pliki źródłowe', 'wektory i graf', 'manifest SHA-256'], i = 0;
    function step() {
      if (!bd.isConnected) return;
      bar.style.setProperty('--p', ((i + 1) / steps.length).toFixed(2));
      txt.textContent = steps[i];
      i++;
      if (i < steps.length && !reduce) { setTimeout(step, 450); return; }
      bar.style.setProperty('--p', '1');
      exported[p.id] = true;
      txt.textContent = slug(p) + '.zip gotowy, sumy sprawdzone';
      btn.removeAttribute('data-tip'); btn.removeAttribute('aria-disabled');
      PJ.toast('Eksport gotowy: ' + slug(p) + '.zip', { icon: 'download' });
    }
    step();
  }
  function blockedWindow(p) {
    var pl = planOf(p), t = D.types[p.type], onlyContract = pl.blocks.every(function (b) { return b.kind === 'sla'; });
    return effectsWindow({
      title: 'Nie można usunąć projektu ' + p.name, icon: 'lock',
      target: { icon: t.icon, name: p.name, sub: esc(t.label) + (p.key ? ' · ' + p.key : '') + ' · PM ' + esc(D.person(p.pm).name) },
      intro: (pl.blocks.some(function (b) { return b.kind === 'psirt'; }) ? 'Usunięcie blokuje otwarta sprawa PSIRT (przepis) oraz polityka organizacji i zobowiązania umowne. ' : 'Usunięcie blokuje polityka organizacji i zobowiązania umowne. ') + 'Blokada zdejmie się sama, gdy powody wygasną.',
      blocks: pl.blocks,
      gone: [['database', F.int(pl.items) + ' ' + PJ.plural(pl.items, 'element danych', 'elementy danych', 'elementów danych') + ' (' + F.bytes(pl.bytes) + '), ' + F.int(pl.chunks) + ' ' + PJ.plural(pl.chunks, 'fragment', 'fragmenty', 'fragmentów') + ', ' + F.int(pl.facts) + ' ' + PJ.plural(pl.facts, 'fakt', 'fakty', 'faktów') + ' w grafie',
        [pl.tasks ? pl.openTasks + ' ' + PJ.plural(pl.openTasks, 'otwarte zadanie', 'otwarte zadania', 'otwartych zadań') + ' (' + pl.tasks + ' razem)' : '', pl.tickets ? pl.tickets + ' ' + PJ.plural(pl.tickets, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń') + ' klienta' : '', pl.members.length + ' ' + PJ.plural(pl.members.length, 'osoba', 'osoby', 'osób') + ' z dostępem'].filter(Boolean).join(', ')]],
      extra: onlyContract
        ? '<div class="pj-box is-agent p28-offer"><div class="pj-box-title">' + icon('contract') + 'Najpierw zakończ umowę</div><div class="pj-box-text">Projekt z umową archiwizuje się po jej zakończeniu: okno zakończenia mówi, co stanie się ze zgłoszeniami, instalacjami i dostępem. Zgłoszenia i raporty SLA zostają jako dowód rozliczeń.</div></div>'
        : '<div class="pj-box is-agent p28-offer"><div class="pj-box-title">' + icon('archive') + 'Zamiast tego: archiwizuj projekt</div><div class="pj-box-text">Projekt staje się tylko do odczytu i znika z list roboczych. Nic nie jest usuwane: dowody wydań zostają przez okres przechowywania' + (pl.cases ? ', a sprawy PSIRT prowadzisz dalej w Organizacja → PSIRT' : '') + '. Archiwizację da się cofnąć w każdej chwili.</div></div>',
      foot: foot('Zamknij', '<button class="btn btn-danger" type="button" aria-disabled="true" data-tip="Zablokowane: ' + esc(pl.blocks.map(function (b) { return b.title; }).join('; ')) + '">' + icon('trash') + 'Usuń trwale</button>',
        onlyContract ? '<a class="btn btn-primary" href="p14-umowy.html?scene=zakoncz">' + icon('contract') + 'Zakończ umowę…</a>' : '<button class="btn btn-primary" type="button" data-del="go">' + icon('archive') + 'Archiwizuj projekt</button>'),
      onConfirm: function () { var was = p.lifecycle; p.lifecycle = 'archived'; PJ.emit && PJ.emit('project', p.id); PJ.toast(p.name + ' zarchiwizowany: tylko do odczytu, dowody zostają', { icon: 'archive', undo: function () { p.lifecycle = was; PJ.toast(p.name + ' znowu aktywny', { tone: 'info' }); } }); }
    });
  }
  function projectDeletion(p) {
    if (p.pm !== D.me) { PJ.toast('Projekt ' + p.name + ' może usunąć jego właściciel (' + D.person(p.pm).name + ') albo administrator organizacji', { tone: 'info', icon: 'lock' }); return null; }
    return planOf(p).blocks.length ? blockedWindow(p) : deleteProjectWindow(p);
  }

  // =============================================================================
  // Tables: project trash and organisation trash
  // =============================================================================
  var body = q('body'), view = 'projekt', tables = {}, hosts = {};
  function whoCell(r) { return '<span class="pj-who">' + PJ.avatar(r.by, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title p28-small">' + esc(D.person(r.by).first) + '</span><span class="cell-sub">' + F.dt(r.at) + '</span></span></span>'; }
  function leftCell(r) {
    var n = left(r), total = r.kind === 'project' ? LOCAL.orgTrashDays : LOCAL.trashDays, tone = n <= 3 ? 'is-warn' : 'is-ok';
    return '<span class="p28-left"><span class="p28-left-t' + (n <= 3 ? ' is-warn' : '') + '" data-tip="Zniknie trwale ' + fmtFull(expiry(r.at, total)) + '">' + leftText(n) + '</span><span class="pj-progress ' + tone + '"><i style="--p:' + Math.max(0, n / total).toFixed(2) + '"></i></span></span>';
  }
  function nameCell(r) {
    return '<span class="cell-ico p28-ico" data-k="' + r.kind + '">' + icon(iconOf(r)) + '</span><span class="cell-2"><span class="cell-title">' + (r.key ? '<span class="pj-key">' + esc(r.key) + '</span> ' : '') + esc(r.name) + '</span><span class="cell-sub">' + esc(r.from) + '</span></span>';
  }
  function effectCell(r) {
    if (r.kind === 'item') return '<span class="p28-small">' + F.int(r.chunks) + ' fragm. · ' + F.int(r.facts) + ' fakt.</span>';
    if (r.kind === 'doc') return '<span class="p28-small">' + r.versions + ' ' + PJ.plural(r.versions, 'wersja', 'wersje', 'wersji') + '</span>';
    if (r.kind === 'project') return '<span class="p28-small">' + r.items + ' elem. · ' + F.bytes(r.bytes) + '</span>';
    return '<span class="pj-muted p28-small">bez historii git</span>';
  }
  function moreCell(r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p28-row" data-ref="' + esc(r.id) + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; }
  function makeTable(name, rows, cols) {
    hosts[name] = doc.createElement('div');
    hosts[name].className = 'p28-host';
    body.appendChild(hosts[name]);
    tables[name] = PJ.table(hosts[name], {
      name: 'kosz-' + name, label: name === 'org' ? 'Projekty w koszu organizacji' : 'Kosz projektu', rows: rows, selectable: true, columns: cols,
      search: function (r) { return r.name + ' ' + (r.key || '') + ' ' + r.from + ' ' + D.person(r.by).name; },
      onOpen: function (r) { showRow(r); },
      foot: function (v, all) {
        var soon = all.filter(function (r) { return left(r) <= 3; }).length;
        return (v.length !== all.length ? '<span>Pokazano <b>' + v.length + '</b> z ' + all.length + '</span><span class="pj-sep-dot"></span>' : '') + '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'pozycja', 'pozycje', 'pozycji') + ' w koszu</span>' +
          (soon ? '<span class="pj-sep-dot"></span><span class="p28-warn">' + soon + ' ' + PJ.plural(soon, 'znika', 'znikają', 'znika') + ' w ciągu 3 dni</span>' : '') + '<span class="pj-spacer"></span>' +
          (name === 'org' ? '<span class="pj-muted">projekty czekają ' + LOCAL.orgTrashDays + ' dni, potem znikają trwale</span>' : '<span class="pj-muted">po ' + LOCAL.trashDays + ' dniach pozycje znikają trwale · </span><a class="pj-link" href="' + (PJ.project().id === 'nextapp' ? 'p04-ustawienia.html' : 'p04-ustawienia.html?projekt=' + PJ.project().id) + '">Retencja</a>');
      },
      empty: function () { return '<div class="pj-empty">' + icon('trash') + '<b>Kosz jest pusty</b><span>' + (name === 'org' ? 'Żaden projekt organizacji nie czeka na trwałe usunięcie.' : 'Usunięte elementy danych, zadania i dokumenty projektu ' + esc(PJ.project().name) + ' czekają tu ' + LOCAL.trashDays + ' dni.') + '</span></div>'; },
      bulk: [{ label: 'Przywróć', icon: 'restore', run: function (rs) { restore(name, rs); } }, { label: 'Usuń trwale', icon: 'trash', danger: true, run: function (rs) { purgeWindow(rs, name); } }]
    });
  }
  makeTable('projekt', (LOCAL.trash[PJ.project().id] || []).slice(), [
    { key: 'name', label: 'Nazwa', flex: 200, ideal: 300, grow: 3, priority: 1, sort: function (r) { return r.name; }, render: nameCell },
    { key: 'kind', label: 'Rodzaj', width: 120, priority: 2, sort: function (r) { return KIND_LABEL[r.kind]; }, render: function (r) { return '<span class="p28-small">' + KIND_LABEL[r.kind] + '</span>'; } },
    { key: 'by', label: 'Usunął', width: 150, priority: 1, sort: function (r) { return r.at; }, render: whoCell },
    { key: 'left', label: 'Zostało', width: 150, priority: 1, sort: function (r) { return left(r); }, render: leftCell },
    { key: 'effect', label: 'Zawartość', width: 150, priority: 4, sort: false, render: effectCell },
    { key: 'more', label: '', width: 36, priority: 1, sort: false, render: moreCell }
  ]);
  makeTable('org', LOCAL.orgTrash.slice(), [
    { key: 'name', label: 'Projekt', flex: 200, ideal: 300, grow: 3, priority: 1, sort: function (r) { return r.name; }, render: nameCell },
    { key: 'by', label: 'Usunął', width: 150, priority: 1, sort: function (r) { return r.at; }, render: whoCell },
    { key: 'left', label: 'Zostało', width: 150, priority: 1, sort: function (r) { return left(r); }, render: leftCell },
    { key: 'effect', label: 'Zawartość', width: 160, priority: 3, sort: false, render: effectCell },
    { key: 'more', label: '', width: 36, priority: 1, sort: false, render: moreCell }
  ]);
  function rowOf(id) { return tables.projekt.row(id) || tables.org.row(id); }
  function viewOfRow(r) { return r.kind === 'project' ? 'org' : 'projekt'; }
  function removeRows(name, rows) {
    var ids = {};
    rows.forEach(function (r) { ids[r.id] = 1; });
    tables[name].setRows(tables[name].all().filter(function (r) { return !ids[r.id]; }));
    if (ids[tables[name].active()]) PJ.ctx(null);
    afterChange();
  }
  function restore(name, rows) {
    var before = tables[name].all().slice();
    removeRows(name, rows);
    tables[name].clearSelection();
    var one = rows.length === 1 ? rows[0] : null;
    PJ.toast('Przywrócono: ' + (one ? one.name : rows.length + ' ' + PJ.plural(rows.length, 'pozycja', 'pozycje', 'pozycji')) + (one && one.kind === 'item' ? ' (z fragmentami, wektorami i grafem)' : one && one.kind === 'project' ? ' (aktywny, członkowie odzyskali dostęp)' : ''), { icon: 'restore', undo: function () { tables[name].setRows(before); afterChange(); } });
  }

  // ----- context panel of a trashed object -----
  function showRow(r) {
    var n = left(r), total = r.kind === 'project' ? LOCAL.orgTrashDays : LOCAL.trashDays;
    var back = r.kind === 'item' ? 'Plik, streszczenie, ' + F.int(r.chunks) + ' ' + PJ.plural(r.chunks, 'fragment', 'fragmenty', 'fragmentów') + ' z wektorami i ' + F.int(r.facts) + ' ' + PJ.plural(r.facts, 'fakt', 'fakty', 'faktów') + ' w grafie; bez ponownego przetwarzania.' + (r.cited ? ' Przypisy w ' + r.cited + ' ' + PJ.plural(r.cited, 'odpowiedzi', 'odpowiedziach', 'odpowiedziach') + ' odzyskają źródło.' : '')
      : r.kind === 'task' ? 'Zadanie ' + r.key + ' z opisem, komentarzami i krokiem procedury, w którym było.' : r.kind === 'doc' ? 'Dokument ze wszystkimi wersjami (' + r.versions + ').' : 'Projekt z danymi, modułami i członkami; ' + r.items + ' elementów danych.';
    PJ.ctx({ type: 'W koszu · ' + KIND_LABEL[r.kind], icon: iconOf(r), key: r.key || '', title: r.name, sub: PJ.st(n <= 3 ? 'warn' : 'muted', leftText(n)) + '<span>do ' + fmtFull(expiry(r.at, total)) + '</span>',
      menu: function () { return rowMenu(r); },
      tabs: [{ id: 'kosz', label: 'W koszu', render: function () {
        return '<dl class="pj-props"><dt>Usunął</dt><dd>' + PJ.who(r.by, { size: 'sm' }) + '</dd><dt>Usunięto</dt><dd>' + F.dt(r.at) + '</dd><dt>Powód</dt><dd>' + esc(r.why || '-') + '</dd><dt>Zniknie trwale</dt><dd>' + fmtFull(expiry(r.at, total)) + ' (' + leftText(n) + ')</dd><dt>Skąd</dt><dd>' + esc(r.from) + '</dd></dl>' +
          '<div class="pj-box"><div class="pj-box-title">' + icon('restore') + 'Co wróci po przywróceniu</div><div class="pj-box-text">' + esc(back) + '</div></div>' +
          '<div class="pj-actions"><button class="btn btn-sm btn-primary" type="button" data-p28-do="restore" data-id="' + esc(r.id) + '">' + icon('restore') + 'Przywróć</button><button class="btn btn-sm btn-danger" type="button" data-p28-do="purge" data-id="' + esc(r.id) + '">' + icon('trash') + 'Usuń trwale…</button></div>';
      } }] });
  }
  function rowMenu(r) {
    var name = viewOfRow(r);
    return [{ header: r.name }, { label: 'Przywróć', icon: 'restore', run: function () { restore(name, [r]); } }, { label: 'Pokaż szczegóły', icon: 'panel-right', run: function () { tables[name].activate(r.id, { open: false }); showRow(r); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/kosz/' + r.id, 'Link do pozycji w koszu skopiowany'); } }, { sep: true },
      { label: 'Usuń trwale…', icon: 'trash', danger: true, run: function () { purgeWindow([r], name); } }];
  }
  PJ.registerMenu('p28-row', function (anchor, id) { var r = rowOf(id); return r ? rowMenu(r) : []; });
  PJ.registerMenu('p28-delete', function () {
    return [{ header: 'Usuń projekt' }].concat(D.projects.map(function (p) {
      var blocked = planOf(p).blocks.length, mine = p.pm === D.me;
      return { label: p.fullName, icon: D.types[p.type].icon, end: !mine ? 'właściciel: ' + D.person(p.pm).first : blocked ? 'zablokowane' : '', run: function () { projectDeletion(p); } };
    })).concat([{ sep: true }, { note: 'Usunąć projekt może jego właściciel albo administrator organizacji. Projekty z dowodami CRA, sprawą PSIRT albo umową klienta są zablokowane.' }]);
  });
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-p28-do], [data-p28="purge-all"]');
    if (!b) return;
    if (b.getAttribute('data-p28') === 'purge-all') { var all = tables.projekt.all(); if (all.length) purgeWindow(all.slice(), 'projekt'); return; }
    var r = rowOf(b.getAttribute('data-id'));
    if (!r) return;
    if (b.getAttribute('data-p28-do') === 'restore') restore(viewOfRow(r), [r]); else purgeWindow([r], viewOfRow(r));
  });

  // =============================================================================
  // Toolbar: view switch, chips, search, retention note, the action of the view
  // =============================================================================
  var chips = null;
  function afterChange() {
    var t = tables[view], all = t.all(), soon = all.filter(function (r) { return left(r) <= 3; }).length;
    q('meta').textContent = view === 'org' ? 'kosz organizacji · ' + LOCAL.orgTrashDays + ' dni' : 'kosz ' + PJ.project().name + ' · ' + LOCAL.trashDays + ' dni' + (soon ? ' · ' + soon + ' wkrótce znika' : '');
    var act = q('action');
    act.innerHTML = view === 'org' ? '<button class="btn" type="button" data-menu="p28-delete" data-menu-align="end" aria-haspopup="menu">' + icon('trash') + '<span class="pj-btn-text">Usuń projekt…</span></button>'
      : '<button class="btn" type="button" data-p28="purge-all"' + (all.length ? '' : ' aria-disabled="true" data-tip="Kosz jest pusty"') + '>' + icon('trash') + '<span class="pj-btn-text">Opróżnij kosz</span></button>';
    buildChips();
  }
  function buildChips() {
    var host = q('chips'), fresh = host.cloneNode(false);
    host.replaceWith(fresh);
    var t = tables[view], rows = t.all(), by = {};
    rows.forEach(function (r) { by[r.by] = (by[r.by] || 0) + 1; });
    var defs = [{ key: 'kto', label: 'Usunął', icon: 'user', pinned: view === 'org', options: Object.keys(by).map(function (id) { return { v: id, label: D.person(id).name, count: by[id] }; }) }];
    if (view === 'projekt') defs.unshift({ key: 'rodzaj', label: 'Rodzaj', icon: 'layers', pinned: true, options: ['item', 'task', 'doc'].map(function (k) { return { v: k, label: KIND_LABEL[k], count: rows.filter(function (r) { return r.kind === k; }).length }; }) });
    chips = PJ.filterChips(fresh, { name: 'kosz:' + view, defs: defs, onChange: function (v) { t.setFilter(filterFn(v)); } });
    t.setFilter(filterFn(chips.values()));
  }
  function filterFn(v) { return function (r) { return (!v.rodzaj || r.kind === v.rodzaj) && (!v.kto || r.by === v.kto); }; }
  function setView(v) {
    view = v;
    PJ.ui.set('view', v);
    Object.keys(hosts).forEach(function (k) { hosts[k].hidden = k !== v; });
    doc.querySelectorAll('[data-p28="views"] button').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-view') === v); b.setAttribute('aria-pressed', String(b.getAttribute('data-view') === v)); });
    PJ.ctx(null);
    PJ.setHomeTab({ title: v === 'org' ? 'Kosz organizacji' : 'Kosz', icon: 'trash' });
    tables[v].fit();
    afterChange();
  }
  q('views').addEventListener('click', function (e) { var b = e.target.closest('[data-view]'); if (b) setView(b.getAttribute('data-view')); });
  q('search').addEventListener('input', function (e) { tables.projekt.setSearch(e.target.value); tables.org.setSearch(e.target.value); });
  PJ.on('project', function (p) { tables.projekt.setRows((LOCAL.trash[p.id] || []).slice()); PJ.ctx(null); afterChange(); });

  // =============================================================================
  // Scenes
  // =============================================================================
  setView(sc.scene === 'kosz' && !sc.param('scene') ? PJ.ui.get('view', 'projekt') : 'projekt');
  if (sc.scene === 'usun-element') deleteElementWindow(D.item('d-spec'));
  else if (sc.scene === 'usun-projekt') projectDeletion(PJ.project());
  else if (sc.scene === 'blokada') blockedWindow(D.project('nextapp'));
})();
