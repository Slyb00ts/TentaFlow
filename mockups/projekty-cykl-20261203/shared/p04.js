// ===== File: p04.js - P04 Ustawienia projektu: sections on the left; basics with inheritance, modules, members and functions, data and search, task types, tags, working calendar, integrations, retention, export =====
// Every change applies at once and offers "Cofnij" in a toast; there is no "Zapisz". Exceptions kept from the current Projekty: the two
// TentaGraf switches save on their own after a window with the cost, and changing inheritance shows the difference before it applies.
// Switching a module changes PJ.project().modules and calls PJ.setProject(id), so the project panel shows or hides it in the same frame.
// Legal locks (założenia 2.1): Bezpieczeństwo and Zgodność CRA cannot be switched off in a product with an open PSIRT case or a support
// line in its support period; a module that such a locked one depends on is locked the same way. A module showing another
// application's data (Szanse, Oferty: Sprzedaż; Finanse: Rozliczenia) is dimmed with a hint without that application.
// Scenes: moduly | ml | wylacz | blokada | narzedzia | bez-rozliczen | podstawowe | dziedziczenie | dostep (WD) | czlonkowie | zapros | dane | procedury |
// tagi | kalendarz | eksport. ?projekt=<id> picks the project.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var SCENE_PROJECT = { wylacz: 'tentaflow', ml: 'nextapp', blokada: 'nextapp', narzedzia: 'nextapp', 'bez-rozliczen': 'wd', dziedziczenie: 'ec', dostep: 'wd' };
  // a scene picks its project unless the address names one (?projekt=)
  if (SCENE_PROJECT[sc.scene] && !new URLSearchParams(location.search).has('projekt') && PJ.project().id !== SCENE_PROJECT[sc.scene]) PJ.setProject(SCENE_PROJECT[sc.scene]);
  var TODAY = D.NOW.slice(0, 10);

  var SECTIONS = [
    ['podstawowe', 'Podstawowe', 'file-text'], ['moduly', 'Moduły', 'layers'], ['dostep', 'Dostęp i role', 'users'], ['dane', 'Dane i wyszukiwanie', 'search-text'],
    ['typy', 'Typy zadań', 'workflow'], ['tagi', 'Tagi', 'tag'], ['kalendarz', 'Kalendarz pracy', 'calendar'], ['integracje', 'Integracje', 'plug'], ['retencja', 'Retencja', 'archive'], ['eksport', 'Eksport', 'download']
  ];
  var SCENE_SECTION = { moduly: 'moduly', ml: 'moduly', wylacz: 'moduly', blokada: 'moduly', narzedzia: 'moduly', 'bez-rozliczen': 'moduly', podstawowe: 'podstawowe', dziedziczenie: 'podstawowe',
    dostep: 'dostep', czlonkowie: 'dostep', zapros: 'dostep', dane: 'dane', procedury: 'typy', tagi: 'tagi', kalendarz: 'kalendarz', eksport: 'eksport' };
  var section = SCENE_SECTION[sc.scene] || 'moduly';
  // applications of the platform (PJ_DATA.apps); the scene "bez-rozliczen" shows an organisation without Rozliczenia
  var APPS = {};
  Object.keys(D.apps).forEach(function (k) { APPS[k] = D.apps[k]; });
  if (sc.scene === 'bez-rozliczen') APPS['Rozliczenia'] = false;
  var M = {};
  D.modules.forEach(function (m) { M[m.id] = m; });
  // założenia 2.1: what a module gives and what stops when it is switched off (its data always stays)
  var GIVES = {
    dane: 'Tabela elementów, przetwarzanie RAG, streszczenia, podgląd.', chat: 'Rozmowa z danymi projektu z przypisami do elementów.', dokumentacja: 'Dokumenty generowane z danych i zatwierdzane.',
    zadania: 'Lista, tablica, procedury, „Moja praca”.', sprinty: 'Planowanie sprintu z pojemnością.', roadmapa: 'Roadmapa produktu albo harmonogram wdrożenia.', czas: 'Ewidencja czasu, szacunek kontra wykonanie.',
    repozytoria: 'GitHub, GitLab: gałęzie, PR/MR, pipeline i commity przy zadaniu.', wydania: 'Linie wsparcia, wydania, bramki, changelog, instalacje u klientów.', testy: 'Runda testów wydania, kolejka „Do weryfikacji”, testy agentowe w GUI.',
    bezpieczenstwo: 'Znaleziska, SBOM, VEX, wyjątki, pentesty. Skany robią nasze usługi, nie dostawca git.', cra: 'Profil CRA, Załącznik I, fazy SSDLC, dokumentacja techniczna, ocena zgodności.',
    sla: 'Umowa z firmą (część serwisowa), plan SLA, zgłoszenia, raport SLA.', szanse: 'Szanse projektu (lista i etapy), wartość ważona, „Przekaż do realizacji”. Dane należą do Sprzedaży.',
    oferty: 'Wersje ofert z kalkulacją, PDF, akceptacja budżetu. Dane Sprzedaży.', aktywnosci: 'Oś e-maili, spotkań, telefonów i zaplanowanych kroków z osobami klienta.',
    finanse: 'Budżet bazowy z oferty, koszty i faktury, marża plan kontra wykonanie. Dane Rozliczeń.', ml: 'Powiązane projekty ML Studio, modele, metryki treningu.', agenci: 'Agenci jako członkowie projektu z funkcją.'
  };
  var STOPS = {
    chat: ['nowe pytania w Chacie projektu (historia rozmów zostaje)'], dokumentacja: ['generowanie i odświeżanie dokumentów'], zadania: ['procedury zadań i kolejki „Moja praca”'],
    sprinty: ['planowanie sprintu i wykres spalania'], roadmapa: ['przeliczanie zobowiązań wobec klientów'], czas: ['ewidencja czasu i przypomnienia'],
    repozytoria: ['webhooki git i synchronizacja gałęzi co 15 min'], wydania: ['bramki wydań i szkice changelogu', 'przypomnienia o końcu wsparcia linii', 'zdarzenia tagów wydań z git'],
    testy: ['przebiegi testów agentowych', 'agent eksplorator'], bezpieczenstwo: ['skany przy każdym push i codzienny skan zależności', 'SBOM przy każdym kandydacie wydania'],
    cra: ['przegląd Załącznika I i terminy dokumentacji'], sla: ['zegary SLA i eskalacje e-mail'], szanse: ['widok szans projektu (szanse zostają w Sprzedaży)'], oferty: ['widok ofert (oferty zostają w Sprzedaży)'],
    aktywnosci: ['oś aktywności w projekcie (aktywności zostają w usłudze Aktywności)'], finanse: ['widok budżetu i kosztów (dane zostają w Rozliczeniach)'], ml: ['synchronizacja uprawnień z ML Studio'], agenci: ['kroki procedur przypisane agentom wracają do ludzi']
  };

  function q(name) { return doc.querySelector('[data-p04="' + name + '"]'); }
  function P() { return PJ.project(); }
  function meId() { return PJ.me().id; }
  function isOn(id) { return P().modules.indexOf(id) >= 0; }
  function toast(t, o) { return PJ.toast(t, o); }
  function saved(text, undo) { toast(text, { undo: undo }); pulseSaved(); }
  function pulseSaved() { var s = q('saved'); s.classList.remove('is-pulse'); void s.offsetWidth; s.classList.add('is-pulse'); }
  function parentOf(p) { return p.parent ? D.project(p.parent) : null; }
  function settingsHref(id, scene) { var a = []; if (id !== 'nextapp') a.push('projekt=' + id); if (scene) a.push('scene=' + scene); return 'p04-ustawienia.html' + (a.length ? '?' + a.join('&') : ''); }

  // =============================================================================
  // Inheritance from the parent (obecne Projekty: inheritModules, inheritTaskTypes, isPrivate): PJ_DATA.projects[].inherit
  // =============================================================================
  var INHERIT = {};
  D.projects.forEach(function (p) { if (p.inherit) INHERIT[p.id] = { modules: p.inherit.modules, types: p.inherit.types, priv: p.inherit.priv }; });
  function inh(p) { return INHERIT[p.id] || null; }
  function modulesInherited(p) { var i = inh(p); return !!(i && i.modules); }

  // =============================================================================
  // Module rules: requirements, dependents, legal locks, application of the data
  // =============================================================================
  function dependentsOf(id) {
    var out = [];
    (function walk(x) { D.modules.forEach(function (m) { if (m.requires === x && out.indexOf(m.id) < 0) { out.push(m.id); walk(m.id); } }); })(id);
    return out;
  }
  function legalLock(id) {
    if (id !== 'bezpieczenstwo' && id !== 'cra') return null;
    var p = P();
    var cases = D.psirt.filter(function (c) { return (c.products || []).indexOf(p.id) >= 0; });
    var lines = D.lines.filter(function (l) { return l.product === p.id && l.supportTo && l.supportTo >= TODAY; });
    if (!cases.length && !lines.length) return null;
    var c = cases[0], parts = [];
    if (c) parts.push('otwarta sprawa PSIRT ' + c.key + (c.clocks && c.clocks.report ? ' (zgłoszenie 72 h do ' + F.dt(c.clocks.report.due) + ')' : ''));
    if (lines.length) parts.push('linie ' + lines.map(function (l) { return l.id; }).join(', ') + ' w okresie wsparcia');
    var short = 'Blokada CRA: ' + [c ? 'sprawa ' + c.key : '', lines.length ? 'linie w okresie wsparcia' : ''].filter(Boolean).join(', ');
    return { text: M[id].label + ' nie da się wyłączyć: ' + parts.join(' i ') + '.', short: short, why: parts.join(' i '), psirt: c ? c.key : null };
  }
  function appMissing(id) { var m = M[id]; return m.app && !APPS[m.app] ? m.app : null; }
  function lockOf(id) {
    if (M[id].always) return { text: 'Dane są zawsze włączone: każdy moduł z nich korzysta.', short: 'Zawsze włączone' };
    var app = appMissing(id);
    if (app) return { text: 'Wymaga aplikacji ' + app + ': ' + M[id].label + ' pokazuje jej dane. Bez niej moduł jest niedostępny; dane wrócą, gdy aplikacja będzie zainstalowana.', short: 'Wymaga aplikacji ' + app, app: app };
    if (modulesInherited(P())) { var par = parentOf(P()); return { text: 'Moduły są dziedziczone z projektu ' + par.name + '. Wyłącz dziedziczenie w sekcji Podstawowe, żeby zmieniać je tutaj.', short: 'Dziedziczone z ' + par.name, inherit: true }; }
    if (!isOn(id)) return null;
    var own = legalLock(id);
    if (own) return own;
    var blocker = dependentsOf(id).filter(function (d) { return isOn(d) && legalLock(d); })[0];
    if (blocker) return { text: 'Od modułu ' + M[id].label + ' zależy ' + M[blocker].label + ', którego nie można wyłączyć (' + legalLock(blocker).why + ').', short: 'Wymagany przez ' + M[blocker].label, via: blocker };
    return null;
  }
  function moduleMeta(id) {
    var p = P(), f = D.facts;
    if (id === 'dane') { var n = D.itemsOf(p.id).length; return F.int(n) + ' ' + PJ.plural(n, 'element', 'elementy', 'elementów'); }
    if (id === 'szanse') { var dl = D.dealsOf(p.id); return dl.length ? dl.length + ' ' + PJ.plural(dl.length, 'szansa', 'szanse', 'szans') + ' w Sprzedaży' : ''; }
    if (id === 'aktywnosci') { var ac = D.activitiesOf(p.id); return ac.length ? ac.length + ' ' + PJ.plural(ac.length, 'aktywność', 'aktywności', 'aktywności') : ''; }
    if (id === 'zadania' && p.id !== 'nextapp') { var tk = D.tasksOf(p.id).length + (p.type === 'utrzymanie' ? D.ticketsOf(p.id).length : 0); return tk ? tk + ' zadań i zgłoszeń' : ''; }
    if (p.id !== 'nextapp') return '';
    return { zadania: f.tasks.open + ' otwartych zadań', bezpieczenstwo: f.security.open + ' otwartych znalezisk', cra: f.cra.missing + ' braki w Załączniku I', wydania: '3 linie wsparcia', testy: f.tasks.verify + ' do weryfikacji', repozytoria: p.repo ? p.repo.url : '' }[id] || '';
  }

  // =============================================================================
  // Section: Moduły
  // =============================================================================
  var servicesOpen = sc.scene === 'narzedzia';
  function toggleHtml(id) {
    var on = isOn(id) && !appMissing(id), lock = lockOf(id);
    return '<button class="toggle' + (on ? ' on' : '') + (lock ? ' is-locked' : '') + '" type="button" role="switch" aria-checked="' + on + '" data-mod-toggle="' + id + '" aria-label="' + esc(M[id].label) + '"' +
      (lock ? ' aria-disabled="true" data-tip="' + esc(lock.text) + '" data-tip-wide' : '') + '></button>';
  }
  function moduleRow(m) {
    var on = isOn(m.id) && !appMissing(m.id), lock = lockOf(m.id), meta = on ? moduleMeta(m.id) : '', deps = dependentsOf(m.id).filter(isOn);
    var tags = (m.requires ? '<span class="p04-tag' + (isOn(m.requires) ? '' : ' is-need') + '">' + icon('link', 'icon-sm') + 'wymaga: ' + esc(M[m.requires].label) + '</span>' : '') +
      (m.app ? '<span class="p04-tag' + (lock && lock.app ? ' is-lock' : '') + '">' + icon('external', 'icon-sm') + (lock && lock.app ? 'brak aplikacji ' + esc(m.app) : 'dane z aplikacji ' + esc(m.app)) + '</span>' : '') +
      (deps.length ? '<span class="p04-tag">' + icon('git-branch', 'icon-sm') + 'zależy: ' + esc(deps.map(function (d) { return M[d].label; }).join(', ')) + '</span>' : '') +
      (lock && !lock.app && !lock.inherit ? '<span class="p04-tag is-lock">' + icon('lock', 'icon-sm') + esc(lock.short) + '</span>' : '');
    var out = '<div class="p04-row p04-mod' + (on ? ' is-on' : '') + (lock && lock.app ? ' is-noapp' : '') + '" data-mod="' + m.id + '" data-search="' + esc(m.label + ' ' + GIVES[m.id] + ' ' + m.group) + '">' +
      '<button class="p04-mod-main" type="button" data-mod-info="' + m.id + '"><span class="p04-mod-ico">' + icon(m.icon) + '</span><span class="cell-2"><span class="p04-mod-name">' + esc(m.label) + (meta ? '<span class="p04-mod-meta">' + esc(meta) + '</span>' : '') + '</span>' +
      '<span class="p04-mod-desc">' + esc(GIVES[m.id]) + '</span>' + (tags ? '<span class="p04-tags">' + tags + '</span>' : '') + '</span></button>' + toggleHtml(m.id) + '</div>';
    if (m.id === 'bezpieczenstwo' && on) out += servicesCard();
    if (lock && lock.psirt && sc.scene === 'blokada' && m.id === 'bezpieczenstwo') out += '<div class="pj-box is-warn p04-lockbox" data-p04="lockbox"><div class="pj-box-title">' + icon('lock') + 'Przełącznik zablokowany</div><div class="pj-box-text">' + esc(lock.text) +
      ' CRA wymaga obsługi podatności przez cały okres wsparcia, więc moduł zostaje włączony, dopóki sprawa jest otwarta, a linie są wspierane.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-entity="psirt:' + lock.psirt + '">' + icon('shield-alert') + 'Pokaż sprawę ' + lock.psirt + '</button><a class="btn btn-sm btn-ghost" href="p08-wydania.html">' + icon('rocket') + 'Linie wsparcia</a></div></div>';
    if (lock && lock.app && isOn(m.id)) out += '<div class="pj-box p04-lockbox p04-appbox"><div class="pj-box-title">' + icon('wallet') + 'Aplikacja ' + esc(lock.app) + ' nie jest zainstalowana</div><div class="pj-box-text">Moduł jest włączony w projekcie, ale bez aplikacji nie ma czego pokazać. Budżet bazowy z oferty zostaje w Sprzedaży, koszty i faktury pojawią się po instalacji Rozliczeń.</div>' +
      '<div class="pj-box-acts"><a class="btn btn-sm" href="p33-finanse.html?scene=bez-rozliczen&projekt=' + P().id + '">' + icon('eye') + 'Jak to wygląda w module</a></div></div>';
    return out;
  }
  function servicesCard() {
    var list = D.securityServices, req = list.filter(function (s) { return !s.optional; }), running = req.filter(function (s) { return s.state === 'dziala'; }), missing = req.filter(function (s) { return s.state !== 'dziala'; });
    var head = '<button class="p04-svc-head" type="button" data-p04="svc-toggle" aria-expanded="' + servicesOpen + '">' + icon('server') + '<b>Wymagane usługi</b><span class="p04-svc-count' + (missing.length ? ' is-warn' : '') + '">' + running.length + ' z ' + req.length + ' działają</span>' +
      (missing.length ? '<span class="p04-svc-miss">brakuje: ' + esc(missing.map(function (s) { return s.label; }).join(', ')) + '</span>' : '') + '<span class="pj-spacer"></span>' + icon('chevron-d', 'p04-svc-chev') + '</button>';
    if (!servicesOpen) return '<div class="p04-svc" data-p04="svc">' + head + '</div>';
    var rows = list.map(function (s) {
      var node = s.node ? D.meshNodes.filter(function (n) { return n.id === s.node; })[0] : null, ok = s.state === 'dziala';
      var tools = s.tools.map(function (t) { return t[0] + ' ' + t[1]; }).join(' + ');
      var detail = ok ? 'węzeł <span class="pj-key">' + esc(node ? node.label : s.node) + '</span> · ' + (s.variant === 'docker' ? 'Docker' : 'natywnie') + ' · ' + esc(tools) + (s.db ? ' · baza z ' + F.dt(s.db) : '') : esc(tools) + ' · ' + esc(s.what);
      return '<div class="p04-svc-row"><span class="p04-svc-ico">' + icon(s.icon) + '</span><span class="cell-2"><span class="p04-svc-name">' + esc(s.label) + (s.optional ? ' <span class="pj-muted">opcjonalna</span>' : '') + '</span><span class="cell-sub">' + detail + '</span></span>' +
        (ok ? PJ.st('ok', 'działa') : s.optional ? PJ.st('muted', 'brak') : PJ.st('warn', 'brak')) + '</div>';
    }).join('');
    var ids = list.filter(function (s) { return s.state !== 'dziala' && !s.optional; }).map(function (s) { return s.id; }).join(',');
    return '<div class="p04-svc is-open" data-p04="svc">' + head + '<div class="p04-svc-body">' + rows +
      (missing.length ? '<div class="p04-svc-note">' + icon('info', 'icon-sm') + '<span>Skany sekretów i analiza kodu nie ruszą w TentaFlow, dopóki brakuje usług. Do tego czasu wyniki mogą przychodzić z Trybu CI (te same wersje narzędzi).</span></div>' : '') +
      '<div class="pj-actions">' + (missing.length ? '<a class="btn btn-primary btn-sm" href="p20-uslugi-bezpieczenstwa.html?instaluj=' + ids + '">' + icon('download') + 'Zainstaluj brakujące</a>' : '') +
      '<a class="btn btn-sm" href="p20-uslugi-bezpieczenstwa.html">' + icon('services') + 'Serwisy → Bezpieczeństwo</a></div></div></div>';
  }
  function renderModules(host) {
    var groups = [];
    D.modules.forEach(function (m) { var g = groups.filter(function (x) { return x.name === m.group; })[0]; if (!g) { g = { name: m.group, mods: [] }; groups.push(g); } g.mods.push(m); });
    var p = P(), onCount = p.modules.length, par = parentOf(p);
    host.innerHTML = '<div class="p04-intro"><b>' + onCount + ' z ' + D.modules.length + '</b> modułów włączonych w ' + esc(p.fullName || p.name) + '. Panel projektu i paleta pokazują tylko włączone moduły. Wyłączenie ukrywa moduł i zatrzymuje jego automaty, ale nie usuwa danych.</div>' +
      (modulesInherited(p) ? '<div class="pj-box p04-inhbox"><div class="pj-box-title">' + icon('git-branch') + 'Moduły dziedziczone z ' + esc(par.name) + '</div><div class="pj-box-text">Zmiany u rodzica przechodzą tutaj same.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-section="podstawowe">' + icon('settings') + 'Zmień dziedziczenie</button></div></div>' : '') +
      groups.map(function (g) { return '<section class="p04-group" data-group="' + esc(g.name) + '"><h3 class="p04-group-title">' + esc(g.name) + (g.name === 'Klient i sprzedaż' ? '<span class="p04-group-note">Szanse, Oferty i Finanse pokazują dane innych aplikacji</span>' : '') + '</h3><div class="p04-card">' + g.mods.map(moduleRow).join('') + '</div></section>'; }).join('');
  }

  // ----- switching -----
  function flashNav(ids) {
    ids.forEach(function (id) {
      var n = doc.querySelector('.pj-side [data-nav-key="mod:' + id + '"]');
      if (!n) return;
      n.classList.remove('p04-flash'); void n.offsetWidth; n.classList.add('p04-flash');
      if (n.scrollIntoView) n.scrollIntoView({ block: 'nearest' });
    });
  }
  function applyModules(list) { P().modules = list.slice(); PJ.setProject(P().id); render(); }
  function enable(id) {
    var before = P().modules.slice(), added = [];
    (function add(x) { var m = M[x]; if (m.requires && !isOn(m.requires)) add(m.requires); if (!isOn(x)) { P().modules.push(x); added.push(x); } })(id);
    if (id === 'bezpieczenstwo') servicesOpen = true;
    PJ.setProject(P().id);
    render();
    flashNav(added);
    var names = added.map(function (x) { return M[x].label; });
    saved('Włączono ' + names.join(' i ') + (added.length > 1 ? ' (wymagane)' : '') + '. Nowa pozycja w panelu projektu', function () { applyModules(before); });
    if (id === 'bezpieczenstwo') {
      var missing = D.securityServices.filter(function (s) { return !s.optional && s.state !== 'dziala'; });
      if (missing.length) toast('Bezpieczeństwo potrzebuje usług: brakuje ' + missing.map(function (s) { return s.label; }).join(', '), { tone: 'warn', action: { label: 'Zainstaluj', run: function () { location.href = 'p20-uslugi-bezpieczenstwa.html?instaluj=' + missing.map(function (s) { return s.id; }).join(','); } } });
    }
  }
  function disableWindow(id) {
    var deps = dependentsOf(id).filter(isOn), all = [id].concat(deps), lock = lockOf(id);
    if (lock) { toast(lock.text, { tone: 'info', icon: 'lock' }); return null; }
    var stops = [];
    all.forEach(function (x) { (STOPS[x] || []).forEach(function (s) { stops.push([x, s]); }); });
    var p = P(), legalNote = (id === 'wydania' || deps.indexOf('bezpieczenstwo') >= 0) ? '<div class="p04-wnote">' + icon('shield-check', 'icon-sm') + '<span>' + esc(p.name) + ' nie ma otwartej sprawy PSIRT ani linii w okresie wsparcia, więc wyłączenie jest dozwolone.</span></div>' : '';
    var w = PJ.window({
      title: 'Wyłączyć ' + M[id].label + '?', icon: 'alert', size: 'sm',
      body: '<div class="p04-wbody">' +
        (deps.length ? '<section><div class="pj-sec-title">' + icon('git-branch') + 'Wyłączy też zależne moduły</div>' + deps.map(function (d) { return '<div class="p04-wrow">' + icon(M[d].icon) + '<span>' + esc(M[d].label) + '</span><span class="pj-muted">wymaga: ' + esc(M[M[d].requires].label) + '</span></div>'; }).join('') + '</section>' : '') +
        '<section><div class="pj-sec-title">' + icon('pause') + 'Zatrzyma się</div><ul class="p04-wlist">' + stops.map(function (s) { return '<li><span class="pj-label">' + esc(M[s[0]].label) + '</span>' + esc(s[1]) + '</li>'; }).join('') + '</ul></section>' +
        '<section><div class="pj-sec-title">' + icon('database') + 'Zostaje</div><p class="p04-wtext">Dane modułów zostają w projekcie. Ponowne włączenie przywraca stan sprzed wyłączenia.</p></section>' + legalNote + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-p04w="off">' + icon('pause') + 'Wyłącz ' + (all.length > 1 ? all.length + ' moduły' : 'moduł') + '</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p04w="off"]').addEventListener('click', function () {
          var before = P().modules.slice();
          w.close();
          applyModules(before.filter(function (x) { return all.indexOf(x) < 0; }));
          saved('Wyłączono ' + all.map(function (x) { return M[x].label; }).join(', ') + '. Dane zostają', function () { applyModules(before); flashNav(all); });
        });
      }
    });
    return w;
  }
  function moduleCtx(id, o) {
    var m = M[id], lock = lockOf(id), deps = dependentsOf(id), on = isOn(id) && !appMissing(id);
    PJ.ctx({ type: 'Moduł · ' + m.group, icon: m.icon, title: m.label, sub: (lock && lock.app ? PJ.st(isOn(id) ? 'warn' : 'muted', isOn(id) ? 'włączony, bez danych' : 'wyłączony') : PJ.st(on ? 'ok' : 'muted', on ? 'włączony' : 'wyłączony')) + (lock && !lock.inherit ? PJ.st('warn', lock.app ? 'brak aplikacji ' + lock.app : 'zablokowany', 'lock') : ''),
      menu: function () { return [{ label: on ? 'Wyłącz moduł' : 'Włącz moduł', icon: on ? 'pause' : 'play', disabled: lock ? lock.text : undefined, run: function () { if (on) disableWindow(id); else enable(id); } }, { label: 'Kopiuj link do ustawienia', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/' + P().id + '/ustawienia/moduly#' + id, 'Link skopiowany'); } }]; },
      tabs: [{ id: 'modul', label: 'Moduł', render: function () {
        return '<div class="pj-prose"><p>' + esc(GIVES[id]) + '</p></div>' +
          '<dl class="pj-props"><dt>Wymaga</dt><dd>' + esc([m.requires ? 'moduł ' + M[m.requires].label : '', m.app ? 'aplikacja ' + m.app : ''].filter(Boolean).join(', ') || 'nic') + '</dd><dt>Zależne</dt><dd>' + (deps.length ? esc(deps.map(function (d) { return M[d].label; }).join(', ')) : 'brak') + '</dd>' +
          '<dt>W projekcie</dt><dd>' + esc(moduleMeta(id) || '-') + '</dd><dt>Wyłączenie zatrzyma</dt><dd>' + esc((STOPS[id] || ['nic']).join('; ')) + '</dd><dt>Dane</dt><dd>' + (m.app ? 'należą do aplikacji ' + esc(m.app) + '; projekt ich nie kopiuje' : 'zostają po wyłączeniu') + '</dd></dl>' +
          (lock ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('lock') + (lock.app ? 'Brak aplikacji' : lock.inherit ? 'Dziedziczony' : 'Zablokowany') + '</div><div class="pj-box-text">' + esc(lock.text) + '</div>' + (lock.psirt ? '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-entity="psirt:' + lock.psirt + '">' + icon('shield-alert') + lock.psirt + '</button></div>' : '') + '</div>' : '') +
          (m.screen && on ? '<div class="pj-actions"><a class="btn btn-sm" href="' + m.screen + (P().id === 'nextapp' ? '' : (m.screen.indexOf('?') > 0 ? '&' : '?') + 'projekt=' + P().id) + '">' + icon('arrow-r') + 'Otwórz moduł</a></div>' : '');
      } }] }, o);
  }

  // =============================================================================
  // Fields
  // =============================================================================
  function fieldRow(label, control, hint, search) { return '<div class="p04-row p04-field" data-search="' + esc(search || label) + '"><label class="p04-flabel">' + esc(label) + '</label><div class="p04-fctl">' + control + (hint ? '<span class="p04-hint">' + hint + '</span>' : '') + '</div></div>'; }
  function selectHtml(name, opts, val, attr) { return '<select class="select" ' + (attr || 'data-field') + '="' + name + '" aria-label="' + esc(name) + '">' + opts.map(function (o) { return '<option value="' + esc(o[0]) + '"' + (o[0] === val ? ' selected' : '') + '>' + esc(o[1]) + '</option>'; }).join('') + '</select>'; }
  function check(on, attr, label) { return '<button class="pj-check" type="button" role="checkbox" aria-checked="' + !!on + '" ' + attr + ' aria-label="' + esc(label) + '">' + icon('check') + '</button>'; }
  function modChips(list) { return '<span class="p04-mchips">' + list.map(function (id) { return '<span class="p04-mchip">' + icon(M[id].icon) + esc(M[id].label) + '</span>'; }).join('') + '</span>'; }

  // =============================================================================
  // Section: Podstawowe (name, key prefix locked after use, type, description, client, PM, parent, inheritance with a diff)
  // =============================================================================
  function keyUses(p) { return D.tasksOf(p.id).length + (p.type === 'utrzymanie' ? D.ticketsOf(p.id).length : 0); }
  function renderBasics(host) {
    var p = P(), c = p.client ? D.company(p.client) : null, par = parentOf(p), kids = p.children.map(D.project), uses = keyUses(p), i = inh(p);
    var keyCtl = !p.key ? '<span class="pj-muted p04-keyv">brak</span>' : uses ? '<span class="p04-keylock"><span class="pj-key p04-keyv">' + esc(p.key) + '</span>' + icon('lock', 'icon-sm') + '<span>zablokowany</span></span>' :
      '<input class="input mono p04-key-in" data-field="key" value="' + esc(p.key) + '" maxlength="8" aria-label="Prefiks klucza">';
    var keyHint = !p.key ? 'Projekt bez zadań nie ma prefiksu; dostanie go po włączeniu Zadań.' : uses ? uses + ' ' + PJ.plural(uses, 'zadanie ma', 'zadania mają', 'zadań ma') + ' już klucze ' + esc(p.key) + '-… Po pierwszym użyciu prefiks się nie zmienia; przeniesione zadanie dostaje nowy klucz, a stary zostaje aliasem.' :
      'Litera i 1-7 liter lub cyfr. Poprzedza numery zadań; zablokuje się po pierwszym zadaniu.';
    var parentCtl = '<span class="p04-parent">' + (par ? '<a class="pj-link" href="' + settingsHref(par.id, 'podstawowe') + '" data-same-tab>' + esc(par.name) + '</a>' : '<span class="pj-muted">projekt główny</span>') +
      '<button class="btn btn-sm btn-ghost" type="button" data-p04="move">' + icon('move') + (par ? 'Przenieś…' : 'Przenieś pod…') + '</button></span>';
    var kidsCtl = kids.length ? '<span class="p04-kids">' + kids.map(function (k) { return '<a class="p04-kid" href="' + settingsHref(k.id, 'podstawowe') + '" data-same-tab><span class="cell-ico" data-ptype="' + k.type + '">' + icon(D.types[k.type].icon) + '</span>' + esc(k.name) + '<span class="pj-muted">' + (INHERIT[k.id] && INHERIT[k.id].modules ? 'dziedziczy moduły' : 'własne moduły') + '</span></a>'; }).join('') + '</span>' : '';
    // a new subproject opens the wizard P35 with this project as its parent
    var addKid = p.status === 'active' || !p.status ? '<a class="btn btn-sm btn-ghost p04-addkid" href="p35-nowy-projekt.html?rodzic=' + encodeURIComponent(p.id) + '">' + icon('plus') + 'Dodaj podprojekt</a>' : '';
    kidsCtl = '<span class="p04-kids-wrap">' + kidsCtl + addKid + '</span>';
    var inhCtl = par ? '<div class="p04-inh">' +
      '<div class="p04-inh-row">' + check(i.modules, 'data-inh="modules"', 'Dziedzicz moduły') + '<span class="cell-2"><b>Dziedzicz moduły</b><span class="cell-sub">' + (i.modules ? 'teraz: moduły ' + esc(par.name) : 'teraz: własne (' + p.modules.length + ')') + '</span></span></div>' +
      '<div class="p04-inh-row">' + check(i.types, 'data-inh="types"', 'Dziedzicz typy zadań') + '<span class="cell-2"><b>Dziedzicz typy zadań</b><span class="cell-sub">i ich procedury</span></span></div>' +
      '<div class="p04-inh-row">' + check(i.priv, 'data-inh="priv"', 'Prywatny podprojekt') + '<span class="cell-2"><b>Prywatny</b><span class="cell-sub">tylko jawni członkowie; dziedziczeni nie widzą</span></span></div></div>' : '';
    host.innerHTML = '<div class="p04-card p04-form">' +
      fieldRow('Nazwa', '<input class="input" data-field="name" value="' + esc(p.name) + '" aria-label="Nazwa">', null) +
      fieldRow('Prefiks klucza', keyCtl, keyHint, 'Prefiks klucza') +
      fieldRow('Szablon', selectHtml('type', D.templates.map(function (t) { return [t.id, t.label]; }), p.template), 'Szablon zostaje jako etykieta projektu. Zmiana nie włącza ani nie wyłącza modułów i nie zmienia uprawnień: to robisz w Modułach i w Dostępie.') +
      fieldRow('Opis', '<textarea class="textarea" data-field="about" rows="3" aria-label="Opis">' + esc(p.about || '') + '</textarea>', null) +
      fieldRow('Klient', c ? '<span class="p04-client"><span class="cell-ico">' + icon('building') + '</span><span class="cell-2"><button class="cell-title pj-link" type="button" data-entity="company:' + c.id + '" data-peek="company:' + c.id + '">' + esc(c.name) + '</button><span class="cell-sub">NIP ' + esc(c.nip) + (p.contract ? ' · umowa ' + esc(p.contract) + ' · ' + esc(D.plans[D.contract(p.contract).plan].name) : '') + '</span></span>' +
        '<a class="btn btn-sm btn-ghost" href="p34-firma.html?firma=' + c.id + '">' + icon('external') + 'Otwórz w Kontaktach</a></span>' : '<span class="pj-muted p04-noclient">Projekt bez klienta</span>',
        c ? 'Firma z Kontaktów; projekt trzyma tylko odnośnik. Klient nie ma dostępu do TentaFlow.' : null, 'Klient firma Kontakty umowa') +
      fieldRow('PM', selectHtml('pm', D.people.map(function (x) { return [x.id, x.name + ' · ' + x.fn]; }), p.pm), null) +
      fieldRow('Rodzic projektu', parentCtl, par ? 'Podprojekt ' + esc(par.name) + (par.client ? '; klient i umowa pochodzą z rodzica' : '') + '.' : 'Projekt główny nie dziedziczy niczego.', 'Rodzic projektu podprojekt przenieś') +
      fieldRow('Podprojekty', kidsCtl, kids.length ? 'Nowy podprojekt otwiera kreator z tym projektem jako rodzicem.' : 'Bez podprojektów. Nowy otwiera kreator z tym projektem jako rodzicem.', 'Podprojekty dodaj podprojekt') +
      (par ? fieldRow('Dziedziczenie z rodzica', inhCtl, 'Zmiana pokazuje różnice przed zapisem. Członkowie ' + esc(par.name) + ' mają tu dostęp dziedziczony.', 'Dziedziczenie moduły typy zadań prywatny') : '') +
      (p.repo ? fieldRow('Repozytorium', '<span class="pj-key">' + esc(p.repo.url) + '</span>', 'Zmiana w sekcji Integracje.') : '') +
      '</div>';
  }
  var FIELD_LABEL = { name: 'nazwa', type: 'szablon', pm: 'PM', about: 'opis', key: 'prefiks klucza' };
  function onFieldChange(el) {
    var p = P(), key = el.getAttribute('data-field');
    if (!FIELD_LABEL[key]) return false;
    var before = p[key], value = key === 'key' ? el.value.toUpperCase().trim() : el.value;
    if (key === 'name' && value.trim().length < 3) { el.value = before; toast('Nazwa ma co najmniej 3 znaki', { tone: 'warn' }); return true; }
    if (key === 'key') {
      var used = D.projects.filter(function (x) { return x.key === value && x.id !== p.id; })[0];
      if (!/^[A-Z][A-Z0-9]{1,7}$/.test(value) || used) { el.value = before; toast(used ? 'Prefiks ' + value + ' ma już projekt ' + used.name : 'Prefiks: litera i 1-7 liter lub cyfr', { tone: 'warn' }); return true; }
    }
    if (value === before) return true;
    p[key] = value;
    if (key === 'type') p.template = value;
    if (key === 'name' || key === 'type' || key === 'key') PJ.setProject(p.id);
    var label = key === 'pm' ? D.person(value).name : key === 'type' ? D.types[value].label : key === 'key' ? value : null;
    saved('Zapisano ' + FIELD_LABEL[key] + (label ? ': ' + label : ''), function () { p[key] = before; if (key === 'type') p.template = before; if (key === 'name' || key === 'type' || key === 'key') PJ.setProject(p.id); render(); });
    return true;
  }
  // inheritance: a change shows the difference (modules and task types now and after) before it applies
  function inheritWindow(what) {
    var p = P(), par = parentOf(p), i = inh(p), next = { modules: i.modules, types: i.types, priv: i.priv };
    next[what] = !next[what];
    if (what === 'priv') {
      var invisible = members(p).filter(function (m) { return m.inherited; });
      i.priv = next.priv; render();
      saved(next.priv ? 'Podprojekt prywatny: ' + invisible.length + ' ' + PJ.plural(invisible.length, 'osoba dziedziczona traci', 'osoby dziedziczone tracą', 'osób dziedziczonych traci') + ' wgląd' : 'Podprojekt widoczny dla członków ' + par.name, function () { i.priv = !next.priv; render(); });
      return null;
    }
    var curMods = p.modules.slice(), nextMods = next.modules ? par.modules.slice() : (p.ownModules || p.modules).slice();
    var curTypes = i.types ? typesOf(par) : typesOf(p), nextTypes = next.types ? typesOf(par) : typesOf(p, true);
    var gone = curMods.filter(function (x) { return nextMods.indexOf(x) < 0; }), added = nextMods.filter(function (x) { return curMods.indexOf(x) < 0; });
    function col(title, mods, types, mark) {
      return '<div class="p04-diff-col"><div class="pj-sec-title">' + esc(title) + '</div><div class="p04-diff-mods">' + mods.map(function (id) { var cls = mark && mark.gone.indexOf(id) >= 0 ? ' is-gone' : mark && mark.added.indexOf(id) >= 0 ? ' is-added' : ''; return '<span class="p04-mchip' + cls + '">' + icon(M[id].icon) + esc(M[id].label) + '</span>'; }).join('') + '</div>' +
        '<div class="p04-diff-types">' + types.filter(function (r) { return r.active; }).map(function (r) { return '<span>' + esc(r.label) + ' → ' + esc(D.proc(r.proc).name) + '</span>'; }).join('') + '</div></div>';
    }
    var w = PJ.window({
      title: (what === 'modules' ? (next.modules ? 'Dziedziczyć moduły z ' : 'Odłączyć moduły od ') : (next.types ? 'Dziedziczyć typy zadań z ' : 'Odłączyć typy zadań od ')) + par.name + '?', icon: 'git-branch', size: 'lg',
      body: '<div class="p04-diff"><p class="p04-wtext">' + (what === 'modules' ? (next.modules ? 'Projekt przejmie moduły rodzica i będzie je śledzić. ' : 'Projekt zachowa obecne moduły jako własne. ') : (next.types ? 'Typy zadań i ich procedury przyjdą z rodzica. ' : 'Obecne typy zostaną skopiowane jako własne. ')) +
        'Dane wyłączanych modułów zostają; zadania w toku kończą procedurę, w której zaczęły.</p>' +
        '<div class="p04-diff-grid">' + col('Teraz', curMods, curTypes) + col('Po zmianie', nextMods, nextTypes, { gone: gone, added: added }) + '</div>' +
        (gone.length || added.length ? '<div class="p04-diff-sum">' + (added.length ? '<span class="is-added">' + icon('plus', 'icon-sm') + 'włączy: ' + esc(added.map(function (x) { return M[x].label; }).join(', ')) + '</span>' : '') + (gone.length ? '<span class="is-gone">' + icon('minus', 'icon-sm') + 'wyłączy: ' + esc(gone.map(function (x) { return M[x].label; }).join(', ')) + '</span>' : '') + '</div>' : '<div class="p04-diff-sum">' + icon('check', 'icon-sm') + 'Moduły bez zmian.</div>') + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p04w="apply">' + icon('check') + 'Zastosuj</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p04w="apply"]').addEventListener('click', function () {
          var before = { i: { modules: i.modules, types: i.types, priv: i.priv }, mods: p.modules.slice(), own: p.ownModules };
          w.close();
          if (what === 'modules' && next.modules && !p.ownModules) p.ownModules = p.modules.slice();
          i[what] = next[what];
          if (what === 'modules') { p.modules = nextMods; PJ.setProject(p.id); }
          render();
          saved(what === 'modules' ? (next.modules ? 'Moduły dziedziczone z ' + par.name : 'Moduły własne projektu') : (next.types ? 'Typy zadań dziedziczone z ' + par.name : 'Typy zadań własne projektu'), function () {
            i.modules = before.i.modules; i.types = before.i.types; p.modules = before.mods; p.ownModules = before.own; PJ.setProject(p.id); render();
          });
        });
      }
    });
    return w;
  }
  function moveWindow() {
    var p = P(), below = [p.id].concat(p.children), cur = p.parent || '';
    var targets = D.projects.filter(function (x) { return below.indexOf(x.id) < 0 && !x.parent && x.id !== p.id; });
    var w = PJ.window({ title: 'Przenieś projekt', icon: 'move', size: 'sm',
      body: '<div class="pj-form"><label for="p04-mv">Nowy rodzic</label><select class="select" id="p04-mv" data-p04w="to"><option value="">Projekt główny (bez rodzica)</option>' + targets.map(function (x) { return '<option value="' + x.id + '"' + (x.id === cur ? ' selected' : '') + '>' + esc(x.name) + '</option>'; }).join('') + '</select>' +
        '<span class="pj-form-hint span">Klucze zadań się nie zmieniają. Członkowie nowego rodzica dostaną dostęp dziedziczony; moduły i typy zadań przyjdą z rodzica, jeśli projekt dziedziczy.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p04w="go">' + icon('move') + 'Przenieś</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p04w="go"]').addEventListener('click', function () {
          var to = bd.querySelector('[data-p04w="to"]').value;
          if (to === cur) { toast('Wybierz innego rodzica', { tone: 'info' }); return; }
          w.close();
          var was = p.parent;
          setParent(p, to || null);
          saved(p.name + ' → ' + (to ? D.project(to).name : 'projekt główny'), function () { setParent(p, was); });
        });
      } });
    return w;
  }
  function setParent(p, to) {
    if (p.parent) { var old = D.project(p.parent); old.children = old.children.filter(function (x) { return x !== p.id; }); }
    p.parent = to;
    if (to) { var np = D.project(to); if (np.children.indexOf(p.id) < 0) np.children.push(p.id); if (!INHERIT[p.id]) INHERIT[p.id] = { modules: false, types: true, priv: false }; }
    p.fullName = to ? D.project(to).name + ' › ' + p.name : p.name;
    PJ.setProject(p.id);
    render();
  }

  // =============================================================================
  // Functions (roles of the organisation's role catalogue) and their grants per area of the project
  // =============================================================================
  var AREAS = [['zadania', 'Zadania', 'zadania'], ['tablica', 'Tablica i sprinty', 'zadania'], ['roadmapa', 'Roadmapa', 'roadmapa'], ['wydania', 'Wydania i changelog', 'wydania'], ['testy', 'Testy i środowiska', 'testy'],
    ['repo', 'Repozytoria', 'repozytoria'], ['dane', 'Dane', 'dane'], ['dokumentacja', 'Dokumentacja', 'dokumentacja'], ['chat', 'Chat', 'chat'], ['bezp', 'Bezpieczeństwo', 'bezpieczenstwo'],
    ['klient', 'Umowa i SLA', 'sla'], ['sprzedaz', 'Szanse i oferty', 'szanse'], ['finanse', 'Finanse', 'finanse'], ['ustawienia', 'Ustawienia', null]];
  var LEVEL = ['-', 'R', 'W', 'A'], LEVEL_NAME = ['brak', 'odczyt', 'zapis', 'administracja'];
  function grants(s) { var g = {}; s.split(' ').forEach(function (x) { var kv = x.split(':'); g[kv[0]] = LEVEL.indexOf(kv[1]); }); return g; }
  // the role catalogue of the organisation is PJ_DATA.roles (grants as 'area:R|W|A')
  var CATALOG = D.roles.map(function (r) { return { id: r.id, desc: r.desc, builtin: r.builtin, g: grants(r.grants) }; });
  function fnDef(id) { return CATALOG.filter(function (f) { return f.id === id; })[0]; }
  function areaOn(a) { return !a[2] || isOn(a[2]) || (a[0] === 'tablica' && isOn('sprinty')) || (a[0] === 'sprzedaz' && isOn('oferty')); }
  function effective(m) {
    var out = {};
    AREAS.forEach(function (a) {
      var lv = 0;
      m.fns.forEach(function (f) { var d = fnDef(f); if (d && d.g[a[0]] > lv) lv = d.g[a[0]]; });
      if (m.admin && a[0] === 'ustawienia') lv = 3;
      if (m.readOnly && lv > 1) lv = 1;
      if (areaOn(a) && lv) out[a[0]] = lv;
    });
    return out;
  }
  function accessChips(m, limit) {
    var e = effective(m), keys = AREAS.filter(function (a) { return e[a[0]]; });
    var shown = limit ? keys.slice(0, limit) : keys;
    return '<span class="p04-acc">' + shown.map(function (a) { return '<span class="p04-acc-c" data-l="' + e[a[0]] + '" data-tip="' + esc(a[1] + ': ' + LEVEL_NAME[e[a[0]]]) + '">' + esc(a[1]) + ' <b>' + LEVEL[e[a[0]]] + '</b></span>'; }).join('') +
      (m.conf ? '<span class="p04-acc-c is-conf" data-tip="Dostęp poufny: sprawy PSIRT i poufne elementy">' + icon('lock', 'icon-sm') + 'Poufne</span>' : '') +
      (limit && keys.length > limit ? '<span class="p04-acc-more" data-tip="' + esc(keys.slice(limit).map(function (a) { return a[1] + ' ' + LEVEL[e[a[0]]]; }).join(', ')) + '">+' + (keys.length - limit) + '</span>' : '') + '</span>';
  }

  // =============================================================================
  // Members of the project (PJ_DATA.members): permanent, inherited from the parent, temporary, expired
  // =============================================================================
  var TEAM = D.members;
  var MEMBERS = {};
  function members(p) {
    if (MEMBERS[p.id]) return MEMBERS[p.id];
    var own = (TEAM[p.id] || [[p.pm, 'PM', { owner: true, admin: true }]]).map(function (x) {
      var o = x[2] || {}, person = D.person(x[0]);
      var fns = x[1] ? x[1].split(',') : person.functions.filter(function (f) { return fnDef(f); });
      if (!fns.length) fns = ['Obserwator'];
      return { id: x[0], fns: fns, owner: !!o.owner, admin: !!o.admin, conf: !!o.conf, until: o.until || '', note: o.note || '' };
    });
    var par = parentOf(p), eff = D.effectiveAccess(p.id), inherited = par ? members(par).filter(function (m) { return !m.inherited && !m.inheritedFrom && !own.some(function (x) { return x.id === m.id; }) && state(m) !== 'expired' && eff.some(function (e) { return e.person === m.id; }); })
      .map(function (m) { return { id: m.id, fns: m.fns.slice(), owner: false, admin: false, conf: m.conf, until: m.until, inherited: true, from: par.id }; }) : [];
    MEMBERS[p.id] = own.concat(inherited);
    return MEMBERS[p.id];
  }
  function state(m) { if (m.inherited) return 'inherited'; if (m.until && m.until < TODAY) return 'expired'; return m.until ? 'temporary' : 'permanent'; }
  var GROUPS = [['permanent', 'Stali', 'users'], ['inherited', 'Dziedziczeni', 'git-branch'], ['temporary', 'Czasowi', 'hourglass'], ['expired', 'Wygaśli', 'clock']];
  function workOf(p, id) {
    var t = D.tasksOf(p.id).filter(function (x) { return x.who === id && x.type !== 'epic' && ['gotowe', 'wydanie'].indexOf(x.step) < 0; }).map(function (x) { return 'task:' + x.key; });
    var k = p.type === 'utrzymanie' ? D.ticketsOf(p.id).filter(function (x) { return x.who === id; }).map(function (x) { return 'ticket:' + x.key; }) : [];
    return t.concat(k);
  }
  function memberRow(m) {
    var x = D.person(m.id), p = P(), st = state(m), par = m.from ? D.project(m.from) : null;
    var markers = (m.owner ? '<span class="p04-mk is-owner" data-tip="Właściciel projektu">' + icon('crown', 'icon-sm') + 'właściciel</span>' : m.admin ? '<span class="p04-mk" data-tip="Administrator projektu">admin</span>' : '') + (m.id === meId() ? '<span class="p04-mk">Ty</span>' : '');
    var exp = st === 'temporary' ? '<span class="p04-until" data-tip="' + esc(m.note || 'członkostwo czasowe') + '">do ' + F.date(m.until) + '</span>' : st === 'expired' ? '<span class="p04-until is-expired">wygasło ' + F.date(m.until) + '</span>' : st === 'inherited' ? '<span class="p04-until">z ' + esc(par.name) + '</span>' : '<span class="p04-until pj-muted">stały</span>';
    return '<div class="p04-row p04-member' + (st === 'expired' ? ' is-expired' : '') + '" data-member="' + m.id + '" data-search="' + esc(x.name + ' ' + m.fns.join(' ') + ' ' + st) + '">' +
      '<span class="p04-m-who">' + PJ.avatar(m.id) + '<span class="cell-2"><span class="cell-title"><button class="pj-link p04-m-name" type="button" data-member-open="' + m.id + '" data-peek="person:' + m.id + '">' + esc(x.name) + '</button></span><span class="cell-sub p04-m-sub">' + markers + esc(x.email) + '</span></span></span>' +
      '<span class="p04-fns">' + m.fns.map(function (f) { return '<span class="pj-label">' + esc(f) + '</span>'; }).join('') + '</span>' +
      '<span class="p04-m-acc">' + (st === 'expired' ? '<span class="pj-muted">bez dostępu</span>' : accessChips(m, 4)) + '</span>' + exp +
      '<span class="p04-conf">' + (m.inherited || st === 'expired' ? '<span class="pj-muted" data-tip="' + (m.inherited ? 'Dostęp poufny z projektu rodzica' : 'Członkostwo wygasło') + '">' + (m.conf ? icon('lock', 'icon-sm') : '-') + '</span>' :
        '<button class="toggle' + (m.conf ? ' on' : '') + '" type="button" role="switch" aria-checked="' + m.conf + '" data-conf="' + m.id + '" aria-label="Dostęp poufny: ' + esc(x.name) + '" data-tip="Dostęp poufny"></button>') + '</span>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p04-member" data-ref="' + m.id + '" aria-label="Więcej: ' + esc(x.name) + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
  }
  function renderMembers(host) {
    var p = P(), list = members(p), by = {};
    GROUPS.forEach(function (g) { by[g[0]] = list.filter(function (m) { return state(m) === g[0]; }); });
    var admins = list.filter(function (m) { return m.admin && state(m) !== 'expired'; }).length, agents = isOn('agenci') ? D.agents.length : 0;
    host.innerHTML = '<div class="p04-msum"><span><b>' + (list.length - by.expired.length) + '</b> z dostępem</span><span><b>' + admins + '</b> ' + PJ.plural(admins, 'administrator', 'administratorów', 'administratorów') + '</span><span><b>' + by.temporary.length + '</b> czasowych</span>' +
      (agents ? '<a class="pj-link" href="p25-agenci.html' + (p.id === 'nextapp' ? '' : '?projekt=' + p.id) + '">' + icon('bot', 'icon-sm') + agents + ' agentów w module Agenci</a>' : '') + '</div>' +
      '<p class="p04-intro">Funkcja to rola z katalogu ról organizacji i decyduje o uprawnieniach w obszarach projektu (R odczyt, W zapis, A administracja). Zatwierdzający wydanie, wyjątek i VEX <span class="pj-key">not_affected</span> jest inną osobą niż autor.</p>' +
      GROUPS.filter(function (g) { return by[g[0]].length || g[0] === 'permanent'; }).map(function (g) {
        return '<section class="p04-group p04-mgroup" data-group="' + g[0] + '"><h3 class="p04-group-title">' + icon(g[2], 'icon-sm') + g[1] + '<span class="p04-group-n">' + by[g[0]].length + '</span>' +
          (g[0] === 'inherited' ? '<span class="p04-group-note">członkowie projektu rodzica; funkcje zmienia się u rodzica albo nadpisuje lokalnie</span>' : g[0] === 'expired' ? '<span class="p04-group-note">bez dostępu; historia zostaje</span>' : '') + '</h3>' +
          '<div class="p04-card">' + by[g[0]].map(memberRow).join('') + '</div></section>';
      }).join('') +
      '<section class="p04-group" data-group="katalog"><h3 class="p04-group-title">' + icon('shield', 'icon-sm') + 'Katalog funkcji<span class="p04-group-n">' + CATALOG.length + '</span><span class="p04-group-note">role z katalogu organizacji; granty można dostosować w projekcie</span>' +
      '<span class="pj-spacer"></span><button class="btn btn-sm btn-ghost" type="button" data-p04="matrix">' + icon('table') + 'Macierz uprawnień</button><button class="btn btn-sm btn-ghost" type="button" data-p04="fn-new">' + icon('plus') + 'Nowa funkcja</button></h3>' +
      '<div class="p04-card p04-fncat">' + CATALOG.map(function (f) {
        var n = list.filter(function (m) { return m.fns.indexOf(f.id) >= 0 && state(m) !== 'expired'; }).length, top = AREAS.filter(function (a) { return f.g[a[0]] >= 2; }).map(function (a) { return a[1] + ' ' + LEVEL[f.g[a[0]]]; });
        return '<div class="p04-row p04-fn" data-search="' + esc(f.id + ' ' + f.desc + ' funkcja') + '"><span class="cell-2"><span class="cell-title">' + esc(f.id) + (f.builtin ? '' : ' <span class="pj-label">własna projektu</span>') + '</span><span class="cell-sub">' + esc(f.desc) + '</span></span>' +
          '<span class="p04-fn-g" data-tip="' + esc(top.join(', ') || 'tylko odczyt') + '" data-tip-wide>' + esc(top.slice(0, 3).join(' · ') || 'tylko odczyt') + (top.length > 3 ? ' · +' + (top.length - 3) : '') + '</span>' +
          '<span class="p04-fn-n">' + n + ' ' + PJ.plural(n, 'osoba', 'osoby', 'osób') + '</span><button class="pj-icon-btn is-sm" type="button" data-menu="p04-fn" data-ref="' + esc(f.id) + '" aria-label="Więcej: ' + esc(f.id) + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
      }).join('') + '</div></section>';
  }
  function memberOf(id) { return members(P()).filter(function (x) { return x.id === id; })[0]; }

  // =============================================================================
  // Access and roles (SPEC-fala2 14): three layers on one page. 1) sharing: org units, groups and persons with a level;
  // 2) functions of the people (the former "Członkowie i funkcje", kept as the middle part: no second list of people);
  // 3) the roles the template requires. Under them the matrix function x module from the template (editable per project),
  // "Dlaczego widzi?" on PJ_DATA.effectiveAccess and, in a subproject, what it narrows or adds against its parent.
  // =============================================================================
  var LV = { read: 'Odczyt', collab: 'Współpraca', manage: 'Zarządzanie' }, LEVEL_RANK = { read: 1, collab: 2, manage: 3 }, KIND = { unit: 'Dział', group: 'Grupa', person: 'Osoba' };
  var whySel = null;
  function refName(a) {
    if (a.kind === 'unit') { var u = D.orgUnits.filter(function (x) { return x.id === a.ref; })[0]; return u ? u.name : a.ref; }
    if (a.kind === 'group') { var g = D.groups.filter(function (x) { return x.id === a.ref; })[0]; return g ? g.name : a.ref; }
    var p = D.person(a.ref); return p ? p.name : a.ref;
  }
  function refIcon(a) { return a.kind === 'unit' ? 'sitemap' : a.kind === 'group' ? 'users' : 'user'; }
  function refCount(a) { return a.kind === 'unit' ? D.unitMembers(a.ref, a.withChildren).length : a.kind === 'group' ? ((D.groups.filter(function (x) { return x.id === a.ref; })[0] || {}).members || []).length : 1; }
  function matrixOf(p) { return p.matrix || D.templateOf(p.id).matrix; }
  function shareRow(a, i, o) {
    o = o || {};
    var n = refCount(a), exp = a.expires && a.expires < TODAY;
    return '<div class="p04-row p04-share' + (o.cut ? ' is-cut' : '') + '" data-search="' + esc(KIND[a.kind] + ' ' + refName(a) + ' ' + LV[a.level]) + '">' +
      '<span class="p04-m-who"><span class="cell-ico">' + icon(refIcon(a)) + '</span><span class="cell-2"><span class="cell-title">' + esc(refName(a)) + '</span><span class="cell-sub">' + KIND[a.kind] +
        (a.kind !== 'person' ? ' · ' + n + ' ' + PJ.plural(n, 'osoba', 'osoby', 'osób') : '') + (a.withChildren ? ' · z jednostkami podrzędnymi' : '') + (o.from ? ' · z projektu ' + esc(o.from) : '') + '</span></span></span>' +
      '<span class="p04-share-lv">' + (o.cut ? PJ.st('muted', 'wyłączone w podprojekcie') : o.capped ? PJ.st('warn', LV[o.capped] + ' (zawężone z ' + LV[a.level] + ')') : PJ.st(a.level === 'manage' ? 'info' : a.level === 'collab' ? 'ok' : 'muted', LV[a.level])) + '</span>' +
      '<span class="p04-until' + (exp ? ' is-expired' : '') + '">' + (a.expires ? (exp ? 'wygasło ' : 'do ') + F.date(a.expires) : '') + '</span>' +
      // an inherited source: as in the parent, narrowed to read only, or cut here (PJ_DATA.accessOf, the same rule as P35)
      (o.inherited ? '<span class="segmented p04-narrow" role="group" aria-label="' + esc('Dostęp z rodzica: ' + refName(a)) + '">' + [['keep', 'Jak w rodzicu'], ['read', 'Tylko odczyt'], ['none', 'Wyłącz tutaj']].map(function (m) {
          var on = (o.cut ? 'none' : o.capped ? 'read' : 'keep') === m[0], na = m[0] === 'read' && a.level === 'read';
          return '<button type="button" class="' + (on ? 'active' : '') + '" data-p04-narrow="' + a.kind + ':' + a.ref + '" data-mode="' + m[0] + '" aria-pressed="' + on + '"' + (na ? ' aria-disabled="true" data-tip="Rodzic daje tu już tylko odczyt"' : '') + '>' + m[1] + '</button>'; }).join('') + '</span>'
        : '<button class="pj-icon-btn is-sm" type="button" data-menu="p04-share" data-ref="' + i + '" aria-label="Więcej: ' + esc(refName(a)) + '" aria-haspopup="menu">' + icon('more') + '</button>') + '</div>';
  }
  function requiredState(p) {
    var t = D.templateOf(p.id), fns = (p.functions || []).filter(function (f) { return !f.expires || f.expires >= TODAY; });
    var par = parentOf(p), units = (p.access || []).concat(par && par.access ? par.access : []).filter(function (a) { return a.kind === 'unit'; });
    return t.requiredRoles.map(function (r) {
      if (r === 'dzial') return { label: 'Dział z dostępem', ok: units.length > 0, who: units.map(refName).join(', ') };
      var hit = fns.filter(function (f) { return f.fn === r; }).map(function (f) { return f.person; });
      // the owner of a project made in the wizard holds the PM slot even without a PM function
      if (r === 'PM' && !hit.length && p.owner) hit = [p.owner];
      return { label: r === 'PM' && t.sharingOnly ? 'Właściciel (PM)' : r, ok: hit.length > 0, who: hit.map(function (x) { return D.person(x).name; }).join(', ') };
    });
  }
  function whyHtml(p) {
    var eff = D.effectiveAccess(p.id);
    if (!whySel || !eff.some(function (e) { return e.person === whySel; })) whySel = eff[0] ? eff[0].person : null;
    var e = eff.filter(function (x) { return x.person === whySel; })[0], fns = (p.functions || []).filter(function (f) { return f.person === whySel && (!f.expires || f.expires >= TODAY); }).map(function (f) { return f.fn; });
    var mx = matrixOf(p), mods = {};
    fns.forEach(function (fn) { var row = mx[fn] || {}; Object.keys(row).forEach(function (m) { if (LEVEL.indexOf(row[m]) > LEVEL.indexOf(mods[m] || '-')) mods[m] = row[m]; }); });
    var SRC = { unit: function (r) { var a = (p.access || []).filter(function (x) { return x.kind === 'unit' && x.ref === r; })[0]; return 'Dział ' + refName({ kind: 'unit', ref: r }).replace(/^Dział /, '') + (a ? ' · ' + LV[a.level] + (a.withChildren ? ', z jednostkami podrzędnymi' : '') : ''); },
      group: function (r) { return 'Grupa ' + refName({ kind: 'group', ref: r }); }, person: function () { return 'Udostępnienie tej osobie'; },
      function: function (r) { return 'Funkcja ' + r + ': uprawnienia z macierzy szablonu ' + D.templateOf(p.id).label; }, inherited: function (r, s) { return 'Dziedziczenie z projektu ' + D.project(r).name + (s && s.narrowed ? ' (zawężone w podprojekcie)' : ''); }, owner: function () { return 'Właściciel projektu'; } };
    return '<section class="p04-group" data-group="why"><h3 class="p04-group-title">' + icon('eye', 'icon-sm') + 'Dlaczego widzi?<span class="p04-group-n">' + eff.length + '</span><span class="p04-group-note">wszyscy z dostępem do projektu: udostępnienie, funkcje i dziedziczenie</span></h3>' +
      '<div class="p04-card p04-why"><div class="p04-row" data-search="dlaczego widzi"><label class="p04-why-pick">Osoba <select class="select" data-p04-why aria-label="Osoba">' + eff.map(function (x) { return '<option value="' + x.person + '"' + (x.person === whySel ? ' selected' : '') + '>' + esc(D.person(x.person).name) + ' · ' + LV[x.level] + '</option>'; }).join('') + '</select></label>' +
      (e ? '<span class="p04-why-lv">' + PJ.st(e.level === 'manage' ? 'info' : e.level === 'collab' ? 'ok' : 'muted', LV[e.level]) + '</span>' : '') + '</div>' +
      (e ? '<div class="p04-row p04-why-src" data-search="źródła dostępu"><ul>' + e.sources.map(function (s) { return '<li>' + icon(s.kind === 'unit' ? 'sitemap' : s.kind === 'group' ? 'users' : s.kind === 'function' ? 'shield' : s.kind === 'inherited' ? 'git-branch' : s.kind === 'owner' ? 'crown' : 'user', 'icon-sm') + esc(SRC[s.kind](s.ref, s)) + '</li>'; }).join('') + '</ul>' +
        (Object.keys(mods).length ? '<span class="p04-acc">' + Object.keys(mods).filter(function (m) { return mods[m] !== '-'; }).map(function (m) { var mm = D.modules.filter(function (x) { return x.id === m; })[0]; return '<span class="p04-acc-c" data-l="' + LEVEL.indexOf(mods[m]) + '">' + esc(mm ? mm.label : m) + ' <b>' + mods[m] + '</b></span>'; }).join('') + '</span>'
          : '<span class="pj-muted">Bez funkcji: poziom dostępu z udostępnienia (' + LV[e.level] + ') bez praw z macierzy.</span>') + '</div>' : '') + '</div></section>';
  }
  function renderAccess(host) {
    // the own members keep their local changes; the inherited ones follow the narrowing of the subproject
    var pm = P();
    if (MEMBERS[pm.id] && pm.parent) { var ownM = MEMBERS[pm.id].filter(function (m) { return !m.inherited; }); delete MEMBERS[pm.id]; var fresh = members(pm); MEMBERS[pm.id] = ownM.concat(fresh.filter(function (m) { return m.inherited && !ownM.some(function (o) { return o.id === m.id; }); })); }
    var p = P(), t = D.templateOf(p.id), par = parentOf(p), own = p.access || [], cut = p.narrow || [];
    var narrowOf = function (a) { return cut.filter(function (c) { return c.kind === a.kind && c.ref === a.ref; })[0] || null; };
    var isCut = function (a) { var n = narrowOf(a); return !!n && !n.level; };
    var capOf = function (a) { var n = narrowOf(a); return n && n.level && LEVEL_RANK[n.level] < LEVEL_RANK[a.level] ? n.level : null; };
    var req = requiredState(p), missing = req.filter(function (r) { return !r.ok; }).length, mx = matrixOf(p), mods = t.modules.filter(isOn).concat(p.modules.filter(function (m) { return t.modules.indexOf(m) < 0; }));
    host.innerHTML = '<p class="p04-intro">Dostęp ma trzy warstwy: <b>udostępnienie</b> (kto widzi projekt, z poziomem), <b>funkcje</b> (kto co robi: prawa do modułów z macierzy szablonu) i <b>wymagane role</b> szablonu ' + esc(t.label) + '. Uprawnienia efektywne to suma udostępnienia i funkcji' + (par ? '; podprojekt dziedziczy z ' + esc(par.name) + ' i może to zawęzić albo poszerzyć' : '') + '.</p>' +
      // layer 1
      '<section class="p04-group" data-group="udostepnienie"><h3 class="p04-group-title">' + icon('share', 'icon-sm') + '1. Udostępnienie<span class="p04-group-n">' + own.length + '</span><span class="p04-group-note">działy (także nowe osoby działu), grupy i osoby z poziomem</span><span class="pj-spacer"></span><button class="btn btn-sm btn-ghost" type="button" data-p04="share">' + icon('plus') + 'Udostępnij</button></h3>' +
      '<div class="p04-card">' + (own.length ? own.map(function (a, i) { return shareRow(a, i); }).join('') : '<div class="p04-row pj-muted" data-search="brak udostępnienia">' + (par ? 'Bez własnego udostępnienia: dostęp z projektu rodzica.' : 'Projekt nie jest udostępniony: widzą go tylko osoby z funkcjami.') + '</div>') + '</div>' +
      (par ? '<h3 class="p04-group-title p04-sub-title">' + icon('git-branch', 'icon-sm') + 'Z projektu ' + esc(par.name) + '<span class="p04-group-note">dziedziczone; „Tylko odczyt” albo „Wyłącz tutaj” zawęża podprojekt (np. utrzymanie bez handlowców), własne udostępnienie powyżej poszerza</span></h3>' +
        '<div class="p04-card">' + (par.access || []).map(function (a) { return shareRow(a, -1, { inherited: true, cut: isCut(a), capped: capOf(a), from: par.key || par.name }); }).join('') + '</div>' : '') + '</section>' +
      // layer 2: the people with functions (the former section "Członkowie i funkcje")
      '<section class="p04-group" data-group="funkcje-head"><h3 class="p04-group-title">' + icon('users', 'icon-sm') + '2. Funkcje<span class="p04-group-note">role z katalogu ról; prawa do modułów daje macierz szablonu</span><span class="pj-spacer"></span><button class="btn btn-sm btn-ghost" type="button" data-p04="invite">' + icon('user-plus') + 'Dodaj osobę z funkcją</button></h3></section>' +
      '<div data-p04="members-host"></div>' +
      // layer 3
      '<section class="p04-group" data-group="wymagane"><h3 class="p04-group-title">' + icon('check-circle', 'icon-sm') + '3. Wymagane role szablonu ' + esc(t.label) + '<span class="p04-group-n">' + (req.length - missing) + ' z ' + req.length + '</span></h3>' +
      '<div class="p04-card">' + req.map(function (r) { return '<div class="p04-row p04-req" data-search="' + esc(r.label) + '">' + icon(r.ok ? 'check-circle' : 'alert', 'icon-sm') + '<span class="cell-2"><span class="cell-title">' + esc(r.label) + '</span><span class="cell-sub">' + (r.ok ? esc(r.who) : 'brak: kreator i ustawienia nie przepuszczą bez tej roli') + '</span></span>' + PJ.st(r.ok ? 'ok' : 'bad', r.ok ? 'jest' : 'brak') + '</div>'; }).join('') + '</div></section>' +
      // the matrix of the template
      '<section class="p04-group" data-group="macierz"><h3 class="p04-group-title">' + icon('table', 'icon-sm') + 'Macierz funkcja × moduł' + '<span class="p04-group-note">' + (p.matrix ? 'zmieniona w projekcie' : 'z szablonu ' + esc(t.label)) + '; klik w komórkę zmienia poziom (- R W A); marżę widzą tylko funkcje z dostępem do finansów</span>' +
        (p.matrix ? '<span class="pj-spacer"></span><button class="btn btn-sm btn-ghost" type="button" data-p04="matrix-reset">' + icon('restore') + 'Przywróć z szablonu</button>' : '') + '</h3>' +
      '<div class="p04-card p04-mxwrap"><table class="pj-matrix p04-mx"><thead><tr><th>Funkcja</th>' + mods.map(function (m) { var mm = D.modules.filter(function (x) { return x.id === m; })[0]; return '<th>' + esc(mm ? (m === 'roadmapa' && p.template === 'realizacja' ? 'Harmonogram' : mm.label) : m) + '</th>'; }).join('') + '</tr></thead><tbody>' +
        Object.keys(mx).map(function (fn) { return '<tr data-search="' + esc(fn + ' macierz') + '"><td>' + esc(fn) + '</td>' + mods.map(function (m) { var v = (mx[fn] || {})[m] || '-', fin = m === 'finanse' && D.financeFunctions.indexOf(fn) < 0;
          return '<td><button class="p04-mxc" type="button" data-l="' + LEVEL.indexOf(v) + '" data-p04-cell="' + esc(fn) + '|' + m + '"' + (fin ? ' aria-disabled="true" data-tip="Finanse tylko dla funkcji z dostępem do finansów"' : ' aria-label="' + esc(fn + ', ' + m + ': ' + v) + '"') + '>' + v + '</button></td>'; }).join('') + '</tr>'; }).join('') +
      '</tbody></table></div></section>' +
      whyHtml(p);
    renderMembers(host.querySelector('[data-p04="members-host"]'));
  }
  function nameSelect(name, label, opts, val) { return '<select class="select" name="' + name + '" aria-label="' + esc(label) + '">' + opts.map(function (o) { return '<option value="' + esc(o[0]) + '"' + (o[0] === val ? ' selected' : '') + '>' + esc(o[1]) + '</option>'; }).join('') + '</select>'; }
  function shareWindow() {
    var p = P(), st = { kind: 'unit' };
    function refOpts() { return (st.kind === 'unit' ? D.orgUnits.map(function (u) { return [u.id, u.name]; }) : st.kind === 'group' ? D.groups.map(function (g) { return [g.id, g.name]; }) : D.people.map(function (x) { return [x.id, x.name + ' · ' + x.fn]; })); }
    var w = PJ.window({ title: 'Udostępnij ' + p.name, icon: 'share', size: 'sm', body: '<div class="pj-form"><label>Komu</label><div class="segmented" data-p04w="kind">' + ['unit', 'group', 'person'].map(function (k) { return '<button type="button" data-k="' + k + '"' + (k === st.kind ? ' class="active"' : '') + '>' + KIND[k] + '</button>'; }).join('') + '</div>' +
      '<label>Wybór</label><span data-p04w="ref">' + nameSelect('ref', 'Komu udostępnić', refOpts(), 'realizacja') + '</span>' +
      '<label>Poziom</label>' + nameSelect('level', 'Poziom dostępu', [['read', 'Odczyt'], ['collab', 'Współpraca'], ['manage', 'Zarządzanie']], 'collab') +
      '<label class="p04-wch"><input type="checkbox" name="wch"> z jednostkami podrzędnymi</label>' +
      '<label>Wygasa</label><input class="input" type="date" name="exp" min="' + TODAY + '"><span class="pj-form-hint">Dział daje dostęp wszystkim swoim osobom, także nowym. Pusta data: bez wygaśnięcia.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p04w="go">' + icon('share') + 'Udostępnij</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p04w="kind"]').addEventListener('click', function (e) { var b = e.target.closest('[data-k]'); if (!b) return; st.kind = b.getAttribute('data-k'); bd.querySelectorAll('[data-k]').forEach(function (x) { x.classList.toggle('active', x === b); }); bd.querySelector('[data-p04w="ref"]').innerHTML = nameSelect('ref', 'Komu udostępnić', refOpts()); bd.querySelector('.p04-wch').hidden = st.kind !== 'unit'; });
        bd.querySelector('[data-p04w="go"]').addEventListener('click', function () {
          var a = { kind: st.kind, ref: bd.querySelector('[name="ref"]').value, level: bd.querySelector('[name="level"]').value, withChildren: st.kind === 'unit' && bd.querySelector('[name="wch"]').checked, expires: bd.querySelector('[name="exp"]').value || null };
          if ((p.access || []).some(function (x) { return x.kind === a.kind && x.ref === a.ref; })) { toast(refName(a) + ' ma już dostęp: zmień poziom w menu wiersza', { tone: 'warn' }); return; }
          w.close(); p.access = (p.access || []).concat([a]); render();
          var n = D.effectiveAccess(p.id).length;
          saved('Udostępniono: ' + refName(a) + ' (' + LV[a.level] + ') · dostęp ma teraz ' + n + ' ' + PJ.plural(n, 'osoba', 'osoby', 'osób'), function () { p.access = p.access.filter(function (x) { return x !== a; }); render(); });
        });
      } });
  }
  PJ.registerMenu('p04-share', function (anchor, i) {
    var p = P(), a = (p.access || [])[+i];
    if (!a) return [];
    function setLevel(lv) { var before = a.level; a.level = lv; render(); saved(refName(a) + ': ' + LV[lv], function () { a.level = before; render(); }); }
    return [{ header: refName(a) }].concat(['read', 'collab', 'manage'].map(function (lv) { return { label: LV[lv], checked: a.level === lv, run: function () { setLevel(lv); } }; }),
      a.kind === 'unit' ? [{ sep: true }, { label: 'Z jednostkami podrzędnymi', checked: !!a.withChildren, run: function () { a.withChildren = !a.withChildren; render(); saved(refName(a) + (a.withChildren ? ': z jednostkami podrzędnymi' : ': bez jednostek podrzędnych'), function () { a.withChildren = !a.withChildren; render(); }); } }] : [],
      [{ sep: true }, { label: 'Usuń udostępnienie', icon: 'trash', danger: true, run: function () { var at = p.access.indexOf(a); p.access.splice(at, 1); render(); saved('Usunięto udostępnienie: ' + refName(a), function () { p.access.splice(at, 0, a); render(); }); } }]);
  });

  function memberCtx(id, o) {
    var m = memberOf(id), x = D.person(id), p = P(), st = state(m), e = effective(m), work = workOf(p, id);
    PJ.ctx({ type: 'Członek projektu', icon: 'user', title: x.name, sub: '<span>' + esc(GROUPS.filter(function (g) { return g[0] === st; })[0][1]) + '</span><span>' + esc(m.fns.join(', ')) + '</span>', ref: 'person:' + id,
      menu: function () { return memberMenu(m); },
      tabs: [
        { id: 'dostep', label: 'Dostęp', render: function () {
          return '<dl class="pj-props"><dt>Funkcje</dt><dd>' + esc(m.fns.join(', ')) + '</dd><dt>Administrator</dt><dd>' + (m.admin ? 'tak' : 'nie') + (m.owner ? ' (właściciel)' : '') + '</dd><dt>Dostęp poufny</dt><dd>' + (m.conf ? 'tak' : 'nie') + '</dd>' +
            '<dt>Wygasa</dt><dd>' + (m.until ? F.date(m.until) + (m.note ? ' · ' + esc(m.note) : '') : 'bezterminowo') + '</dd>' + (m.inherited ? '<dt>Skąd</dt><dd>z projektu ' + esc(D.project(m.from).name) + '</dd>' : '') + '</dl>' +
            '<section><div class="pj-sec-title">' + icon('shield') + 'Uprawnienia efektywne</div><table class="pj-matrix p04-eff"><tbody>' + AREAS.map(function (a) {
              var on = areaOn(a), lv = e[a[0]] || 0;
              return '<tr class="' + (on ? '' : 'is-off') + '"><td>' + esc(a[1]) + '</td><td>' + (!on ? '<span class="pj-muted">moduł wyłączony</span>' : lv ? '<span class="p04-acc-c" data-l="' + lv + '">' + LEVEL[lv] + ' · ' + LEVEL_NAME[lv] + '</span>' : '<span class="pj-muted">brak</span>') + '</td></tr>';
            }).join('') + '</tbody></table></section>' +
            (st !== 'expired' && !m.inherited ? '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p04="edit-access" data-ref="' + id + '">' + icon('edit') + 'Edytuj dostęp</button></div>' : '');
        } },
        { id: 'praca', label: 'Praca', n: work.length, render: function () {
          return work.length ? '<div class="p04-work">' + work.map(function (ref) { return PJ.rowHtml(ref); }).join('') + '</div><p class="pj-muted p04-small">Przy usunięciu z projektu ta praca przechodzi na inną osobę z przypiętą notatką.</p>' :
            '<div class="pj-empty">' + icon('check-circle') + '<b>Brak otwartej pracy</b><span>' + esc(x.first) + ' nie ma otwartych zadań w ' + esc(p.name) + '.</span></div>';
        } }
      ] }, o);
    doc.querySelectorAll('.p04-member.is-sel').forEach(function (r) { r.classList.remove('is-sel'); });
    var row = doc.querySelector('.p04-member[data-member="' + id + '"]');
    if (row) row.classList.add('is-sel');
  }
  function memberMenu(m) {
    var x = D.person(m.id), st = state(m), p = P();
    if (m.inherited) return [{ header: x.name }, { label: 'Nadpisz lokalnie…', icon: 'plus', run: function () { accessWindow(m, true); } }, { label: 'Otwórz u rodzica', icon: 'git-branch', href: settingsHref(m.from, 'czlonkowie') }];
    if (st === 'expired') return [{ header: x.name }, { label: 'Przywróć dostęp…', icon: 'restore', run: function () { accessWindow(m); } }, { sep: true }, { label: 'Usuń z listy', icon: 'trash', danger: true, run: function () { removeWindow(m); } }];
    return [{ header: x.name },
      { label: 'Edytuj dostęp…', icon: 'edit', run: function () { accessWindow(m); } },
      { label: 'Przekaż własność projektu…', icon: 'crown', disabled: m.owner ? 'To jest właściciel projektu' : m.id === meId() ? 'Nie możesz przekazać sobie' : !members(p).some(function (z) { return z.owner && z.id === meId(); }) ? 'Własność przekazuje właściciel' : undefined, run: function () { ownerWindow(m); } },
      { label: 'Otwórz pracę osoby', icon: 'board', run: function () { memberCtx(m.id); PJ.ctxTab('praca'); } },
      { sep: true },
      { label: 'Usuń z projektu…', icon: 'trash', danger: true, disabled: m.owner ? 'Właściciel nie może opuścić projektu; najpierw przekaż własność' : m.id === meId() ? 'Nie możesz usunąć siebie; poproś administratora' : undefined, run: function () { removeWindow(m); } }];
  }
  PJ.registerMenu('p04-member', function (anchor, id) { var m = memberOf(id); return m ? memberMenu(m) : []; });

  // ----- edit access: functions from the catalogue, project admin, confidential access, expiry -----
  function fnPicker(sel) { return '<div class="p04-fnpick">' + CATALOG.map(function (f) { return '<button class="p04-fnopt' + (sel.indexOf(f.id) >= 0 ? ' is-on' : '') + '" type="button" role="checkbox" aria-checked="' + (sel.indexOf(f.id) >= 0) + '" data-fnopt="' + esc(f.id) + '">' + icon('check') + esc(f.id) + '</button>'; }).join('') + '</div>'; }
  function untilChips(v) {
    var opts = [['', 'bez terminu'], ['2026-12-18', 'koniec Sprintu 50'], ['2026-12-31', '31.12.2026'], ['2027-03-31', '31.03.2027']];
    return '<span class="p04-untils">' + opts.map(function (o) { return '<button class="p04-uopt' + (o[0] === v ? ' is-on' : '') + '" type="button" data-uopt="' + o[0] + '">' + o[1] + '</button>'; }).join('') + '<input class="input" type="date" data-f="until" value="' + esc(v) + '" min="2026-12-04" aria-label="Data wygaśnięcia"></span>';
  }
  function bindPick(bd, st, onChange) {
    bd.addEventListener('click', function (e) {
      var f = e.target.closest('[data-fnopt]'), u = e.target.closest('[data-uopt]'), c = e.target.closest('[data-f-check]');
      if (f) { var id = f.getAttribute('data-fnopt'), at = st.fns.indexOf(id); if (at >= 0) st.fns.splice(at, 1); else st.fns.push(id); f.classList.toggle('is-on', at < 0); f.setAttribute('aria-checked', String(at < 0)); onChange(); }
      if (u) { st.until = u.getAttribute('data-uopt'); bd.querySelector('[data-f="until"]').value = st.until; bd.querySelectorAll('[data-uopt]').forEach(function (x) { x.classList.toggle('is-on', x === u); }); onChange(); }
      if (c) { var k = c.getAttribute('data-f-check'); st[k] = !st[k]; c.setAttribute('aria-checked', String(st[k])); onChange(); }
    });
    bd.addEventListener('change', function (e) { if (e.target.matches('[data-f="until"]')) { st.until = e.target.value; bd.querySelectorAll('[data-uopt]').forEach(function (x) { x.classList.toggle('is-on', x.getAttribute('data-uopt') === st.until); }); onChange(); } });
  }
  function accessWindow(m, local) {
    var x = D.person(m.id), restoring = state(m) === 'expired';
    var st = { fns: m.fns.slice(), admin: m.admin, conf: m.conf, until: restoring ? '' : m.until };
    var w = PJ.window({ title: local ? 'Nadpisz lokalnie: ' + x.name : restoring ? 'Przywróć dostęp: ' + x.name : 'Edytuj dostęp: ' + x.name, icon: 'users',
      body: '<div class="p04-acc-form"><div class="p04-acc-who">' + PJ.avatar(m.id) + '<span class="cell-2"><b>' + esc(x.name) + '</b><span class="cell-sub">' + esc(x.email) + (m.owner ? ' · właściciel projektu' : '') + '</span></span></div>' +
        '<div class="pj-sec-title">Funkcje</div>' + fnPicker(st.fns) +
        '<div class="p04-acc-opts"><label class="p04-acc-opt">' + check(st.admin, 'data-f-check="admin"', 'Administrator projektu') + '<span class="cell-2"><b>Administrator projektu</b><span class="cell-sub">członkowie, moduły i ustawienia</span></span></label>' +
        '<label class="p04-acc-opt">' + check(st.conf, 'data-f-check="conf"', 'Dostęp poufny') + '<span class="cell-2"><b>Dostęp poufny</b><span class="cell-sub">sprawy PSIRT i poufne elementy</span></span></label></div>' +
        '<div class="pj-sec-title">Wygasa</div>' + (m.owner ? '<p class="pj-muted p04-small">Właściciel jest członkiem bezterminowo.</p>' : untilChips(st.until)) +
        '<div class="pj-sec-title">Uprawnienia efektywne</div><div data-f="eff"></div>' + (local ? '<p class="pj-muted p04-small">Lokalne członkostwo nadpisuje dziedziczone; po usunięciu lokalnego wraca dostęp z rodzica.</p>' : '') + '</div>',
      foot: '<span class="pj-muted p04-small" data-f="hint"></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="save">' + icon('check') + (restoring ? 'Przywróć' : 'Zapisz') + '</button>',
      onOpen: function (bd) {
        var save = bd.querySelector('[data-f="save"]');
        function upd() {
          bd.querySelector('[data-f="eff"]').innerHTML = st.fns.length ? accessChips({ fns: st.fns, admin: st.admin, conf: st.conf }) : '<span class="pj-muted p04-small">Bez funkcji osoba nie ma dostępu do obszarów projektu.</span>';
          save.setAttribute('aria-disabled', st.fns.length ? 'false' : 'true');
          if (st.fns.length) save.removeAttribute('data-tip'); else save.setAttribute('data-tip', 'Wybierz co najmniej jedną funkcję');
        }
        bindPick(bd, st, upd);
        upd();
        save.addEventListener('click', function () {
          if (save.getAttribute('aria-disabled') === 'true') return;
          if (st.until && st.until <= TODAY) { toast('Data wygaśnięcia musi być w przyszłości', { tone: 'warn' }); return; }
          w.close();
          var list = members(P()), before = JSON.stringify(m);
          if (local) { var copy = { id: m.id, fns: st.fns, admin: st.admin, conf: st.conf, until: st.until, owner: false }; var at = list.indexOf(m); list.splice(at, 1, copy); render(); saved('Nadpisano lokalnie: ' + x.name, function () { list.splice(list.indexOf(copy), 1, m); render(); }); return; }
          m.fns = st.fns.slice(); m.admin = st.admin; m.conf = st.conf; m.until = st.until;
          render(); memberCtx(m.id, { open: false });
          saved((restoring ? 'Przywrócono dostęp: ' : 'Zapisano dostęp: ') + x.name + ' (' + m.fns.join(', ') + (m.until ? ', do ' + F.date(m.until) : '') + ')', function () { var b = JSON.parse(before); Object.keys(b).forEach(function (k) { m[k] = b[k]; }); render(); });
        });
      } });
    return w;
  }
  function ownerWindow(m) {
    var x = D.person(m.id), list = members(P()), owner = list.filter(function (z) { return z.owner; })[0];
    var w = PJ.window({ title: 'Przekazać własność projektu?', icon: 'crown', size: 'sm',
      body: '<p class="p04-wtext"><b>' + esc(x.name) + '</b> zostanie właścicielem ' + esc(P().name) + ': może usuwać projekt, przenosić go i przekazać własność dalej.</p><ul class="p04-wlist"><li>' + esc(D.person(owner.id).name) + ' zostaje administratorem projektu z dotychczasowymi funkcjami.</li><li>' + esc(x.name) + ' dostaje administrację i staje się członkiem bezterminowym.</li><li>Cofnąć może tylko nowy właściciel.</li></ul>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="go">' + icon('crown') + 'Przekaż własność</button>',
      onOpen: function (bd) { bd.querySelector('[data-f="go"]').addEventListener('click', function () {
        w.close();
        var b = { o: owner.owner, ma: m.admin, mu: m.until };
        owner.owner = false; owner.admin = true; m.owner = true; m.admin = true; m.until = '';
        render();
        saved('Właściciel projektu: ' + x.name, function () { owner.owner = b.o; m.owner = false; m.admin = b.ma; m.until = b.mu; render(); });
      }); } });
    return w;
  }
  // removal from the project: the shared deletion window with the handover of the person's work and a pinned note
  function removeWindow(m) {
    var x = D.person(m.id), p = P(), list = members(p), work = workOf(p, m.id), expired = state(m) === 'expired';
    var to = list.filter(function (z) { return z.id !== m.id && !z.inherited && state(z) !== 'expired'; });
    var handover = work.length ? '<section class="p04-handover"><div class="pj-sec-title">' + icon('forward') + 'Przekazanie pracy (' + work.length + ')</div><div class="p04-work">' + work.map(function (ref) { return PJ.rowHtml(ref); }).join('') + '</div>' +
      '<div class="pj-form p04-ho-form"><label for="p04-ho">Przekaż do</label><select class="select" id="p04-ho" data-ho="to">' + to.map(function (z) { var pz = D.person(z.id); return '<option value="' + z.id + '"' + (z.fns.some(function (f) { return m.fns.indexOf(f) >= 0; }) && z.id !== meId() ? ' selected' : '') + '>' + esc(pz.name + ' · ' + z.fns.join(', ')) + '</option>'; }).join('') + '</select>' +
      '<label for="p04-hn">Notatka *</label><textarea class="textarea" id="p04-hn" data-ho="note" rows="3" placeholder="Co jest zrobione, co zostało, gdzie szukać (przypięta do każdego zadania)"></textarea>' +
      '<span></span><span class="p04-ho-opts"><label>' + check(true, 'data-ho-check="watch"', 'Zostaw jako obserwatora') + 'zostaw ' + esc(x.first) + ' jako obserwatora zadań</label><label>' + check(true, 'data-ho-check="time"', 'Przenieś ewidencję czasu') + 'przenieś ewidencję czasu</label><label>' + check(true, 'data-ho-check="notify"', 'Powiadom') + 'powiadom (e-mail i Moja praca)</label></span></div></section>' : '';
    var e = effective(m), lost = AREAS.filter(function (a) { return e[a[0]]; }).map(function (a) { return a[1] + ' ' + LEVEL[e[a[0]]]; });
    var w = PJ.impactWindow({
      title: expired ? 'Usunąć z listy członków?' : 'Usunąć z projektu?', icon: 'user', name: x.name, kicker: esc(m.fns.join(', ')) + ' · ' + esc(p.name),
      goneTitle: 'Straci', goneIcon: 'lock',
      gone: expired ? [['users', 'Wpis na liście wygasłych', 'osoba i tak nie ma dostępu od ' + F.date(m.until)]] : [['shield', 'Dostęp do obszarów projektu', esc(lost.join(', ') || 'brak')], m.conf ? ['lock', 'Dostęp poufny', 'sprawy PSIRT i poufne elementy'] : null, ['bell', 'Powiadomienia i pozycje w „Mojej pracy”', 'z tego projektu']].filter(Boolean),
      stays: [['history', 'Historia, komentarze i wpisy czasu', 'z nazwiskiem autora'], ['audit', 'Wpis w dzienniku audytu', 'kto usunął i komu przekazał pracę']],
      extra: handover, undo: 'Do zamknięcia komunikatu: toast z „Cofnij” przywraca członkostwo i zadania. Później: zaproś ponownie.',
      confirm: work.length ? 'Usuń i przekaż (' + work.length + ')' : 'Usuń z projektu', confirmIcon: 'trash',
      onConfirm: function (bd) {
        var at = list.indexOf(m), recv = work.length ? D.person(bd.querySelector('[data-ho="to"]').value) : null, note = work.length ? bd.querySelector('[data-ho="note"]').value.trim() : '';
        list.splice(at, 1);
        PJ.ctx(null);
        render();
        saved(x.name + ' usunięty z projektu' + (recv ? '; ' + work.length + ' ' + PJ.plural(work.length, 'zadanie', 'zadania', 'zadań') + ' → ' + recv.name + ' z notatką „' + (note.length > 40 ? note.slice(0, 40) + '…' : note) + '”' : ''), function () { list.splice(at, 0, m); render(); });
      }
    });
    if (work.length) {
      var go = w.el.querySelector('[data-del="go"]'), note = w.el.querySelector('[data-ho="note"]');
      var lock = function () { var ok = !!note.value.trim(); go.setAttribute('aria-disabled', ok ? 'false' : 'true'); if (ok) go.removeAttribute('data-tip'); else go.setAttribute('data-tip', 'Wpisz notatkę przekazania'); };
      note.addEventListener('input', lock);
      w.el.addEventListener('click', function (ev) { var c = ev.target.closest('[data-ho-check]'); if (c) c.setAttribute('aria-checked', String(c.getAttribute('aria-checked') !== 'true')); });
      lock();
    }
    return w;
  }

  // ----- invitation: a person of the organisation or an agent, functions, level, confidential access, expiry -----
  function inviteWindow(preset) {
    preset = preset || {};
    var p = P(), list = members(p);
    var st = { kind: 'osoba', picked: preset.picked ? preset.picked.slice() : [], fns: preset.fns ? preset.fns.slice() : ['Developer'], level: 'fn', conf: false, until: preset.until || '', q: '' };
    function cands() {
      var has = function (id) { return list.some(function (m) { return m.id === id && !m.inherited && state(m) !== 'expired'; }); };
      var src = st.kind === 'osoba' ? D.people : D.agents;
      return src.filter(function (x) { return !has(x.id) && (!st.q || PJ.fold(x.name + ' ' + (x.fn || '')).indexOf(PJ.fold(st.q)) >= 0); });
    }
    var w = PJ.window({ title: 'Zaproś do projektu ' + p.name, icon: 'user-plus', size: 'lg',
      body: '<div class="p04-inv"><div class="p04-inv-left"><div class="segmented p04-inv-kind" data-inv="kind"><button type="button" data-kind="osoba" class="active">Osoba z organizacji</button><button type="button" data-kind="agent">Agent</button></div>' +
        '<label class="search-box p04-inv-q">' + icon('search') + '<input type="text" data-inv="q" placeholder="Szukaj po nazwisku albo funkcji" aria-label="Szukaj" autocomplete="off"></label><div class="p04-inv-list" data-inv="list"></div></div>' +
        '<div class="p04-inv-right"><div class="pj-sec-title">Zapraszani</div><div class="p04-inv-picked" data-inv="picked"></div>' +
        '<div class="pj-sec-title">Funkcje</div>' + fnPicker(st.fns) +
        '<div class="pj-sec-title">Poziom</div><div class="segmented p04-inv-level" data-inv="level"><button type="button" data-level="fn" class="active">Według funkcji</button><button type="button" data-level="ro">Tylko odczyt</button><button type="button" data-level="admin">Administrator projektu</button></div>' +
        '<label class="p04-acc-opt">' + check(false, 'data-f-check="conf"', 'Dostęp poufny') + '<span class="cell-2"><b>Dostęp poufny</b><span class="cell-sub" data-inv="confhint">sprawy PSIRT i poufne elementy</span></span></label>' +
        '<div class="pj-sec-title">Wygasa</div>' + untilChips(st.until) +
        '<div class="pj-sec-title">Uprawnienia efektywne</div><div data-inv="eff"></div></div></div>',
      foot: '<span class="pj-muted p04-small" data-inv="hint">Zaproszona osoba dostaje e-mail i pozycję w „Mojej pracy”.</span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-inv="go"></button>',
      onOpen: function (bd) {
        var go = bd.querySelector('[data-inv="go"]');
        function drawList() {
          var c = cands();
          bd.querySelector('[data-inv="list"]').innerHTML = c.length ? c.map(function (x) {
            var on = st.picked.indexOf(x.id) >= 0, agent = x.kind === 'agent';
            return '<button class="p04-inv-row' + (on ? ' is-on' : '') + '" type="button" data-pick="' + x.id + '" role="checkbox" aria-checked="' + on + '">' + PJ.avatar(x.id, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(x.name) + '</span><span class="cell-sub">' + (agent ? esc(x.fn) + ' · ' + esc(x.model) + (x.local ? ' (lokalny)' : ' (zewnętrzny)') : esc(x.fn) + (list.some(function (m) { return m.id === x.id; }) ? ' · członkostwo wygasło' : '')) + '</span></span>' + icon(on ? 'check' : 'plus') + '</button>';
          }).join('') : '<div class="pj-empty p04-inv-empty">' + icon('users') + '<b>Nikogo do zaproszenia</b><span>' + (st.kind === 'osoba' ? 'Wszyscy z organizacji pasujący do wyszukiwania są już członkami.' : 'Wszyscy agenci są już w projekcie (moduł Agenci).') + '</span></div>';
        }
        function drawRight() {
          bd.querySelector('[data-inv="picked"]').innerHTML = st.picked.length ? st.picked.map(function (id) { return '<span class="p04-inv-chip">' + PJ.avatar(id, { size: 'sm' }) + esc(D.person(id).name) + '<button class="pj-icon-btn is-sm" type="button" data-unpick="' + id + '" aria-label="Usuń: ' + esc(D.person(id).name) + '">' + icon('x') + '</button></span>'; }).join('') : '<span class="pj-muted p04-small">Wybierz osoby albo agentów z listy obok.</span>';
          var agent = st.picked.some(function (id) { return D.person(id).kind === 'agent'; });
          bd.querySelector('[data-inv="confhint"]').textContent = agent ? 'agent w sprawach poufnych działa tylko na modelu lokalnym' : 'sprawy PSIRT i poufne elementy';
          bd.querySelector('[data-inv="eff"]').innerHTML = st.fns.length ? accessChips({ fns: st.fns, admin: st.level === 'admin', conf: st.conf, readOnly: st.level === 'ro' }) : '<span class="pj-muted p04-small">Wybierz funkcję.</span>';
          var why = !st.picked.length ? 'Wybierz, kogo zaprosić' : !st.fns.length ? 'Wybierz co najmniej jedną funkcję' : '';
          go.innerHTML = icon('user-plus') + 'Zaproś' + (st.picked.length ? ' (' + st.picked.length + ')' : '');
          go.setAttribute('aria-disabled', why ? 'true' : 'false');
          if (why) go.setAttribute('data-tip', why); else go.removeAttribute('data-tip');
        }
        bindPick(bd, st, drawRight);
        bd.addEventListener('click', function (e) {
          var k = e.target.closest('[data-kind]'), lv = e.target.closest('[data-level]'), pk = e.target.closest('[data-pick]'), un = e.target.closest('[data-unpick]');
          if (k) { st.kind = k.getAttribute('data-kind'); bd.querySelectorAll('[data-kind]').forEach(function (b) { b.classList.toggle('active', b === k); }); drawList(); }
          if (lv) { st.level = lv.getAttribute('data-level'); bd.querySelectorAll('[data-level]').forEach(function (b) { b.classList.toggle('active', b === lv); }); drawRight(); }
          if (pk) { var id = pk.getAttribute('data-pick'), at = st.picked.indexOf(id); if (at >= 0) st.picked.splice(at, 1); else st.picked.push(id); drawList(); drawRight(); }
          if (un) { st.picked.splice(st.picked.indexOf(un.getAttribute('data-unpick')), 1); drawList(); drawRight(); }
        });
        bd.querySelector('[data-inv="q"]').addEventListener('input', function (e) { st.q = e.target.value; drawList(); });
        go.addEventListener('click', function () {
          if (go.getAttribute('aria-disabled') === 'true') return;
          if (st.until && st.until <= TODAY) { toast('Data wygaśnięcia musi być w przyszłości', { tone: 'warn' }); return; }
          w.close();
          var added = [], replaced = [];
          st.picked.forEach(function (id) {
            var mb = { id: id, fns: st.fns.slice(), admin: st.level === 'admin', readOnly: st.level === 'ro', conf: st.conf, until: st.until, owner: false, agent: D.person(id).kind === 'agent' };
            var old = list.filter(function (m) { return m.id === id; })[0];
            if (old) { replaced.push([list.indexOf(old), old, mb]); list.splice(list.indexOf(old), 1, mb); } else { list.push(mb); added.push(mb); }
          });
          render();
          saved('Zaproszono ' + st.picked.length + ' ' + PJ.plural(st.picked.length, 'osobę', 'osoby', 'osób') + ' (' + st.fns.join(', ') + (st.until ? ', do ' + F.date(st.until) : '') + '). E-mail wysłany', function () {
            added.forEach(function (mb) { list.splice(list.indexOf(mb), 1); }); replaced.forEach(function (r) { list.splice(list.indexOf(r[2]), 1, r[1]); }); render();
          });
        });
        drawList(); drawRight();
      } });
    return w;
  }

  // ----- the catalogue of functions: edit grants, new, delete (custom only), the matrix -----
  PJ.registerMenu('p04-fn', function (anchor, id) {
    var f = fnDef(id);
    if (!f) return [];
    return [{ header: f.id }, { label: 'Edytuj granty…', icon: 'edit', run: function () { fnWindow(f); } },
      { label: 'Usuń funkcję…', icon: 'trash', danger: true, disabled: f.builtin ? 'Funkcja z katalogu ról organizacji; zmienia ją Zarządzanie → Struktura organizacyjna' : undefined, run: function () { fnDelete(f); } }];
  });
  function fnWindow(f) {
    var isNew = !f, g = f ? JSON.parse(JSON.stringify(f.g)) : {};
    var w = PJ.window({ title: isNew ? 'Nowa funkcja projektu' : 'Granty: ' + f.id, icon: 'shield',
      body: '<div class="pj-form p04-fnform"><label for="p04-fnn">Nazwa</label><input class="input" id="p04-fnn" data-f="name" value="' + esc(f ? f.id : '') + '"' + (f && f.builtin ? ' readonly' : '') + ' placeholder="np. Analityk"><label for="p04-fnd">Opis</label><input class="input" id="p04-fnd" data-f="desc" value="' + esc(f ? f.desc : '') + '"></div>' +
        (f && f.builtin ? '<p class="pj-muted p04-small">Funkcja z katalogu ról organizacji: nazwa jest wspólna, granty dotyczą tylko tego projektu.</p>' : '') +
        '<table class="pj-matrix p04-grants"><thead><tr><th>Obszar</th><th>Poziom</th></tr></thead><tbody>' + AREAS.map(function (a) {
          return '<tr><td>' + esc(a[1]) + (areaOn(a) ? '' : ' <span class="pj-muted">· moduł wyłączony</span>') + '</td><td><span class="segmented p04-lv" data-area="' + a[0] + '">' + LEVEL.map(function (l, i) { return '<button type="button" data-lv="' + i + '" class="' + ((g[a[0]] || 0) === i ? 'active' : '') + '" data-tip="' + LEVEL_NAME[i] + '">' + l + '</button>'; }).join('') + '</span></td></tr>';
        }).join('') + '</tbody></table>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="save">' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        bd.addEventListener('click', function (e) { var b = e.target.closest('[data-lv]'); if (!b) return; var seg = b.parentNode; g[seg.getAttribute('data-area')] = +b.getAttribute('data-lv'); seg.querySelectorAll('[data-lv]').forEach(function (x) { x.classList.toggle('active', x === b); }); });
        bd.querySelector('[data-f="save"]').addEventListener('click', function () {
          var name = bd.querySelector('[data-f="name"]').value.trim(), desc = bd.querySelector('[data-f="desc"]').value.trim();
          if (!name) { toast('Wpisz nazwę funkcji', { tone: 'warn' }); return; }
          if (isNew && fnDef(name)) { toast('Funkcja ' + name + ' już jest w katalogu', { tone: 'warn' }); return; }
          w.close();
          if (isNew) { var nf = { id: name, desc: desc || 'Funkcja własna projektu', builtin: false, g: g }; CATALOG.push(nf); render(); saved('Dodano funkcję ' + name, function () { CATALOG.splice(CATALOG.indexOf(nf), 1); render(); }); return; }
          var before = { g: f.g, desc: f.desc };
          f.g = g; f.desc = desc || f.desc; render();
          saved('Zapisano granty funkcji ' + f.id + '; uprawnienia członków przeliczone', function () { f.g = before.g; f.desc = before.desc; render(); });
        });
      } });
    return w;
  }
  function fnDelete(f) {
    var who = members(P()).filter(function (m) { return m.fns.indexOf(f.id) >= 0; });
    return PJ.impactWindow({ title: 'Usunąć funkcję?', icon: 'shield', name: f.id, kicker: esc(f.desc),
      gone: [['shield', 'Funkcja i jej granty w tym projekcie', 'nie da się jej już przypisać'], ['users', who.length + ' ' + PJ.plural(who.length, 'osoba traci', 'osoby tracą', 'osób traci') + ' tę funkcję', esc(who.map(function (m) { return D.person(m.id).name; }).join(', ') || 'nikt jej nie ma')]],
      stays: [['user', 'Pozostałe funkcje tych osób', 'osoba bez żadnej funkcji zostaje członkiem bez dostępu do obszarów'], ['audit', 'Wpis w dzienniku audytu', '']],
      undo: 'Toast z „Cofnij” przywraca funkcję i przypisania.', confirm: 'Usuń funkcję',
      onConfirm: function () {
        var at = CATALOG.indexOf(f), had = who.map(function (m) { return [m, m.fns.slice()]; });
        CATALOG.splice(at, 1); who.forEach(function (m) { m.fns = m.fns.filter(function (x) { return x !== f.id; }); }); render();
        saved('Usunięto funkcję ' + f.id, function () { CATALOG.splice(at, 0, f); had.forEach(function (h) { h[0].fns = h[1]; }); render(); });
      } });
  }
  function matrixWindow() {
    return PJ.window({ title: 'Macierz uprawnień: obszar × funkcja', icon: 'table', size: 'lg',
      body: '<p class="p04-wtext">R odczyt, W zapis, A administracja. Obszar wyłączonego modułu jest przygaszony. Dostęp poufny i administratora nadaje się osobno przy członku.</p><div class="p04-matrix-scroll"><table class="pj-matrix p04-matrix"><thead><tr><th>Obszar</th>' + CATALOG.map(function (f) { return '<th>' + esc(f.id) + '</th>'; }).join('') + '</tr></thead><tbody>' +
        AREAS.map(function (a) { return '<tr class="' + (areaOn(a) ? '' : 'is-off') + '"><td>' + esc(a[1]) + '</td>' + CATALOG.map(function (f) { var l = f.g[a[0]] || 0; return '<td><span class="p04-acc-c" data-l="' + l + '">' + LEVEL[l] + '</span></td>'; }).join('') + '</tr>'; }).join('') + '</tbody></table></div>' });
  }

  // =============================================================================
  // Section: Dane i wyszukiwanie (flows of ingest and search, model of the project, reasoning of summaries, TentaGraf switches)
  // =============================================================================
  // flows, model aliases, reasoning levels and the settings of each project: PJ_DATA.rag (one source with P03 and P18)
  var FLOWS = D.rag.flows, MODELS = D.rag.models, REASONING = D.rag.reasoning;
  function rag(p) { return D.rag.of(p.id); }
  function flowOf(kind, id) { return FLOWS[kind].filter(function (f) { return f.id === id; })[0]; }
  function itemStats(p) { var it = D.itemsOf(p.id); return { n: it.length, chunks: it.reduce(function (a, x) { return a + (x.chunks || 0); }, 0), facts: it.reduce(function (a, x) { return a + (x.graphFacts || 0); }, 0) }; }
  function flowRow(kind, label, r) {
    var cur = flowOf(kind, r[kind]);
    return fieldRow(label, '<span class="p04-flow">' + selectHtml(kind, FLOWS[kind].map(function (f) { return [f.id, f.name + (f.factory ? ' (fabryczny)' : '')]; }), r[kind], 'data-rag') +
      (cur.factory ? (cur.edited ? '<span class="p04-tag is-lock" data-tip="' + esc('Zmieniony ' + F.date(cur.edited.at) + ' przez ' + D.person(cur.edited.by).name + ': ' + cur.edited.what) + '" data-tip-wide>' + icon('edit', 'icon-sm') + 'fabryczny, zmieniony ' + F.date(cur.edited.at) + '</span><button class="btn btn-sm btn-ghost" type="button" data-p04="factory" data-ref="' + kind + '">' + icon('restore') + 'Przywróć fabryczny</button>' :
        '<span class="p04-tag">' + icon('check', 'icon-sm') + 'fabryczny, bez zmian</span>') : '<span class="p04-tag">' + icon('user', 'icon-sm') + 'własny · ' + esc(D.person(cur.by).name) + '</span>') +
      '<button class="btn btn-sm btn-ghost" type="button" data-p04="flowbuilder" data-ref="' + esc(cur.id) + '">' + icon('external') + 'Flow Builder</button></span>', null, label + ' przepływ');
  }
  function renderData(host) {
    var p = P(), r = rag(p), s = itemStats(p), g = D.graphOf(p.id);
    var gcard = function (key, title, on, desc, cost) {
      return '<div class="p04-row p04-gsw' + (on ? ' is-on' : '') + '" data-search="' + esc(title + ' TentaGraf graf') + '"><span class="p04-mod-ico">' + icon('graph') + '</span><span class="cell-2"><span class="p04-mod-name">' + esc(title) + PJ.st(on ? 'ok' : 'muted', on ? 'włączone' : 'wyłączone') + '</span><span class="p04-mod-desc">' + esc(desc) + '</span>' +
        '<span class="p04-cost">' + icon('alert', 'icon-sm') + esc(cost) + '</span></span><button class="toggle' + (on ? ' on' : '') + '" type="button" role="switch" aria-checked="' + on + '" data-graph="' + key + '" aria-label="' + esc(title) + '"></button></div>';
    };
    host.innerHTML = '<p class="p04-intro">Chat i przetwarzanie Danych nie mają własnego wyboru modelu ani przepływu: decydują te ustawienia projektu.</p>' +
      '<section class="p04-group"><h3 class="p04-group-title">Przetwarzanie i wyszukiwanie</h3><div class="p04-card p04-form">' +
      flowRow('ingest', 'Przepływ ingestu', r) + flowRow('search', 'Przepływ wyszukiwania', r) +
      fieldRow('Model projektu', selectHtml('model', MODELS, r.model, 'data-rag'), 'Model odpowiedzi w Chacie i bloków, które o niego proszą. ' + (p.id === 'nextapp' ? 'Projekt ma dane poufne: tylko modele lokalne.' : 'Aliasy z Narzędzi AI.'), 'Model projektu alias') +
      fieldRow('Rozumowanie streszczeń', selectHtml('reasoning', REASONING, r.reasoning, 'data-rag'), 'Poziom rozumowania przy streszczeniach plików (alias rag-llm). Wyższy jest dokładniejszy i wolniejszy.', 'Poziom rozumowania streszczeń') +
      '</div></section>' +
      '<section class="p04-group"><h3 class="p04-group-title">TentaGraf<span class="p04-group-note">każdy przełącznik zapisuje się osobno, po potwierdzeniu kosztu</span></h3><div class="p04-card">' +
      gcard('graph', 'Ekstrakcja grafu', r.graph, 'Przy przetwarzaniu Danych model wyciąga encje i fakty z każdego fragmentu. ' + (s.n ? 'Teraz w grafie: ' + F.int(g.facts) + ' ' + PJ.plural(g.facts, 'fakt', 'fakty', 'faktów') + ' z ' + F.int(g.withGraph) + ' ' + PJ.plural(g.withGraph, 'dokumentu', 'dokumentów', 'dokumentów') + ' z grafem (' + F.int(g.fragments) + ' ' + PJ.plural(g.fragments, 'fragment', 'fragmenty', 'fragmentów') + ' w projekcie).' : 'Projekt nie ma jeszcze elementów danych.'), 'Koszt: 2 wywołania modelu na fragment' + (s.chunks ? ' (' + F.int(s.chunks) + ' fragmentów w projekcie)' : '')) +
      gcard('graphSearch', 'TentaGraf w wyszukiwaniu', r.graphSearch, 'Wyszukiwanie dokłada fragmenty powiązane faktami z grafu do wektorów i słów.', 'Koszt: 1 wywołanie agenta tentagraf-filtr na pytanie, ok. +0,8 s do odpowiedzi') +
      '</div><div class="pj-actions p04-under"><a class="btn btn-sm btn-ghost" href="p03-dane.html' + (p.id === 'nextapp' ? '' : '?projekt=' + p.id) + '">' + icon('database') + 'Dane projektu: przetwarzanie i graf</a></div></section>';
  }
  function graphWindow(key) {
    var p = P(), r = rag(p), s = itemStats(p), g = D.graphOf(p.id), on = !r[key], title = key === 'graph' ? 'Ekstrakcja grafu' : 'TentaGraf w wyszukiwaniu';
    var calls = s.chunks * 2, minutes = Math.round(calls / 2.1 / 60);
    var body = key === 'graph' ? (on ? '<ul class="p04-wlist"><li>Nowe i zmienione pliki przejdą ekstrakcję: 2 wywołania modelu na fragment (encje, potem trójki).</li><li>Istniejące ' + F.int(s.chunks) + ' fragmentów: ok. ' + F.int(calls) + ' wywołań, ' + (minutes >= 60 ? Math.floor(minutes / 60) + ' h ' + (minutes % 60) + ' min' : minutes + ' min') + ' na węźle atlas. Uruchomisz to osobno w Danych: „Zbuduj brakujące”.</li><li>Odpowiedzi modelu są zapamiętywane, więc ponowne przetworzenie tego samego tekstu nic nie kosztuje.</li></ul>' :
      '<ul class="p04-wlist"><li>Nowe pliki nie dostaną grafu. Plik przetworzony ponownie traci swój stary wkład w graf.</li><li>Istniejące ' + F.int(g.facts) + ' ' + PJ.plural(g.facts, 'fakt zostaje', 'fakty zostają', 'faktów zostaje') + ', dopóki pliki się nie zmienią.</li><li>Bez kosztu modelu przy przetwarzaniu.</li></ul>') :
      (on ? '<ul class="p04-wlist"><li>Każde pytanie w Chacie: +1 wywołanie agenta tentagraf-filtr (wybór faktów), ok. +0,8 s.</li><li>Graf, który nie jest gotowy albo ma inne embeddingi, jest pomijany z adnotacją w przebiegu.</li></ul>' :
        '<ul class="p04-wlist"><li>Wyszukiwanie tylko po wektorach i słowach; ani jeden wiersz grafu nie jest czytany.</li><li>Graf zostaje i dalej się buduje, jeśli ekstrakcja jest włączona.</li></ul>');
    var w = PJ.window({ title: (on ? 'Włączyć: ' : 'Wyłączyć: ') + title + '?', icon: 'graph', size: 'sm',
      body: '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + (on ? 'Koszt po włączeniu' : 'Skutek wyłączenia') + '</div><div class="pj-box-text">' + body + '</div></div><p class="p04-wtext p04-small">To ustawienie zapisuje się osobno od reszty sekcji, dopiero po potwierdzeniu.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn ' + (on ? 'btn-primary' : 'btn-danger') + '" type="button" data-f="go">' + icon(on ? 'play' : 'pause') + (on ? 'Włącz i zapisz' : 'Wyłącz i zapisz') + '</button>',
      onOpen: function (bd) { bd.querySelector('[data-f="go"]').addEventListener('click', function () { w.close(); r[key] = on; render(); saved(title + ': ' + (on ? 'włączone' : 'wyłączone') + ' (zapisane osobno)', function () { r[key] = !on; render(); }); }); } });
    return w;
  }
  function factoryWindow(kind) {
    var r = rag(P()), f = flowOf(kind, r[kind]);
    var w = PJ.window({ title: 'Przywrócić fabryczny przepływ?', icon: 'restore', size: 'sm',
      body: '<p class="p04-wtext"><b>' + esc(f.name) + '</b> wróci do grafu z tej wersji TentaFlow.</p><ul class="p04-wlist"><li>Zmiana z ' + F.date(f.edited.at) + ' (' + esc(D.person(f.edited.by).name) + '): ' + esc(f.edited.what) + '.</li><li>Wersja zmieniona zostaje w historii przepływu (Flow Builder → Wersje).</li><li>Dotyczy każdego projektu, który używa tego przepływu.</li></ul>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="go">' + icon('restore') + 'Przywróć fabryczny</button>',
      onOpen: function (bd) { bd.querySelector('[data-f="go"]').addEventListener('click', function () { w.close(); var was = f.edited; f.edited = null; render(); saved('Przywrócono fabryczny przepływ: ' + f.name, function () { f.edited = was; render(); }); }); } });
    return w;
  }

  // =============================================================================
  // Section: Typy zadań (each type goes through its procedure; custom types, active or not, inherited from the parent)
  // =============================================================================
  var ROUTES = [
    { id: 'feature', label: 'Funkcjonalność', type: 'feature', proc: 'rozwoj-funkcji', active: true }, { id: 'tech', label: 'Techniczne', type: 'tech', proc: 'rozwoj-funkcji', active: true },
    { id: 'bug', label: 'Błąd', type: 'bug', proc: 'obsluga-bledu', active: true }, { id: 'security', label: 'Bezpieczeństwo', type: 'security', proc: 'podatnosc', active: true },
    { id: 'client', label: 'Zgłoszenie klienta', type: 'client', proc: 'zgloszenie-sla', active: true }, { id: 'release', label: 'Wydanie', icon: 'rocket', proc: 'wydanie', active: true },
    { id: 'incident', label: 'Incydent', icon: 'alert', proc: 'incydent', active: true },
    { id: 'spike', label: 'Spike (badanie)', icon: 'search', proc: 'rozwoj-funkcji', custom: true, active: false, desc: 'Krótkie badanie techniczne zakończone wnioskiem, bez kodu produkcyjnego' }
  ];
  var OWN_TYPES = {};
  function typesOf(p, own) {
    if (!own && inh(p) && inh(p).types && parentOf(p)) return typesOf(parentOf(p));
    if (!OWN_TYPES[p.id]) OWN_TYPES[p.id] = p.id === 'nextapp' ? ROUTES : ROUTES.filter(function (r) { return !r.custom; }).map(function (r) { var c = {}; Object.keys(r).forEach(function (k) { c[k] = r[k]; }); return c; });
    return OWN_TYPES[p.id];
  }
  var routeSel = 'bug';
  // procedures a task type can follow: those for tasks (not the offer approval, the release or the client ticket)
  function TASK_PROCS() { return D.procedures.filter(function (x) { return !x.mandatory && ['akceptacja-budzetu', 'wydanie', 'zgloszenie-sla'].indexOf(x.id) < 0; }); }
  // tasks of THIS type in progress in the project (not the procedure's total: two types share Rozwój funkcji)
  function routeOpen(r) { return r.type ? D.tasksOf(P().id).filter(function (t) { return t.type === r.type && ['gotowe', 'wydanie'].indexOf(t.step) < 0; }).length : 0; }
  function routeRow(r, locked) {
    var p = D.proc(r.proc), badge = r.type ? PJ.typeBadge(r.type) : '<span class="pj-type">' + icon(r.icon) + esc(r.label) + '</span>';
    var ctl = p.mandatory ? '<span class="p04-proc-fixed" data-tip="Procedura obowiązkowa (CRA): nie da się jej zamienić w projekcie" data-tip-wide>' + icon('lock', 'icon-sm') + esc(p.name) + ' <span class="pj-muted">' + p.version + '</span></span>'
      : '<select class="select p04-proc-sel" data-route="' + r.id + '" aria-label="Procedura dla: ' + esc(r.label) + '"' + (locked ? ' disabled' : '') + '>' + TASK_PROCS().map(function (x) { return '<option value="' + x.id + '"' + (x.id === r.proc ? ' selected' : '') + '>' + esc(x.name + ' ' + x.version) + '</option>'; }).join('') + '</select>';
    return '<div class="p04-row p04-route' + (r.id === routeSel ? ' is-sel' : '') + (r.active ? '' : ' is-inactive') + '" data-route-row="' + r.id + '" data-search="' + esc(r.label + ' ' + p.name) + '"><span class="p04-route-t">' + badge +
      '<span class="p04-route-kind">' + (r.custom ? 'własny' : 'wbudowany') + (r.active ? '' : ' · nieaktywny') + '</span></span><span class="p04-arrow">' + icon('arrow-r') + '</span>' + ctl +
      '<span class="p04-route-n" data-tip="Zadania tego typu w toku w projekcie">' + (r.active ? routeOpen(r) + ' w toku' : '-') + '</span><button class="pj-icon-btn is-sm" type="button" data-route-preview="' + r.id + '" aria-label="Podgląd procedury: ' + esc(r.label) + '" data-tip="Podgląd procedury">' + icon('eye') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p04-type" data-ref="' + r.id + '" aria-label="Więcej: ' + esc(r.label) + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
  }
  function previewHtml(r) {
    var p = D.proc(r.proc);
    var CAT = { todo: 'Do zrobienia', doing: 'W toku', review: 'Weryfikacja', done: 'Gotowe' };
    return '<div class="p04-preview"><div class="p04-preview-head">' + icon('workflow') + '<b>' + esc(p.name) + '</b><span class="pj-key">' + p.version + '</span>' + (p.mandatory ? PJ.st('conf', 'obowiązkowa', 'lock') : '') + '<span class="pj-spacer"></span>' +
      '<button class="btn btn-sm" type="button" data-proc-diagram="' + p.id + '">' + icon('maximize') + 'Diagram</button></div>' +
      '<div class="p04-preview-sub">' + esc(r.label) + ' → ' + esc(p.name) + ' · dla: ' + esc(p.for) + ' · ' + p.steps.length + ' kroków · ' + (p.inProgress || 0) + ' ' + PJ.plural(p.inProgress || 0, 'instancja', 'instancje', 'instancji') + ' w toku</div>' +
      '<ol class="p04-steps">' + p.steps.map(function (s, i) { return '<li data-cat="' + s.cat + '"><span class="p04-step-n">' + (i + 1) + '</span><span class="cell-2"><span class="p04-step-l">' + esc(s.label) + '</span><span class="cell-sub">' + CAT[s.cat] + '</span></span></li>'; }).join('') + '</ol>' +
      '<div class="pj-actions"><a class="btn btn-sm btn-ghost" href="p13-procedury.html">' + icon('workflow') + 'Biblioteka procedur</a></div></div>';
  }
  function renderTypes(host) {
    var p = P(), list = typesOf(p), par = parentOf(p), locked = !!(inh(p) && inh(p).types && par);
    var r = list.filter(function (x) { return x.id === routeSel; })[0] || list[0];
    routeSel = r.id;
    host.innerHTML = '<div class="p04-intro">Każdy typ zadania idzie swoją procedurą. Zmiana dotyczy nowych zadań; zadania w toku kończą procedurę, w której zaczęły. Procedury z kłódką wynikają z CRA.' +
      '<span class="p04-storage">' + icon('paperclip', 'icon-sm') + 'Załączniki zadań: 2,4 GB z 20 GB<span class="pj-progress" style="--p:.12"><i></i></span></span></div>' +
      (locked ? '<div class="pj-box p04-inhbox"><div class="pj-box-title">' + icon('git-branch') + 'Typy dziedziczone z ' + esc(par.name) + '</div><div class="pj-box-text">Zmieniasz je w ustawieniach rodzica albo odłączasz w sekcji Podstawowe.</div><div class="pj-box-acts"><a class="btn btn-sm" href="' + settingsHref(par.id, 'procedury') + '" data-same-tab>' + icon('settings') + 'Typy zadań ' + esc(par.name) + '</a></div></div>' : '') +
      '<div class="p04-split"><div class="p04-card">' + list.map(function (x) { return routeRow(x, locked); }).join('') + '</div>' + previewHtml(r) + '</div>';
  }
  function setRoute(id, proc) {
    var r = typesOf(P()).filter(function (x) { return x.id === id; })[0], before = r.proc;
    if (before === proc) return;
    r.proc = proc; routeSel = id; render();
    saved(r.label + ' → ' + D.proc(proc).name + ' ' + D.proc(proc).version + '. Zadania w toku zostają przy dotychczasowej procedurze', function () { r.proc = before; render(); });
  }
  PJ.registerMenu('p04-type', function (anchor, id) {
    var p = P(), list = typesOf(p), r = list.filter(function (x) { return x.id === id; })[0], locked = !!(inh(p) && inh(p).types && parentOf(p));
    if (!r) return [];
    var why = locked ? 'Typy dziedziczone z rodzica' : !r.custom ? 'Typ wbudowany: zmieniasz tylko jego procedurę' : undefined;
    return [{ header: r.label }, { label: 'Podgląd procedury', icon: 'eye', run: function () { routeSel = id; render(); } },
      { label: 'Edytuj typ…', icon: 'edit', disabled: why, run: function () { typeWindow(r); } },
      { label: r.active ? 'Dezaktywuj' : 'Aktywuj', icon: r.active ? 'pause' : 'play', disabled: why, run: function () { r.active = !r.active; render(); saved(r.label + ': ' + (r.active ? 'aktywny, dostępny w „Nowe zadanie”' : 'nieaktywny; istniejące zadania zostają'), function () { r.active = !r.active; render(); }); } }];
  });
  function typeWindow(r) {
    var isNew = !r, p = P(), list = typesOf(p);
    var w = PJ.window({ title: isNew ? 'Nowy typ zadania' : 'Typ zadania: ' + r.label, icon: 'workflow', size: 'sm',
      body: '<div class="pj-form"><label for="p04-ti">Identyfikator</label><input class="input mono" id="p04-ti" data-f="id" value="' + esc(r ? r.id : '') + '"' + (r ? ' readonly' : '') + ' placeholder="np. analiza"><label for="p04-tn">Nazwa</label><input class="input" id="p04-tn" data-f="name" value="' + esc(r ? r.label : '') + '" placeholder="np. Analiza wymagań">' +
        '<label for="p04-td">Opis</label><textarea class="textarea" id="p04-td" data-f="desc" rows="2">' + esc(r && r.desc || '') + '</textarea><label for="p04-tp">Procedura</label>' + selectHtml('proc', TASK_PROCS().map(function (x) { return [x.id, x.name + ' ' + x.version]; }), r ? r.proc : 'rozwoj-funkcji', 'data-f') +
        '<span class="pj-form-hint span">Identyfikator: mała litera, potem litery, cyfry albo podkreślenie (2-32 znaki); po zapisie się nie zmienia.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="save">' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) { bd.querySelector('[data-f="save"]').addEventListener('click', function () {
        var id = bd.querySelector('[data-f="id"]').value.trim(), name = bd.querySelector('[data-f="name"]').value.trim(), desc = bd.querySelector('[data-f="desc"]').value.trim(), proc = bd.querySelector('[data-f="proc"]').value;
        if (!/^[a-z][a-z0-9_]{1,31}$/.test(id) || !name) { toast(!name ? 'Wpisz nazwę typu' : 'Identyfikator: mała litera i 1-31 znaków a-z, 0-9, _', { tone: 'warn' }); return; }
        if (isNew && list.some(function (x) { return x.id === id; })) { toast('Typ ' + id + ' już istnieje', { tone: 'warn' }); return; }
        w.close();
        if (isNew) { var nr = { id: id, label: name, icon: 'check-square', proc: proc, custom: true, active: true, desc: desc }; list.push(nr); routeSel = id; render(); saved('Dodano typ zadania ' + name + ' → ' + D.proc(proc).name, function () { list.splice(list.indexOf(nr), 1); render(); }); return; }
        var b = { label: r.label, desc: r.desc, proc: r.proc }; r.label = name; r.desc = desc; r.proc = proc; render();
        saved('Zapisano typ zadania ' + name, function () { r.label = b.label; r.desc = b.desc; r.proc = b.proc; render(); });
      }); } });
    return w;
  }
  function openDiagram(procId) {
    var p = D.proc(procId), active = D.tasks.filter(function (t) { return t.proc === procId; })[0], step = active ? active.step : p.steps[0].id;
    PJ.procDiagram(procId, step, active ? { due: active.due } : {});
  }

  // =============================================================================
  // Section: Tagi (labels of data elements and tasks: add, rename everywhere, delete, number of uses)
  // =============================================================================
  var TAGS = {};
  function tagsOf(p) {
    if (TAGS[p.id]) return TAGS[p.id];
    var m = {};
    D.itemsOf(p.id).forEach(function (it) { (it.labels || []).forEach(function (l) { m[l] = (m[l] || 0) + 1; }); });
    TAGS[p.id] = Object.keys(m).map(function (k) { return { name: k, items: m[k] }; }).sort(function (a, b) { return b.items - a.items || a.name.localeCompare(b.name); });
    return TAGS[p.id];
  }
  function renderTags(host) {
    var p = P(), list = tagsOf(p);
    host.innerHTML = '<p class="p04-intro">Tagi to etykiety elementów danych i zadań projektu. Zmiana nazwy działa wszędzie naraz; tag o istniejącej nazwie łączy się z nim.</p>' +
      '<div class="p04-tagadd"><input class="input" data-p04="tag-name" placeholder="Nowy tag, np. umowa" aria-label="Nowy tag" maxlength="40"><button class="btn btn-sm" type="button" data-p04="tag-add">' + icon('plus') + 'Dodaj</button></div>' +
      (list.length ? '<div class="p04-card p04-tagcard">' + list.map(function (t) {
        return '<div class="p04-row p04-tagrow" data-search="' + esc(t.name) + '"><span class="pj-label p04-tagname">' + icon('tag', 'icon-sm') + esc(t.name) + '</span><span class="p04-tag-n">' + (t.items ? t.items + ' ' + PJ.plural(t.items, 'element danych', 'elementy danych', 'elementów danych') : 'jeszcze nieużyty') + '</span>' +
          '<button class="pj-icon-btn is-sm" type="button" data-tag-rename="' + esc(t.name) + '" aria-label="Zmień nazwę: ' + esc(t.name) + '" data-tip="Zmień nazwę wszędzie">' + icon('edit') + '</button><button class="pj-icon-btn is-sm" type="button" data-tag-del="' + esc(t.name) + '" aria-label="Usuń tag: ' + esc(t.name) + '" data-tip="Usuń tag">' + icon('trash') + '</button></div>';
      }).join('') + '</div>' : '<div class="pj-empty">' + icon('tag') + '<b>Brak tagów</b><span>Dodaj pierwszy powyżej albo nadaj etykietę elementowi w Danych.</span></div>');
  }
  function addTag() {
    var inp = q('tag-name'), name = inp.value.trim().toLowerCase(), list = tagsOf(P());
    if (!name) { inp.focus(); toast('Wpisz nazwę tagu', { tone: 'info' }); return; }
    if (list.some(function (t) { return t.name === name; })) { toast('Tag „' + name + '” już jest', { tone: 'info' }); return; }
    var t = { name: name, items: 0 }; list.unshift(t); render();
    saved('Dodano tag „' + name + '”', function () { list.splice(list.indexOf(t), 1); render(); });
  }
  function tagWindow() {
    var w = PJ.window({ title: 'Nowy tag', icon: 'tag', size: 'sm',
      body: '<div class="pj-form"><label for="p04-tn2">Nazwa</label><input class="input" id="p04-tn2" data-f="n" autofocus maxlength="40" placeholder="np. umowa"><span class="pj-form-hint span">Tag od razu można nadać elementom w Danych i zadaniom.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="go">' + icon('plus') + 'Dodaj</button>',
      onOpen: function (bd) { bd.querySelector('[data-f="go"]').addEventListener('click', function () { var v = bd.querySelector('[data-f="n"]').value; if (!v.trim()) { toast('Wpisz nazwę tagu', { tone: 'info' }); return; } w.close(); q('tag-name').value = v; addTag(); }); } });
    return w;
  }
  function renameTag(name) {
    var list = tagsOf(P()), t = list.filter(function (x) { return x.name === name; })[0];
    var w = PJ.window({ title: 'Zmień nazwę tagu', icon: 'tag', size: 'sm',
      body: '<div class="pj-form"><label for="p04-tr">Nowa nazwa</label><input class="input" id="p04-tr" data-f="n" value="' + esc(name) + '" autofocus maxlength="40"><span class="pj-form-hint span" data-f="hint"></span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="go">' + icon('check') + 'Zmień wszędzie</button>',
      onOpen: function (bd) {
        var inp = bd.querySelector('[data-f="n"]'), hint = bd.querySelector('[data-f="hint"]');
        function upd() { var v = inp.value.trim().toLowerCase(), other = list.filter(function (x) { return x.name === v && x !== t; })[0]; hint.textContent = other ? 'Połączy się z tagiem „' + v + '” (' + other.items + '): razem ' + (other.items + t.items) + ' elementów.' : 'Zmieni się w ' + t.items + ' ' + PJ.plural(t.items, 'elemencie', 'elementach', 'elementach') + ' danych i w zapisanych filtrach.'; }
        inp.addEventListener('input', upd); upd();
        bd.querySelector('[data-f="go"]').addEventListener('click', function () {
          var v = inp.value.trim().toLowerCase();
          if (!v || v === name) { w.close(); return; }
          w.close();
          var other = list.filter(function (x) { return x.name === v && x !== t; })[0], at = list.indexOf(t);
          if (other) { other.items += t.items; list.splice(at, 1); render(); saved('Połączono „' + name + '” z „' + v + '”', function () { other.items -= t.items; list.splice(at, 0, t); render(); }); return; }
          t.name = v; render(); saved('Zmieniono nazwę tagu: „' + name + '” → „' + v + '” w ' + t.items + ' elementach', function () { t.name = name; render(); });
        });
      } });
    return w;
  }
  function deleteTag(name) {
    var list = tagsOf(P()), t = list.filter(function (x) { return x.name === name; })[0];
    return PJ.impactWindow({ title: 'Usunąć tag?', icon: 'tag', name: name, kicker: t.items + ' ' + PJ.plural(t.items, 'użycie', 'użycia', 'użyć'),
      gone: [['tag', 'Tag znika z ' + t.items + ' ' + PJ.plural(t.items, 'elementu', 'elementów', 'elementów') + ' danych i z zadań', 'filtry zapisane z tym tagiem pokażą wszystko']],
      stays: [['database', 'Elementy danych i zadania', 'bez zmian poza tagiem'], ['audit', 'Wpis w dzienniku audytu', '']],
      undo: 'Toast z „Cofnij” przywraca tag na wszystkich elementach.', confirm: 'Usuń tag',
      onConfirm: function () { var at = list.indexOf(t); list.splice(at, 1); render(); saved('Usunięto tag „' + name + '”', function () { list.splice(at, 0, t); render(); }); } });
  }

  // =============================================================================
  // Section: Kalendarz pracy (working hours, holidays, preview of a due date)
  // =============================================================================
  var DAYS = ['pn', 'wt', 'śr', 'cz', 'pt', 'sb', 'nd'];
  var cal = { days: [1, 1, 1, 1, 1, 0, 0], from: '08:00', to: '18:00', tz: 'Europe/Warsaw',
    holidays: D.holidays.filter(function (h) { return h[0] >= TODAY; }).map(function (h) { return h.slice(); }) };
  var calPreview = { start: '2026-12-04T17:30', dur: 120 };
  var DUR = [[120, '2 h rob. (reakcja P2)'], [600, '1 dzień rob. (obejście P2)'], [3000, '5 dni rob. (rozwiązanie P2)']];
  function hm(s) { var p = s.split(':'); return +p[0] * 60 + +p[1]; }
  function pad2(n) { return (n < 10 ? '0' : '') + n; }
  function isoOf(min) { var d = new Date(min * 60000); return d.getUTCFullYear() + '-' + pad2(d.getUTCMonth() + 1) + '-' + pad2(d.getUTCDate()) + 'T' + pad2(d.getUTCHours()) + ':' + pad2(d.getUTCMinutes()); }
  function dayInfo(dayMin) {
    var d = new Date(dayMin * 60000), wd = (d.getUTCDay() + 6) % 7, iso = isoOf(dayMin).slice(0, 10);
    var hol = cal.holidays.filter(function (h) { return h[0] === iso; })[0];
    return { work: !!cal.days[wd] && !hol, wd: wd, iso: iso, hol: hol };
  }
  function addWork(startIso, minutes) {
    var t = D.time.toMin(startIso), from = hm(cal.from), to = hm(cal.to), left = minutes, skipped = [], guard = 0;
    if (to <= from || !cal.days.some(Boolean)) return null;
    while (left > 0 && guard++ < 400) {
      var day = Math.floor(t / 1440) * 1440, info = dayInfo(day);
      if (!info.work) { skipped.push(info.hol ? F.date(info.iso) + ' ' + info.hol[1] : F.date(info.iso) + ' ' + DAYS[info.wd]); t = day + 1440 + from; continue; }
      var s = Math.max(t, day + from), e = day + to;
      if (s >= e) { t = day + 1440 + from; continue; }
      var take = Math.min(left, e - s);
      left -= take; t = s + take;
    }
    return { end: isoOf(t), skipped: skipped };
  }
  function wdName(iso) { var d = new Date(D.time.toMin(iso) * 60000); return ['nd', 'pn', 'wt', 'śr', 'cz', 'pt', 'sb'][d.getUTCDay()]; }
  function previewResult() {
    var r = addWork(calPreview.start, calPreview.dur);
    if (!r) return '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('alert') + 'Brak godzin pracy</div><div class="pj-box-text">Ustaw co najmniej jeden dzień i godziny, w których koniec jest po początku.</div></div>';
    return '<div class="p04-calres"><span class="p04-calres-from">' + wdName(calPreview.start) + ' ' + F.dt(calPreview.start) + '</span>' + icon('arrow-r') + '<b>' + wdName(r.end) + ' ' + F.dt(r.end) + '</b></div>' +
      '<div class="p04-hint">' + (r.skipped.length ? 'Pominięte dni: ' + esc(r.skipped.slice(0, 6).join(', ')) + (r.skipped.length > 6 ? ' i ' + (r.skipped.length - 6) + ' więcej' : '') + '.' : 'Bez pominiętych dni.') + ' Liczone w strefie ' + esc(cal.tz) + '.</div>';
  }
  function renderCalendar(host) {
    var ex = [['2026-12-04T17:30', 120, 'Zgłoszenie P2 w piątek 17:30, reakcja 2 h rob.'], ['2026-12-23T15:00', 600, 'Obejście 1 dzień rob. przed świętami']];
    host.innerHTML = '<div class="p04-intro">Kalendarz pracy projektu liczy terminy zadań i kroków procedur. Zegary SLA zgłoszeń liczą się według kalendarza z umowy klienta (np. Premium 24/7: P1 całą dobę, P2 pn-pt 8-18).</div>' +
      '<div class="p04-split"><div class="p04-card p04-form">' +
      fieldRow('Dni pracy', '<span class="p04-days" role="group" aria-label="Dni pracy">' + DAYS.map(function (d, i) { return '<button class="p04-day' + (cal.days[i] ? ' on' : '') + '" type="button" data-day="' + i + '" aria-pressed="' + !!cal.days[i] + '">' + d + '</button>'; }).join('') + '</span>', null, 'Dni pracy') +
      fieldRow('Godziny', '<span class="p04-hours"><input class="input" type="time" data-cal="from" value="' + cal.from + '" aria-label="Od"><span>-</span><input class="input" type="time" data-cal="to" value="' + cal.to + '" aria-label="Do"></span>', null, 'Godziny pracy') +
      fieldRow('Strefa czasowa', '<select class="select" data-cal="tz" aria-label="Strefa czasowa"><option' + (cal.tz === 'Europe/Warsaw' ? ' selected' : '') + '>Europe/Warsaw</option><option' + (cal.tz === 'UTC' ? ' selected' : '') + '>UTC</option></select>', 'Zmiana czasu jest uwzględniana w terminach.') +
      fieldRow('Święta', '<div class="p04-hols">' + cal.holidays.map(function (h, i) { return '<span class="p04-hol"><span class="pj-key">' + F.date(h[0]) + '</span>' + esc(h[1]) + '<button class="pj-icon-btn is-sm" type="button" data-hol-del="' + i + '" aria-label="Usuń ' + esc(h[1]) + '">' + icon('x') + '</button></span>'; }).join('') +
        '<button class="btn btn-sm btn-ghost" type="button" data-p04="hol-add">' + icon('plus') + 'Dzień wolny</button></div>', 'Kalendarz świąt: Polska, uzupełniany co roku. Lista pokazuje najbliższe dni.', 'Święta dni wolne') +
      '</div><div class="p04-preview"><div class="p04-preview-head">' + icon('timer') + '<b>Podgląd przeliczenia terminu</b></div>' +
      '<div class="pj-form p04-calform"><label>Początek</label><input class="input" type="datetime-local" data-calp="start" value="' + calPreview.start + '" aria-label="Początek">' +
      '<label>Czas</label><select class="select" data-calp="dur" aria-label="Czas">' + DUR.map(function (d) { return '<option value="' + d[0] + '"' + (d[0] === calPreview.dur ? ' selected' : '') + '>' + d[1] + '</option>'; }).join('') + '</select></div>' +
      '<div data-p04="calres">' + previewResult() + '</div>' +
      '<div class="pj-sec-title">' + icon('list') + 'Przykłady</div>' + ex.map(function (e) { var r = addWork(e[0], e[1]); return '<button class="p04-ex" type="button" data-ex="' + e[0] + '|' + e[1] + '"><span>' + esc(e[2]) + '</span><b>' + (r ? wdName(r.end) + ' ' + F.dt(r.end) : '-') + '</b></button>'; }).join('') + '</div></div>';
  }
  function calChanged(label, undoState) { render(); saved('Kalendarz: ' + label, function () { cal = undoState; render(); }); }
  function copyCal() { return { days: cal.days.slice(), from: cal.from, to: cal.to, tz: cal.tz, holidays: cal.holidays.map(function (h) { return h.slice(); }) }; }
  function holidayWindow() {
    var w = PJ.window({ title: 'Dzień wolny', icon: 'calendar', size: 'sm',
      body: '<div class="pj-form"><label>Data</label><input class="input" type="date" data-field="d" value="2026-12-31" autofocus aria-label="Data"><label>Nazwa</label><input class="input" data-field="n" value="Inwentaryzacja" aria-label="Nazwa"><span class="pj-form-hint">Terminy zadań przesuną się o ten dzień.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p04w="hol">' + icon('plus') + 'Dodaj</button>',
      onOpen: function (bd) { bd.querySelector('[data-p04w="hol"]').addEventListener('click', function () { var d = bd.querySelector('[data-field="d"]').value, n = bd.querySelector('[data-field="n"]').value.trim() || 'Dzień wolny'; if (!d) { toast('Wybierz datę', { tone: 'warn' }); return; } w.close(); var before = copyCal(); cal.holidays.push([d, n]); cal.holidays.sort(function (a, b) { return a[0] < b[0] ? -1 : 1; }); calChanged('dodano ' + F.date(d) + ' ' + n, before); }); } });
  }

  // =============================================================================
  // Sections: Integracje, Retencja
  // =============================================================================
  var settings = { ciToken: 'tfp_na_8c41••••••••3f9c', notify: true, notes: true, pushScan: true, retChat: '365', retAudit: '365', retTrash: '30' };
  function switchRow(key, label, hint) { return fieldRow(label, '<button class="toggle' + (settings[key] ? ' on' : '') + '" type="button" role="switch" aria-checked="' + !!settings[key] + '" data-setting="' + key + '" aria-label="' + esc(label) + '"></button>', hint); }
  function renderIntegrations(host) {
    var p = P(), repo = p.repo, g = D.git;
    host.innerHTML = '<div class="p04-card p04-form">' +
      (repo ? fieldRow('Repozytorium', '<span class="p04-repo">' + icon(repo.provider === 'github' ? 'git' : 'repo') + '<span class="pj-key">' + esc(repo.url) + '</span>' + PJ.st('ok', 'webhook działa') + '</span>', 'Gałąź <span class="pj-key">' + esc(repo.branch) + '</span> @ <span class="pj-key">' + esc(repo.commit) + '</span> · ostatnie doręczenie ' + F.timeOrDt(g.lastDelivery) + '. Od dostawcy bierzemy tylko kod, zdarzenia oraz stan PR/MR i CI.', 'Repozytorium git webhook')
        : fieldRow('Repozytorium', '<span class="pj-muted">brak</span> <a class="btn btn-sm" href="p22-repozytoria.html?scene=podepnij' + (p.id === 'nextapp' ? '' : '&projekt=' + p.id) + '">' + icon('plus') + 'Podepnij repozytorium</a>', null, 'Repozytorium git')) +
      fieldRow('Token Trybu CI', '<span class="p04-token"><span class="pj-key" data-p04="token">' + esc(settings.ciToken) + '</span><button class="btn btn-sm" type="button" data-copy="' + esc(settings.ciToken) + '" data-copy-label="Token skopiowany (wklej jako zmienną CI TENTAFLOW_TOKEN)">' + icon('copy') + 'Kopiuj</button><button class="btn btn-sm btn-ghost" type="button" data-p04="token-new">' + icon('refresh') + 'Wygeneruj nowy</button></span>',
        'Pipeline wysyła wyniki skanów tym tokenem. Gotowe fragmenty <span class="pj-key">.gitlab-ci.yml</span> i GitHub Actions są w <a class="pj-link" href="p20-uslugi-bezpieczenstwa.html?scene=ci">Serwisy → Bezpieczeństwo → Tryb CI</a>.', 'Token CI') +
      switchRow('pushScan', 'Skan przy każdym push', 'Skanery z Serwisów dostają repozytorium i commit; kod nie opuszcza organizacji.') +
      switchRow('notify', 'E-mail przy eskalacji', 'Przy SLA i CRA e-mail jest obowiązkowy dla eskalacji, niezależnie od tego przełącznika.') +
      switchRow('notes', 'Projekt w Notatkach', 'Notatki mogą być podpięte do projektu i trafiać do Danych.') +
      '</div><div class="pj-actions p04-under"><a class="btn btn-sm" href="p17-integracje.html">' + icon('plug') + 'Integracje git organizacji</a></div>';
  }
  function renderRetention(host) {
    host.innerHTML = '<div class="p04-card p04-form">' +
      fieldRow('Rozmowy Chatu', selectHtml('retChat', [['90', '90 dni'], ['365', '1 rok'], ['0', 'bez limitu']], settings.retChat), 'Rozmowy są prywatne: każdy widzi tylko swoje.', 'Rozmowy Chatu retencja') +
      fieldRow('Dziennik audytu AI', selectHtml('retAudit', [['183', '183 dni (minimum)'], ['365', '1 rok'], ['1095', '3 lata']], settings.retAudit), 'Nie może być krótszy niż 183 dni.', 'Dziennik audytu AI') +
      fieldRow('Kosz elementów danych', selectHtml('retTrash', [['7', '7 dni'], ['30', '30 dni'], ['90', '90 dni']], settings.retTrash), 'Usunięte elementy wracają z kosza razem z fragmentami i grafem.', 'Kosz elementów danych') +
      fieldRow('Dokumentacja CRA', '<span class="p04-lockv">' + icon('lock', 'icon-sm') + D.retention.craYears + ' lat od wprowadzenia wydania</span>', 'Polityka organizacji i zobowiązania umowne: dokumentację techniczną i dowody wydań przechowujemy ' + D.retention.craYears + ' lat (wzorem CRA art. 13 ust. 13, który obejmie wydania wprowadzone od 11.12.2027); nie da się skrócić w projekcie.', 'Dokumentacja CRA') +
      '</div>';
  }

  // =============================================================================
  // Section: Eksport (scope node or with subprojects, runs, vectors, names, progress with a log, download), import, archive, delete
  // =============================================================================
  var exp = { scope: 'node', runs: true, vectors: true, names: false, state: 'idle', log: [], k: 0, result: null };
  function expNodes(p) { return exp.scope === 'tree' ? [p].concat(p.children.map(D.project)) : [p]; }
  function renderExport(host) {
    var p = P(), kids = p.children.map(D.project), s = itemStats(p), nodes = expNodes(p), running = exp.state === 'running';
    var caseOpen = D.psirt.some(function (c) { return (c.products || []).indexOf(p.id) >= 0; });
    var opt = function (key, title, hint) { return '<label class="p04-exp-opt">' + check(exp[key], 'data-exp="' + key + '"' + (running ? ' aria-disabled="true"' : ''), title) + '<span class="cell-2"><b>' + esc(title) + '</b><span class="cell-sub">' + hint + '</span></span></label>'; };
    host.innerHTML = '<section class="p04-group"><h3 class="p04-group-title">Eksport projektu</h3><div class="p04-card p04-expcard">' +
      '<div class="p04-exp-row"><span class="p04-exp-l">Zakres</span><span class="segmented" data-p04="scope"><button type="button" data-scope="node" class="' + (exp.scope === 'node' ? 'active' : '') + '"' + (running ? ' aria-disabled="true" data-tip="Eksport w toku"' : '') + '>Sam projekt</button><button type="button" data-scope="tree" class="' + (exp.scope === 'tree' ? 'active' : '') + '"' + (running ? ' aria-disabled="true" data-tip="Eksport w toku"' : kids.length ? '' : ' aria-disabled="true" data-tip="Projekt nie ma podprojektów"') + '>Z podprojektami' + (kids.length ? ' (' + kids.length + ')' : '') + '</button></span>' +
      '<span class="p04-exp-nodes">' + nodes.map(function (n) { return '<span class="p04-mchip">' + icon(D.types[n.type].icon) + esc(n.name) + '</span>'; }).join('') + '</span></div>' +
      '<div class="p04-exp-opts">' + opt('runs', 'Przebiegi', 'wyniki rund testów i przebiegów agentów z artefaktami') + opt('vectors', 'Wektory', 'import na tym samym modelu embeddingów bez ponownego przetwarzania; ' + (s.chunks ? F.int(s.chunks) + ' fragmentów' : 'brak fragmentów')) +
      opt('names', 'Nazwiska osób', 'domyślnie zamiast nazwisk są identyfikatory; włącz tylko dla kopii wewnętrznej') + '</div>' +
      '<div class="p04-exp-note">' + icon('shield-check', 'icon-sm') + '<span>Sekrety są czyszczone, środowiska wracają do akceptacji, harmonogramy są wyłączone. Pliki mają sumy SHA-256 w manifeście.</span></div>' +
      (exp.state !== 'idle' ? '<div class="p04-exp-run"><div class="p04-exp-phase" data-p04="phase">' + esc(exp.state === 'done' ? 'Gotowe' : (exp.log[exp.log.length - 1] || 'Start')) + '</div><div class="pj-progress' + (exp.state === 'done' ? ' is-ok' : '') + '"><i style="--p:' + (exp.state === 'done' ? 1 : exp.k / EXP_PHASES.length) + '" data-p04="expbar"></i></div><pre class="p04-log" data-p04="log">' + esc(exp.log.map(function (l) { return '10:30  ' + l; }).join('\n')) + '</pre>' +
        (exp.state === 'done' ? '<div class="p04-exp-done">' + icon('check-circle') + '<span class="cell-2"><b>' + esc(exp.result.file) + '</b><span class="cell-sub">' + exp.result.size + ' · ' + exp.result.what + '</span></span><button class="btn btn-sm btn-primary" type="button" data-p04="download">' + icon('download') + 'Pobierz</button><button class="btn btn-sm btn-ghost" type="button" data-p04="exp-again">Nowy eksport</button></div>' : '') + '</div>' : '') +
      '</div></section>' +
      '<section class="p04-group"><h3 class="p04-group-title">Import i cykl życia</h3><div class="p04-card">' +
      '<div class="p04-row p04-exp"><div class="p04-exp-ico">' + icon('upload') + '</div><div class="cell-2"><b>Import archiwum</b><span class="p04-hint">Tworzy nowy projekt (z podprojektami) z archiwum; podgląd drzewa i decyzja o wektorach przed importem.</span></div><a class="btn btn-sm" href="p02-projekty.html?scene=import">' + icon('upload') + 'Importuj w Projektach</a></div>' +
      '<div class="p04-row p04-exp"><div class="p04-exp-ico">' + icon('archive') + '</div><div class="cell-2"><b>Archiwizuj projekt</b><span class="p04-hint">Tryb tylko do odczytu; dane zostają, przywrócenie w Projektach.</span></div><button class="btn btn-sm" type="button" data-p04="archive">' + icon('archive') + 'Archiwizuj…</button></div>' +
      '<div class="p04-row p04-exp is-danger"><div class="p04-exp-ico">' + icon('trash') + '</div><div class="cell-2"><b>Usuń trwale</b><span class="p04-hint">' + (caseOpen ? 'Zablokowane: dowody CRA i otwarta sprawa PSIRT.' : '30 dni w koszu organizacji, potem nieodwracalnie; wymaga wpisania nazwy.') + '</span></div><a class="btn btn-sm btn-danger" href="' + (p.id === 'nextapp' ? 'p28-kosz.html?scene=blokada' : 'p28-kosz.html?scene=usun-projekt&projekt=' + p.id) + '">' + icon('trash') + 'Usuń…</a></div>' +
      '</div></section>';
  }
  var EXP_PHASES = ['Punkt kontrolny bazy (TRUNCATE) i migawka VACUUM INTO', 'Czyszczenie sekretów, środowiska do akceptacji, harmonogramy wyłączone', 'Pliki danych z sumami SHA-256', 'Wektory', 'Graf TentaGraf', 'Przebiegi i artefakty', 'Manifest i podpis archiwum'];
  function runExport() {
    if (exp.state === 'running') return;
    if (section !== 'eksport') go('eksport');
    var p = P(), s = itemStats(p), nodes = expNodes(p);
    var phases = EXP_PHASES.filter(function (x, i) { return !(i === 3 && !exp.vectors) && !(i === 5 && !exp.runs); }).map(function (x, i) { return i === 2 ? x + ': ' + F.int(s.n) + ' elementów' : x; });
    exp.state = 'running'; exp.log = []; exp.k = 0;
    render();
    function step() {
      if (exp.k >= phases.length) {
        exp.state = 'done';
        exp.result = { file: p.id + (exp.scope === 'tree' ? '-z-podprojektami' : '') + '-2026-12-03.tfproj.zip', size: F.bytes(Math.round((p.id === 'nextapp' ? 1.4e9 : 0.2e9) * (exp.vectors ? 1.4 : 1) * nodes.length)), what: nodes.length + ' ' + PJ.plural(nodes.length, 'projekt', 'projekty', 'projektów') + (exp.vectors ? ', z wektorami' : '') + (exp.runs ? ', z przebiegami' : '') + (exp.names ? ', z nazwiskami' : ', bez nazwisk') };
        if (section === 'eksport') render();
        toast('Archiwum gotowe: ' + exp.result.file, { icon: 'download', action: { label: 'Pobierz', run: download } });
        return;
      }
      exp.log.push(phases[exp.k]); exp.k++;
      if (section === 'eksport') {
        var ph = q('phase'), bar = q('expbar'), log = q('log');
        if (ph) { ph.textContent = phases[exp.k - 1]; bar.style.setProperty('--p', exp.k / phases.length); log.textContent = exp.log.map(function (l) { return '10:30  ' + l; }).join('\n'); log.scrollTop = log.scrollHeight; }
      }
      if (reduce) step(); else setTimeout(step, 420);
    }
    step();
  }
  function download() { toast('Pobieranie ' + exp.result.file + ' przez podpisany link (ważny 15 min)', { icon: 'download' }); }
  function archiveWindow() {
    var p = P(), cases = D.psirt.filter(function (c) { return (c.products || []).indexOf(p.id) >= 0; }), tickets = p.type === 'utrzymanie' ? D.ticketsOf(p.id) : [];
    var blocks = [];
    if (cases.length) blocks.push('Otwarta sprawa PSIRT ' + cases.map(function (c) { return c.key; }).join(', ') + ': CRA wymaga obsługi podatności przez cały okres wsparcia produktu.');
    if (tickets.length) blocks.push(tickets.length + ' otwartych zgłoszeń pod SLA: zgłoszenia się zamyka, nie archiwizuje razem z projektem.');
    return PJ.impactWindow({ title: 'Archiwizować projekt?', icon: D.types[p.type].icon, windowIcon: 'archive', name: p.name, kicker: esc(D.types[p.type].label) + (p.key ? ' · ' + p.key : ''),
      goneTitle: 'Zatrzyma się', goneIcon: 'pause', gone: [['edit', 'Edycja: tryb tylko do odczytu', 'dane i ustawienia można przeglądać'], ['zap', 'Automaty projektu', 'przetwarzanie, harmonogramy, webhooki, przypomnienia']],
      stays: [['database', 'Dane, zadania i historia', 'bez zmian'], ['users', 'Członkowie i funkcje', 'wrócą razem z projektem']],
      undo: 'Przywrócenie w Projektach (filtr Zarchiwizowane) oddaje projekt w tym samym stanie.', blocks: blocks, blockTitle: 'Archiwizacja zablokowana', blockTip: 'Najpierw usuń blokady', confirm: 'Archiwizuj', confirmIcon: 'archive',
      onConfirm: function () { saved('Zarchiwizowano ' + p.name + ': tylko do odczytu', function () { toast('Przywrócono ' + p.name, { icon: 'restore' }); }); } });
  }

  // =============================================================================
  // Rendering, navigation, events
  // =============================================================================
  var RENDER = { podstawowe: renderBasics, moduly: renderModules, dostep: renderAccess, dane: renderData, typy: renderTypes, tagi: renderTags, kalendarz: renderCalendar, integracje: renderIntegrations, retencja: renderRetention, eksport: renderExport };
  var PRIMARY = {
    dostep: ['share', 'share', 'Udostępnij'], typy: ['type-new', 'plus', 'Nowy typ zadania'], tagi: ['tag-focus', 'plus', 'Nowy tag'], eksport: ['export', 'download', 'Eksportuj projekt']
  };
  function renderNav() {
    q('nav').innerHTML = '<div class="p04-nav-head">' + esc(P().fullName || P().name) + '</div>' + SECTIONS.map(function (s) { return '<button class="p04-nav-item' + (s[0] === section ? ' active' : '') + '" type="button" data-section="' + s[0] + '"' + (s[0] === section ? ' aria-current="true"' : '') + '>' + icon(s[2]) + '<span>' + s[1] + '</span></button>'; }).join('');
  }
  function render() {
    var main = q('main'), scroll = main.scrollTop, pr = PRIMARY[section];
    renderNav();
    q('title').textContent = SECTIONS.filter(function (s) { return s[0] === section; })[0][1];
    q('primary').innerHTML = pr ? '<button class="btn btn-primary" type="button" data-p04="' + pr[0] + '" aria-label="' + pr[2] + '"' + (pr[0] === 'export' && exp.state === 'running' ? ' aria-disabled="true" data-tip="Eksport w toku"' : '') + '>' + icon(pr[1]) + '<span class="pj-btn-text">' + pr[2] + '</span></button>' : '';
    RENDER[section](main);
    PJ.hydrate(main);
    applySearch();
    main.scrollTop = scroll;
  }
  // the current section again: back to its top with the search cleared
  function go(id) { section = id; PJ.ui.set('section', id); query = ''; q('search').value = ''; q('main').scrollTop = 0; render(); }
  var query = '';
  function applySearch() {
    var f = PJ.fold(query.trim()), main = q('main'), any = false;
    main.querySelectorAll('.p04-row').forEach(function (r) { var hit = !f || PJ.fold(r.getAttribute('data-search') || r.textContent).indexOf(f) >= 0; r.hidden = !hit; if (hit) any = true; });
    main.querySelectorAll('.p04-group').forEach(function (g) { g.hidden = !!f && !g.querySelector('.p04-row:not([hidden])'); });
    var empty = main.querySelector('.p04-noresult');
    if (f && !any && !empty) main.insertAdjacentHTML('beforeend', '<div class="p04-noresult pj-empty">' + icon('search') + '<b>Nic w tej sekcji</b><span>Zmień wyszukiwanie albo przejdź do innej sekcji.</span></div>');
    else if ((any || !f) && empty) empty.remove();
  }
  q('search').addEventListener('input', function (e) { query = e.target.value; applySearch(); });

  doc.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || !t.closest('.app') || t.closest('.window-backdrop')) return;
    if ((n = t.closest('[data-section]'))) { go(n.getAttribute('data-section')); return; }
    if ((n = t.closest('[data-mod-toggle]'))) { if (n.getAttribute('aria-disabled') === 'true') return; var id = n.getAttribute('data-mod-toggle'); if (isOn(id)) disableWindow(id); else enable(id); return; }
    if ((n = t.closest('[data-mod-info]'))) { doc.querySelectorAll('.p04-mod.is-sel').forEach(function (x) { x.classList.remove('is-sel'); }); n.parentNode.classList.add('is-sel'); moduleCtx(n.getAttribute('data-mod-info')); return; }
    if ((n = t.closest('[data-p04-cell]'))) {
      if (n.getAttribute('aria-disabled') === 'true') return;
      var pc = P(), fm = n.getAttribute('data-p04-cell').split('|'), base = matrixOf(pc), was0 = pc.matrix;
      pc.matrix = JSON.parse(JSON.stringify(base));
      var cur = pc.matrix[fm[0]][fm[1]] || '-', nx = LEVEL[(LEVEL.indexOf(cur) + 1) % 4];
      pc.matrix[fm[0]][fm[1]] = nx; render();
      saved(fm[0] + ' · ' + fm[1] + ': ' + cur + ' → ' + nx + ' (macierz projektu)', function () { if (was0) pc.matrix = was0; else delete pc.matrix; render(); });
      return;
    }
    if ((n = t.closest('[data-p04-narrow]'))) {
      if (n.getAttribute('aria-disabled') === 'true') return;
      var pn = P(), kr = n.getAttribute('data-p04-narrow').split(':'), mode = n.getAttribute('data-mode') || 'none', list0 = (pn.narrow || []).slice();
      // the current choice changes nothing: say so instead of a silent click
      if (n.classList.contains('active')) { PJ.toast('Bez zmian: ' + refName({ kind: kr[0], ref: kr[1] }) + ' ma już ustawione „' + n.textContent.trim() + '”', { tone: 'info', icon: 'info' }); return; }
      var rest = list0.filter(function (c) { return !(c.kind === kr[0] && c.ref === kr[1]); });
      pn.narrow = mode === 'keep' ? rest : rest.concat([mode === 'read' ? { kind: kr[0], ref: kr[1], level: 'read' } : { kind: kr[0], ref: kr[1] }]);
      render();
      var nn = D.effectiveAccess(pn.id).length, what = { keep: 'Przywrócono w podprojekcie: ', read: 'Tylko odczyt w podprojekcie: ', none: 'Wyłączono w podprojekcie: ' }[mode];
      saved(what + refName({ kind: kr[0], ref: kr[1] }) + ' · dostęp: ' + nn + ' ' + PJ.plural(nn, 'osoba', 'osoby', 'osób'), function () { pn.narrow = list0; render(); });
      return;
    }
    if ((n = t.closest('[data-member-open]'))) { memberCtx(n.getAttribute('data-member-open')); return; }
    if ((n = t.closest('[data-p04="svc-toggle"]'))) { servicesOpen = !servicesOpen; render(); return; }
    if ((n = t.closest('[data-route-preview]'))) { routeSel = n.getAttribute('data-route-preview'); render(); return; }
    if ((n = t.closest('[data-route-row]')) && !t.closest('select, button, [data-tip]')) { routeSel = n.getAttribute('data-route-row'); render(); return; }
    if ((n = t.closest('[data-proc-diagram]'))) { openDiagram(n.getAttribute('data-proc-diagram')); return; }
    if ((n = t.closest('[data-day]'))) { var before = copyCal(), i = +n.getAttribute('data-day'); cal.days[i] = cal.days[i] ? 0 : 1; calChanged((cal.days[i] ? 'dzień pracy ' : 'wolne w ') + DAYS[i], before); return; }
    if ((n = t.closest('[data-hol-del]'))) { var b2 = copyCal(), h = cal.holidays.splice(+n.getAttribute('data-hol-del'), 1)[0]; calChanged('usunięto ' + F.date(h[0]) + ' ' + h[1], b2); return; }
    if ((n = t.closest('[data-ex]'))) { var pr = n.getAttribute('data-ex').split('|'); calPreview.start = pr[0]; calPreview.dur = +pr[1]; render(); return; }
    if ((n = t.closest('[data-conf]'))) { var mb = memberOf(n.getAttribute('data-conf')); mb.conf = !mb.conf; render(); saved((mb.conf ? 'Nadano' : 'Odebrano') + ' dostęp poufny: ' + D.person(mb.id).name, function () { mb.conf = !mb.conf; render(); }); return; }
    if ((n = t.closest('[data-setting]'))) { var k = n.getAttribute('data-setting'); settings[k] = !settings[k]; render(); saved((settings[k] ? 'Włączono: ' : 'Wyłączono: ') + n.getAttribute('aria-label'), function () { settings[k] = !settings[k]; render(); }); return; }
    if ((n = t.closest('[data-inh]'))) { inheritWindow(n.getAttribute('data-inh')); return; }
    if ((n = t.closest('[data-graph]'))) { graphWindow(n.getAttribute('data-graph')); return; }
    if ((n = t.closest('[data-tag-rename]'))) { renameTag(n.getAttribute('data-tag-rename')); return; }
    if ((n = t.closest('[data-tag-del]'))) { deleteTag(n.getAttribute('data-tag-del')); return; }
    if ((n = t.closest('[data-scope]'))) { if (n.getAttribute('aria-disabled') === 'true' || exp.state === 'running') return; exp.scope = n.getAttribute('data-scope'); render(); return; }
    if ((n = t.closest('[data-exp]'))) { if (n.getAttribute('aria-disabled') === 'true') return; var ek = n.getAttribute('data-exp'); exp[ek] = !exp[ek]; render(); return; }
    if ((n = t.closest('[data-p04]'))) {
      var what = n.getAttribute('data-p04');
      if (what === 'invite') inviteWindow();
      else if (what === 'share') shareWindow();
      else if (what === 'matrix-reset') { var pm0 = P(), was = pm0.matrix; delete pm0.matrix; render(); saved('Macierz jak w szablonie ' + D.templateOf(pm0.id).label, function () { pm0.matrix = was; render(); }); }
      else if (what === 'matrix') matrixWindow();
      else if (what === 'fn-new') fnWindow(null);
      else if (what === 'edit-access') accessWindow(memberOf(n.getAttribute('data-ref')));
      else if (what === 'move') moveWindow();
      else if (what === 'factory') factoryWindow(n.getAttribute('data-ref'));
      else if (what === 'flowbuilder') toast('Przepływ ' + n.getAttribute('data-ref') + ' otwiera się w Flow Builder (aplikacja poza zestawem)', { tone: 'info', icon: 'workflow' });
      else if (what === 'type-new') typeWindow(null);
      else if (what === 'tag-focus') tagWindow();
      else if (what === 'tag-add') addTag();
      else if (what === 'hol-add') holidayWindow();
      else if (what === 'export') { if (n.getAttribute('aria-disabled') !== 'true') runExport(); }
      else if (what === 'exp-again') { exp.state = 'idle'; exp.log = []; render(); }
      else if (what === 'download') download();
      else if (what === 'archive') archiveWindow();
      else if (what === 'token-new') { var old = settings.ciToken; settings.ciToken = 'tfp_' + (P().key || 'pr').toLowerCase() + '_' + Math.random().toString(16).slice(2, 6) + '••••••••' + Math.random().toString(16).slice(2, 6); render(); saved('Nowy token Trybu CI. Stary przestanie działać za 24 h', function () { settings.ciToken = old; render(); }); }
    }
  });
  doc.addEventListener('keydown', function (e) { if (e.key === 'Enter' && e.target.matches && e.target.matches('[data-p04="tag-name"]')) { e.preventDefault(); addTag(); } });
  doc.addEventListener('change', function (e) {
    var el = e.target;
    if (!el.closest || !el.closest('[data-p04="main"]')) return;
    if (el.hasAttribute('data-p04-why')) { whySel = el.value; render(); return; }
    if (el.hasAttribute('data-route')) { setRoute(el.getAttribute('data-route'), el.value); return; }
    if (el.hasAttribute('data-calp')) { var k = el.getAttribute('data-calp'); calPreview[k] = k === 'dur' ? +el.value : el.value; var res = q('calres'); if (res) res.innerHTML = previewResult(); return; }
    if (el.hasAttribute('data-cal')) { var before = copyCal(), key = el.getAttribute('data-cal'); cal[key] = el.value; calChanged(key === 'tz' ? 'strefa ' + el.value : 'godziny ' + cal.from + '-' + cal.to, before); return; }
    if (el.hasAttribute('data-rag')) {
      var rk = el.getAttribute('data-rag'), r = rag(P()), was = r[rk], lbl = el.options[el.selectedIndex].text;
      r[rk] = el.value; render();
      saved({ ingest: 'Przepływ ingestu: ', search: 'Przepływ wyszukiwania: ', model: 'Model projektu: ', reasoning: 'Rozumowanie streszczeń: ' }[rk] + lbl, function () { r[rk] = was; render(); });
      return;
    }
    var f = el.getAttribute('data-field');
    if (f && settings[f] !== undefined) { var w2 = settings[f]; settings[f] = el.value; saved('Zapisano retencję: ' + el.options[el.selectedIndex].text, function () { settings[f] = w2; render(); }); return; }
    if (f) onFieldChange(el);
  });
  PJ.on('project', function () { PJ.ctx(null); servicesOpen = sc.scene === 'narzedzia'; if (exp.state !== 'running') { exp.state = 'idle'; exp.log = []; } render(); });

  // =============================================================================
  // Scenes
  // =============================================================================
  render();
  function scrollToMod(id) { var r = doc.querySelector('[data-mod="' + id + '"]'); if (r && r.scrollIntoView) r.scrollIntoView({ block: 'center' }); }
  if (sc.scene === 'ml') {
    scrollToMod('ml');
    setTimeout(function () { if (!isOn('ml')) enable('ml'); scrollToMod('ml'); moduleCtx('ml', { open: PJ.bp() === 'wide' }); }, reduce ? 0 : 700);
  } else if (sc.scene === 'wylacz') {
    scrollToMod('wydania');
    disableWindow('wydania');
  } else if (sc.scene === 'blokada') {
    scrollToMod('bezpieczenstwo');
    var lk = lockOf('bezpieczenstwo');
    if (lk) toast(lk.text, { tone: 'info', icon: 'lock', duration: 9000 });
    moduleCtx('bezpieczenstwo', { open: PJ.bp() === 'wide' });
  } else if (sc.scene === 'narzedzia') {
    setTimeout(function () { var s = q('svc'); if (s && s.scrollIntoView) s.scrollIntoView({ block: 'center' }); }, 0);
  } else if (sc.scene === 'bez-rozliczen') {
    scrollToMod('finanse');
    moduleCtx('finanse', { open: PJ.bp() === 'wide' });
  } else if (sc.scene === 'dziedziczenie') {
    inheritWindow('modules');
  } else if (sc.scene === 'dostep') {
    whySel = 'mk'; render();
  } else if (sc.scene === 'czlonkowie') {
    memberCtx('pz', { open: PJ.bp() === 'wide' });
  } else if (sc.scene === 'zapros') {
    inviteWindow({ picked: ['rk'], fns: ['Koordynator zgłoszeń'], until: '2027-03-31' });
  } else if (sc.scene === 'procedury') {
    routeSel = 'bug'; render();
  } else if (sc.scene === 'eksport') {
    exp.scope = 'node'; runExport();
  }
})();
