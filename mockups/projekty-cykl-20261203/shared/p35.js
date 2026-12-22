// ===== File: p35.js - P35 Nowy projekt: the project wizard over the whole work area (template, basics, people or sharing, modules and permissions, summary) =====
// Templates, org units, groups, roles and the access model come from PJ_DATA (D.templates, D.orgUnits, D.groups, D.roles,
// D.financeFunctions, D.unitMembers). The wizard keeps a draft in pj.ui.p35-nowy-projekt (draft); "who will see the project" is
// D.accessOf(draft), the rule of D.effectiveAccess and P04, so the created project (D.addProject) has exactly that access. A new
// company comes from D.registryLookup(nip) and joins Kontakty through D.addCompany.
// Functions of the current Projekty kept here (funkcje-obecnych-projektow.md, kreator): name, key prefix with a suggestion from the
// name, description, template, modules with dependencies, team with functions, project administrator and expiry; subproject with
// inherited modules, task types and the private switch; company of Kontakty with "Nowa firma" by NIP (from P02 "nowy").
// Scenes: dokumenty (default) | realizacja | rnd | brak-rol | podsumowanie. Parameters: ?szablon=, ?rodzic=, ?szansa=.
// A client has one "Projekt klienta" (template klient) that is never picked here: a realisation or maintenance of a client goes under it,
// and the first one of a client creates it with the project.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var params = new URLSearchParams(location.search);
  var explicit = params.has('scene') || params.has('szablon') || params.has('rodzic') || params.has('szansa');
  var root = doc.querySelector('[data-p35="root"]');
  function q(k) { return doc.querySelector('[data-p35="' + k + '"]'); }
  var host = q('step'), rail = q('steps'), preview = q('preview'), nextBtn = q('next'), backBtn = q('back');
  var NOW_HM = D.NOW.slice(11, 16), TODAY = D.NOW.slice(0, 10);

  // =============================================================================
  // Vocabulary of the access model (założenia 16)
  // =============================================================================
  var LEVELS = [['read', 'Odczyt', 'widzi projekt i czyta jego dane'], ['collab', 'Współpraca', 'dodaje i zmienia elementy, pisze w chacie'], ['manage', 'Zarządzanie', 'moduły, członkowie, ustawienia projektu']];
  var LEVEL_LABEL = { read: 'Odczyt', collab: 'Współpraca', manage: 'Zarządzanie' };
  var RANK = { read: 1, collab: 2, manage: 3 };
  var MATRIX_LV = [['A', 'Zarządza', 'pełne prawa w module'], ['W', 'Edytuje', 'tworzy i zmienia'], ['R', 'Czyta', 'tylko podgląd'], ['-', 'Brak', 'moduł niewidoczny dla funkcji']];
  // a function's level of access to the project itself (the same rule as D.effectiveAccess)
  function fnLevel(fn) { return fn === 'PM' ? 'manage' : fn === 'Obserwator' || fn === 'Audytor CRA' ? 'read' : 'collab'; }
  var MOD = {};
  D.modules.forEach(function (m) { MOD[m.id] = m; });
  var TPL = {};
  D.templates.forEach(function (t) { TPL[t.id] = t; });
  // the role catalogue area of each module, for a matrix cell the template does not set (a module switched on later)
  var AREA = { dane: 'dane', chat: 'chat', dokumentacja: 'dokumentacja', zadania: 'zadania', sprinty: 'tablica', rytm: 'zadania', wymagania: 'roadmapa', roadmapa: 'roadmapa', czas: 'zadania', repozytoria: 'repo', wydania: 'wydania',
    testy: 'testy', bezpieczenstwo: 'bezp', cra: 'bezp', sla: 'klient', szanse: 'sprzedaz', oferty: 'sprzedaz', aktywnosci: 'klient', finanse: 'finanse', ml: 'dane', agenci: 'ustawienia' };
  // how a slot of the template is named in this template (założenia 2.2: R&D and ML have a leader, a product has its owner)
  function slotLabel(fn, tid) {
    if (fn === 'PM') return tid === 'rnd' || tid === 'ml' ? 'Lider (PM)' : tid === 'produkt' ? 'PM (właściciel produktu)' : tid === 'pusty' ? 'Właściciel (PM)' : 'PM';
    if (fn === 'Developer') return tid === 'realizacja' || tid === 'utrzymanie' ? 'Osoby realizacji' : 'Developerzy';
    return { 'Handlowiec': 'Handlowcy', 'Tester': 'Testerzy', 'Designer': 'Projektanci', 'Security / PSO': 'Security', 'DevOps': 'DevOps' }[fn] || fn;
  }
  var SINGLE = { 'PM': 1, 'Koordynator zgłoszeń': 1, 'Release Manager': 1 };
  // the person's own function that best fits a slot (suggestions first)
  var FIT = { 'PM': ['PM', 'Dyrektor Działu Realizacji'] };
  function reqLabel(r, tid) { return r === 'dzial' ? 'dział' : TPL[tid].sharingOnly || tid === 'pusty' ? 'właściciel' : slotLabel(r, tid); }

  // =============================================================================
  // Data helpers (read from PJ_DATA, never copied)
  // =============================================================================
  function person(id) { return D.person(id); }
  function unit(id) { return D.orgUnits.filter(function (u) { return u.id === id; })[0] || null; }
  function group(id) { return D.groups.filter(function (g) { return g.id === id; })[0] || null; }
  function unitDepth(u) { var n = 0; while (u && u.parent) { u = unit(u.parent); n++; } return n; }
  function unitKids(id) { return D.orgUnits.filter(function (u) { return u.parent === id; }); }
  function unitOfPerson(pid) { return D.orgUnits.filter(function (u) { return u.parent && u.members.indexOf(pid) >= 0; })[0] || null; }
  function activeProjects() { return D.projects.filter(function (p) { return p.status === 'active' && p.lifecycle !== 'ended'; }); }
  function usedKeys() {
    var u = {};
    D.projects.concat(D.inactiveProjects).forEach(function (p) { if (p.key) u[p.key] = p.fullName || p.name; });
    return u;
  }
  function companies() { return D.companies; }
  function companyOf(id) { if (!id) return null; id = String(id).replace(/^company:/, ''); return companies().filter(function (c) { return c.id === id; })[0] || null; }
  function contractsOf(coId) { return D.contracts.filter(function (k) { return k.client === coId; }); }
  // initials of up to three words ("Energetyka - serwerownia C" -> ESC), one word gives its first three letters, and a number
  // keeps its last two digits ("Przetargi 2027" -> PRZ27)
  function keyFrom(name) {
    var words = PJ.fold(name).toUpperCase().split(/[^A-Z0-9]+/).filter(Boolean);
    var alpha = words.filter(function (w) { return /^[A-Z]/.test(w); }), num = words.filter(function (w) { return /^[0-9]+$/.test(w); })[0] || '';
    if (!alpha.length) return num ? ('P' + num.slice(-2)) : '';
    var k = alpha.length === 1 ? alpha[0].slice(0, 3) : alpha.slice(0, 3).map(function (w) { return w[0]; }).join('');
    return (k + num.slice(-2)).slice(0, 8);
  }
  function keyAlternatives(k) {
    var used = usedKeys(), out = [];
    for (var i = 2; i <= 9 && out.length < 3; i++) if (!used[k + i]) out.push(k + i);
    return out;
  }
  function plural(n, a, b, c) { return n + ' ' + PJ.plural(n, a, b, c); }
  function avHtml(id) { var p = person(id); return p && p.kind !== 'agent' ? '<span class="pj-av av-' + p.av + ' is-sm">' + esc(p.initials) + '</span>' : '<span class="pj-av is-agent is-sm">' + icon('bot') + '</span>'; }
  function loadText(p) { return p.load + '%' + (p.absence ? ' · ' + p.absence : ''); }

  // =============================================================================
  // State: one draft, stored as it changes
  // =============================================================================
  function fresh(tid) {
    return { v: 1, step: 1, seen: [1], template: tid || 'dokumenty', name: '', key: '', keyTouched: false, about: '', client: null, contract: null,
      coQuery: '', coNew: false, coNip: '', parent: '', inherit: { people: true, access: true, modules: false, client: true, types: true }, priv: false, inh: {},
      owner: D.me, roles: {}, units: [], shares: [], agents: [], modules: null, matrix: {}, deal: null, showAccess: false, done: null };
  }
  var st = fresh();
  function tpl() { return TPL[st.template]; }
  function sharing() { return !!tpl().sharingOnly; }
  function parentP() { return st.parent ? D.project(st.parent) : null; }
  function clientProject(coId) { return D.projects.filter(function (x) { return x.template === 'klient' && !x.parent && x.clientId === coId; })[0] || null; }
  function underClient() { return st.template === 'realizacja' || st.template === 'utrzymanie'; }
  // a realisation or maintenance of a client goes under the client's project when it exists (the user can still clear the parent)
  function syncClientParent() {
    var cp = underClient() && !st.parent && st.client ? clientProject(st.client) : null;
    if (!cp) return;
    st.parent = cp.id; st.inh = {}; st.inherit = { people: true, access: true, modules: false, client: true, types: true };
  }
  // the first realisation or maintenance of a client brings its Projekt klienta as the parent
  function needsClientProject() { var c = clientId(); return underClient() && !parentP() && !!c && !clientProject(c); }
  // slots of the template: required functions first, then the other functions of its matrix (observers are shared, not slotted)
  function slotsOf(tid) {
    var t = TPL[tid], req = t.requiredRoles.filter(function (r) { return r !== 'dzial'; });
    if (t.sharingOnly) return [];
    var extra = Object.keys(t.matrix).filter(function (fn) { return req.indexOf(fn) < 0 && fn !== 'Obserwator' && fn !== 'Audytor CRA'; });
    return req.map(function (fn) { return { fn: fn, req: true }; }).concat(extra.map(function (fn) { return { fn: fn, req: false }; }));
  }
  function roleList(fn) { return st.roles[fn] || (st.roles[fn] = []); }
  // ---- inheritance from the parent: rows of its sharing and its people with functions ----
  function inhRows() {
    var p = parentP();
    if (!p) return [];
    var rows = [];
    if (st.inherit.access && !st.priv) (p.access || []).forEach(function (a) { rows.push({ key: a.kind + ':' + a.ref, kind: a.kind, ref: a.ref, level: a.level, withChildren: a.withChildren, part: 'access' }); });
    if (st.inherit.people && !st.priv) {
      var byPerson = {};
      (p.functions || []).forEach(function (f) { (byPerson[f.person] = byPerson[f.person] || []).push(f.fn); });
      Object.keys(byPerson).forEach(function (pid) {
        var fns = byPerson[pid], lv = fns.reduce(function (a, fn) { return RANK[fnLevel(fn)] > RANK[a] ? fnLevel(fn) : a; }, 'read');
        rows.push({ key: 'person:' + pid, kind: 'fnperson', ref: pid, fns: fns, level: lv, part: 'people' });
      });
    }
    return rows;
  }
  function modeOf(key) { return st.inh[key] || 'keep'; }
  function capped(level, mode) { return mode === 'read' ? 'read' : level; }
  // ---- required roles and departments ----
  function holders(fn) {
    var own = roleList(fn).map(function (a) { return a.id; });
    // a person narrowed to read in the subproject keeps no function of the parent here
    var inh = inhRows().filter(function (r) { return r.kind === 'fnperson' && r.fns.indexOf(fn) >= 0 && modeOf(r.key) === 'keep'; }).map(function (r) { return r.ref; });
    return own.concat(inh.filter(function (x) { return own.indexOf(x) < 0; }));
  }
  function hasUnit() { return st.units.length > 0 || inhRows().some(function (r) { return r.kind === 'unit' && modeOf(r.key) !== 'none'; }); }
  function modules() {
    var p = parentP(), list = st.inherit.modules && p ? p.modules.slice() : (st.modules || tpl().modules.slice());
    if (st.agents.length && list.indexOf('agenci') < 0) list.push('agenci');
    return D.modules.map(function (m) { return m.id; }).filter(function (id) { return list.indexOf(id) >= 0; });
  }
  function clientId() { var p = parentP(); return st.inherit.client && p && p.clientId ? p.clientId : st.client; }
  function contractId() { var p = parentP(); return st.inherit.client && p && p.clientId ? p.contract || null : st.contract; }
  function needsKey() { return modules().indexOf('zadania') >= 0; }
  // ---- who will see the project: the draft through the rules of D.effectiveAccess ----
  // the draft in the shape of a project (owner, access, functions, parent, narrow): the same object goes to D.addProject
  function draftProject() {
    var p = parentP(), access = [], narrow = [], fns = [];
    st.units.forEach(function (u) { access.push({ kind: 'unit', ref: u.ref, level: u.level, withChildren: !!u.withChildren, expires: null }); });
    st.shares.forEach(function (s) { access.push({ kind: s.kind, ref: s.ref, level: s.level, withChildren: false, expires: s.expires || null }); });
    if (!sharing()) slotsOf(st.template).forEach(function (s) { roleList(s.fn).forEach(function (a) { fns.push({ person: a.id, fn: s.fn, expires: a.until || null, admin: !!a.admin }); }); });
    if (p) {
      // every inherited row has a mode: keep, read (narrowed to read) or none; switched-off inheritance is none for its part
      (p.access || []).forEach(function (a) {
        var mode = st.priv || !st.inherit.access ? 'none' : modeOf(a.kind + ':' + a.ref);
        if (mode !== 'keep') narrow.push(a.kind === 'person' ? { kind: 'person', ref: a.ref, only: 'person', level: mode === 'read' ? 'read' : undefined } : { kind: a.kind, ref: a.ref, level: mode === 'read' ? 'read' : undefined });
      });
      var seen = {};
      (p.functions || []).forEach(function (f) {
        if (seen[f.person]) return;
        seen[f.person] = 1;
        var mode = st.priv || !st.inherit.people ? 'none' : modeOf('person:' + f.person);
        if (mode !== 'keep') narrow.push({ kind: 'person', ref: f.person, only: 'function', level: mode === 'read' ? 'read' : undefined });
      });
      narrow.forEach(function (n) { if (!n.level) delete n.level; });
    }
    return { owner: st.owner, access: access, functions: fns, parent: p ? p.id : null, narrow: narrow };
  }
  // who will see the project: D.accessOf on the draft (agents work through their functions, they are not listed)
  function draftAccess() {
    return D.accessOf(draftProject()).filter(function (e) { var x = person(e.person); return x && x.kind !== 'agent'; })
      .sort(function (a, b) { return RANK[b.level] - RANK[a.level] || person(a.person).name.localeCompare(person(b.person).name, 'pl'); });
  }
  // ---- what blocks creation, per step ----
  function problems(step) {
    var out = [];
    if (!step || step === 2) {
      if (st.name.trim().length < 3) out.push({ step: 2, text: 'Nazwa projektu (co najmniej 3 znaki)', field: 'name' });
      var used = usedKeys();
      if (st.key && !/^[A-Z][A-Z0-9]{1,7}$/.test(st.key)) out.push({ step: 2, text: 'Klucz: litera i 1-7 liter lub cyfr', field: 'key' });
      else if (st.key && used[st.key]) out.push({ step: 2, text: 'Klucz ' + st.key + ' jest zajęty (' + used[st.key] + ')', field: 'key' });
      else if (!st.key && needsKey()) out.push({ step: 2, text: 'Klucz: projekt z Zadaniami numeruje nim zadania', field: 'key' });
    }
    if (!step || step === 3) {
      if (!sharing()) {
        tpl().requiredRoles.forEach(function (r) {
          if (r === 'dzial') { if (!hasUnit()) out.push({ step: 3, text: 'Dział: co najmniej jeden dział ze struktury', role: 'dzial' }); }
          else if (!holders(r).length) out.push({ step: 3, text: reqLabel(r, st.template) + ': wymagana rola szablonu', role: r });
        });
      }
    }
    return out;
  }
  function stepOk(n) { return !problems(n).length; }

  // =============================================================================
  // Draft storage
  // =============================================================================
  var saveTimer = 0;
  function save() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(function () { if (!st.done) PJ.ui.set('draft', st); q('saved').innerHTML = icon('check-circle') + 'Szkic zapisany · ' + NOW_HM; }, 250);
  }
  function restore(o) {
    var base = fresh(o.template);
    Object.keys(base).forEach(function (k) { if (o[k] !== undefined) base[k] = o[k]; });
    if (!TPL[base.template]) base.template = 'dokumenty';
    if (base.parent && !D.project(base.parent)) base.parent = '';
    base.done = null;
    return base;
  }

  // =============================================================================
  // Steps rail, head, toolbar
  // =============================================================================
  function stepsDef() {
    return [
      { n: 1, label: 'Szablon', sub: tpl().label },
      { n: 2, label: 'Podstawowe', sub: st.name.trim() ? st.name.trim() + (st.key ? ' · ' + st.key : '') : 'nazwa, klucz, klient' },
      { n: 3, label: sharing() ? 'Udostępnienie' : 'Ludzie', sub: (function () { var a = draftAccess().length; return plural(a, 'osoba', 'osoby', 'osób') + ' z dostępem'; })() },
      { n: 4, label: 'Moduły i uprawnienia', sub: plural(modules().length, 'moduł', 'moduły', 'modułów') + (matrixChanges() ? ' · ' + plural(matrixChanges(), 'zmiana', 'zmiany', 'zmian') : '') },
      { n: 5, label: 'Podsumowanie', sub: st.done ? 'utworzono' : problems().length ? plural(problems().length, 'brak', 'braki', 'braków') : 'gotowe do utworzenia' }
    ];
  }
  function renderRail() {
    rail.innerHTML = stepsDef().map(function (s) {
      var bad = s.n < 5 ? !stepOk(s.n) : problems().length > 0, seen = st.seen.indexOf(s.n) >= 0 || st.done;
      var state = st.done ? 'done' : s.n === st.step ? 'current' : seen && bad && s.n !== 5 ? 'missing' : seen && s.n < st.step ? 'done' : 'todo';
      var sub = state === 'missing' ? 'brakuje: ' + problems(s.n).map(function (p) { return p.role ? reqLabel(p.role, st.template) : p.field === 'name' ? 'nazwa' : 'klucz'; }).join(', ') : s.sub;
      return '<li><button class="p35-stp" type="button" data-state="' + state + '" data-p35-go="' + s.n + '"' + (state === 'current' ? ' aria-current="step"' : '') + '>' +
        '<span class="p35-stp-n">' + (state === 'done' ? icon('check') : state === 'missing' ? icon('alert') : s.n) + '</span>' +
        '<span class="cell-2"><span class="p35-stp-l">' + esc(s.label) + '</span><span class="p35-stp-s">' + esc(sub) + '</span></span></button></li>';
    }).join('');
  }
  var HEAD = {
    1: ['Od czego zacząć?', 'Szablon ustawia tylko start; moduły zmienisz w każdej chwili. Nazwa szablonu zostaje jako etykieta projektu.'],
    2: ['Podstawowe', 'Klient i rodzic są opcjonalne. Szablon od nich nie zależy.'],
    3: ['Ludzie', 'Wymagane role szablonu, działy ze struktury i osoby z poziomem dostępu. Kto co robi, decyduje funkcja.'],
    4: ['Moduły i uprawnienia', 'Moduły z szablonu do zmiany. Macierz funkcja × moduł pochodzi z szablonu; zmień pojedynczą komórkę, jeśli projekt tego wymaga.'],
    5: ['Podsumowanie', 'Sprawdź, co powstanie i kto zobaczy projekt. Utworzenie da się cofnąć.']
  };
  function renderHead() {
    var h = HEAD[st.step];
    if (st.step === 3 && sharing()) h = ['Udostępnienie', 'W szablonie Dokumenty i chat nie ma ról: wystarczy właściciel i lista udostępnienia z poziomem dostępu.'];
    if (st.done) h = ['Projekt utworzony', 'Projekt jest w przełączniku projektu tej sesji. Utworzenie możesz cofnąć z komunikatu.'];
    q('h').textContent = h[0];
    q('lead').innerHTML = (st.step === 1 && !st.done ? icon('info') : '') + esc(h[1]);
    q('lead').classList.toggle('is-info', st.step === 1 && !st.done);
  }
  function renderToolbar() {
    root.setAttribute('data-step', st.done ? 'done' : String(st.step));
    var p = parentP(), deal = st.deal ? D.deal(st.deal) : null;
    q('title').textContent = st.done ? 'Projekt utworzony' : p ? 'Nowy podprojekt' : 'Nowy projekt';
    q('src').innerHTML = deal ? '<span class="pj-label">' + icon('trending-up') + 'Z szansy: ' + esc(deal.title) + '</span>' : p ? '<span class="pj-label">' + icon('merge') + 'Podprojekt: ' + esc(p.fullName) + '</span>' : '';
    backBtn.hidden = st.step === 1 || !!st.done;
    if (st.done) q('saved').innerHTML = '';
    if (st.done) {
      nextBtn.innerHTML = icon('folder-open') + 'Otwórz projekt';
      nextBtn.setAttribute('aria-disabled', 'false'); nextBtn.removeAttribute('data-tip');
      return;
    }
    var last = st.step === 5, why = last ? problems() : problems(st.step);
    nextBtn.innerHTML = last ? icon('plus') + 'Utwórz projekt' : 'Dalej' + icon('chevron-r');
    nextBtn.setAttribute('aria-disabled', why.length ? 'true' : 'false');
    nextBtn.setAttribute('data-tip', why.length ? 'Brakuje: ' + why.map(function (x) { return x.text; }).join('; ') : last ? 'Utwórz projekt' : 'Dalej');
  }

  // =============================================================================
  // Live preview "Co powstanie"
  // =============================================================================
  var hoverTpl = null;
  function modIcons(list, max) {
    var shown = list.slice(0, max || list.length);
    return shown.map(function (id) { return '<span class="p35-mi" data-tip="' + esc(MOD[id].label) + '">' + icon(MOD[id].icon) + '</span>'; }).join('') + (list.length > shown.length ? '<span class="p35-mi is-more">+' + (list.length - shown.length) + '</span>' : '');
  }
  function levelCounts(acc) {
    var c = { manage: 0, collab: 0, read: 0 };
    acc.forEach(function (e) { c[e.level]++; });
    return ['manage', 'collab', 'read'].filter(function (k) { return c[k]; }).map(function (k) { return LEVEL_LABEL[k] + ' ' + c[k]; }).join(' · ');
  }
  function renderPreview() {
    if (st.done || st.step === 5) { preview.innerHTML = ''; return; }
    var saved = st.template, savedMods = st.modules;
    if (hoverTpl && hoverTpl !== saved) { st.template = hoverTpl; st.modules = null; }
    var t = tpl(), p = parentP(), co = companyOf(clientId()), k = contractId(), mods = modules(), acc = draftAccess(), miss = problems();
    var slots = slotsOf(st.template).filter(function (s) { return s.req; });
    var html = '<div class="p35-pv-kicker">' + (hoverTpl && hoverTpl !== saved ? 'Podgląd szablonu' : 'Co powstanie') + '</div>' +
      '<div class="p35-pv-id"><span class="cell-ico" data-tpl="' + t.id + '">' + icon(t.icon) + '</span><span class="cell-2"><span class="p35-pv-name' + (st.name.trim() ? '' : ' is-empty') + '">' + esc(st.name.trim() || 'Bez nazwy') + '</span>' +
      '<span class="cell-sub">' + (p ? esc(p.name) + ' › ' : '') + esc(t.label) + (st.key ? ' · <span class="pj-key">' + esc(st.key) + '</span>' : '') + '</span></span></div>' +
      '<dl class="p35-pv-props">' +
      '<dt>Klient</dt><dd>' + (co ? (co.isNew ? esc(co.short) : '<button class="pj-link" type="button" data-peek="company:' + co.id + '" data-entity="company:' + co.id + '">' + esc(co.short) + '</button>') + (k ? ' · <span class="pj-key">' + esc(k) + '</span>' : '') : '<span class="pj-muted">bez klienta</span>') + '</dd>' +
      '<dt>Moduły</dt><dd><span class="p35-pv-n">' + mods.length + '</span><span class="p35-mis">' + modIcons(mods, 9) + '</span></dd>' +
      '<dt>Dostęp</dt><dd><span class="p35-pv-n is-big">' + acc.length + '</span> ' + PJ.plural(acc.length, 'osoba', 'osoby', 'osób') + '<span class="p35-pv-sub">' + esc(levelCounts(acc)) + '</span></dd>' +
      (sharing() ? '<dt>Właściciel</dt><dd>' + PJ.who(st.owner, { short: true }) + '</dd>' : slots.length ? '<dt>Role</dt><dd class="p35-pv-roles">' + slots.map(function (s) {
        var h = holders(s.fn);
        return '<span class="p35-pv-role' + (h.length ? '' : ' is-miss') + '">' + (h.length ? icon('check') : icon('alert')) + esc(slotLabel(s.fn, st.template)) + (h.length ? ': ' + esc(h.map(function (x) { return person(x).initials; }).join(', ')) : '') + '</span>';
      }).join('') + (t.requiredRoles.indexOf('dzial') >= 0 ? '<span class="p35-pv-role' + (hasUnit() ? '' : ' is-miss') + '">' + (hasUnit() ? icon('check') : icon('alert')) + 'Dział' + (hasUnit() ? ': ' + esc(unitNames()) : '') + '</span>' : '') + '</dd>' : '') +
      (st.agents.length ? '<dt>Agenci</dt><dd>' + st.agents.map(function (a) { return esc(person(a.ref).name); }).join(', ') + '</dd>' : '') +
      '</dl>' +
      (miss.length ? '<div class="p35-pv-miss"><div class="p35-pv-kicker">' + icon('alert') + 'Brakuje do utworzenia</div>' + miss.map(function (m) { return '<button class="p35-pv-mi" type="button" data-p35-go="' + m.step + '" data-field="' + (m.field || '') + '">' + esc(m.text) + icon('chevron-r') + '</button>'; }).join('') + '</div>'
        : '<div class="p35-pv-ok">' + icon('check-circle') + 'Gotowe do utworzenia</div>');
    st.template = saved; st.modules = savedMods;
    preview.innerHTML = html;
  }
  function unitNames() {
    var own = st.units.map(function (u) { return unit(u.ref).name; });
    var inh = inhRows().filter(function (r) { return r.kind === 'unit' && modeOf(r.key) !== 'none'; }).map(function (r) { return unit(r.ref).name; });
    return own.concat(inh.filter(function (x) { return own.indexOf(x) < 0; })).join(', ');
  }

  // =============================================================================
  // Step 1: template
  // =============================================================================
  function tplTip(t) {
    var ex = D.projects.filter(function (p) { return p.template === t.id; }).map(function (p) { return p.name; });
    return t.desc + ' Moduły: ' + t.modules.map(function (m) { return MOD[m].label; }).join(', ') + '. Wymagane: ' + t.requiredRoles.map(function (r) { return reqLabel(r, t.id); }).join(', ') + '.' + (ex.length ? ' W organizacji: ' + ex.slice(0, 3).join(', ') + '.' : '');
  }
  function step1() {
    var p = parentP();
    var deal = st.deal ? D.deal(st.deal) : null;
    host.innerHTML = (deal ? dealBox(deal) : p ? '<div class="p35-note">' + icon('merge') + '<span>Podprojekt w <b>' + esc(p.fullName) + '</b>. Szablon podprojektu wynika z procedur organizacji, np. Realizacja i Utrzymanie po wygranej.</span></div>' : '') +
      '<div class="p35-tpls" role="radiogroup" aria-label="Szablon projektu">' + D.templates.filter(function (t) { return t.id !== 'klient'; }).map(function (t) {
        var on = t.id === st.template;
        return '<button class="p35-tpl' + (on ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + on + '" data-tpl-pick="' + t.id + '" data-tip="' + esc(tplTip(t)) + '" data-tip-wide>' +
          '<span class="p35-tpl-top"><span class="cell-ico" data-tpl="' + t.id + '">' + icon(t.icon) + '</span><span class="p35-tpl-name">' + esc(t.label) + '</span><span class="p35-tpl-check">' + icon('check') + '</span></span>' +
          '<span class="p35-tpl-desc">' + esc(t.desc) + '</span>' +
          '<span class="p35-tpl-mods" aria-label="' + plural(t.modules.length, 'moduł', 'moduły', 'modułów') + '">' + t.modules.map(function (m) { return icon(MOD[m].icon); }).join('') + '</span>' +
          '<span class="p35-tpl-roles">' + t.requiredRoles.map(function (r) { return '<span class="p35-chip">' + esc(reqLabel(r, t.id)) + '</span>'; }).join('') + '</span></button>';
      }).join('') + '</div>';
  }
  function dealBox(deal) {
    var co = companyOf(deal.company);
    return '<div class="p35-note is-deal">' + icon('trending-up') + '<span>Wypełnione z szansy <b>' + esc(deal.title) + '</b>: klient ' + esc(co.short) + ', zespół szansy (' + deal.team.length + ') i nazwa. ' + F.int(deal.value) + ' zł · etap: ' + esc(deal.stage) + '.</span>' +
      '<a data-same-tab class="pj-link" href="p37-szansa.html?szansa=' + deal.id + '">Otwórz w Sprzedaży</a><button class="pj-link" type="button" data-p35-act="deal-off">Odłącz</button></div>';
  }

  // =============================================================================
  // Step 2: basics, client, parent
  // =============================================================================
  function keyStatus() {
    var used = usedKeys(), k = st.key;
    if (!k) return needsKey() ? ['bad', 'Wpisz klucz: numeruje zadania (np. ' + (keyFrom(st.name) || 'ABC') + '-1).'] : ['muted', 'Klucz potrzebny dopiero z modułem Zadania; możesz zostawić puste.'];
    if (!/^[A-Z][A-Z0-9]{1,7}$/.test(k)) return ['bad', 'Litera i 1-7 liter lub cyfr.'];
    if (used[k]) return ['bad', 'Zajęty: ' + used[k] + '.', keyAlternatives(k)];
    return ['ok', 'Wolny. Zadania: ' + k + '-1, ' + k + '-2… Zablokowany po pierwszym zadaniu.'];
  }
  function keyStatusHtml() {
    var s = keyStatus();
    return '<span class="p35-keyst is-' + s[0] + '">' + icon(s[0] === 'ok' ? 'check-circle' : s[0] === 'bad' ? 'alert' : 'info') + '<span>' + esc(s[1]) + '</span>' +
      (s[2] && s[2].length ? s[2].map(function (a) { return '<button class="p35-chip is-btn" type="button" data-p35-key="' + a + '">' + a + '</button>'; }).join('') : '') + '</span>';
  }
  function companyHtml() {
    var p = parentP(), locked = st.inherit.client && p && p.clientId, co = companyOf(clientId());
    if (co) {
      var ks = contractsOf(co.id), k = contractId();
      return '<div class="p35-co-sel"><span class="cell-ico">' + icon('building') + '</span><span class="cell-2">' + (co.isNew ? '<span class="cell-title">' + esc(co.name) + '</span>' : '<button class="cell-title pj-link" type="button" data-peek="company:' + co.id + '" data-entity="company:' + co.id + '">' + esc(co.name) + '</button>') +
        '<span class="cell-sub">NIP ' + esc(co.nip) + (co.isNew ? ' · dodana do Kontaktów' : '') + '</span></span>' +
        (locked ? '<span class="pj-label">' + icon('merge') + 'z rodzica</span>' : '<button class="pj-link" type="button" data-p35-act="co-change">Zmień</button>') + '</div>' +
        '<div class="p35-sub-t">Umowa (opcjonalnie)</div><div class="p35-ks" role="radiogroup" aria-label="Umowa">' + ks.map(function (x) {
          var on = k === x.id;
          return '<button class="p35-k' + (on ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + on + '" data-p35-contract="' + x.id + '"' + (locked ? ' aria-disabled="true" data-tip="Umowa dziedziczona z rodzica; wyłącz przełącznik Klient, żeby wybrać inną"' : '') + '><span class="p35-radio"></span><span class="cell-2"><span class="cell-title"><span class="pj-key">' + esc(x.id) + '</span> · ' + esc(x.typeLabel) + '</span><span class="cell-sub">' + esc(x.plan ? D.plans[x.plan].name : 'bez części serwisowej') + ' · ' + esc(x.commercial.period) + '</span></span></button>';
        }).join('') + '<button class="p35-k' + (!k ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + !k + '" data-p35-contract=""' + (locked ? ' aria-disabled="true" data-tip="Umowa dziedziczona z rodzica"' : '') + '><span class="p35-radio"></span><span class="cell-2"><span class="cell-title">Bez umowy</span><span class="cell-sub">umowę możesz dodać później w Umowach i SLA</span></span></button></div>' +
        '<a class="pj-link p35-ks-add" href="p14-umowy.html?scene=nowa&firma=' + co.id + (st.deal ? '&szansa=' + st.deal : '') + '">Dodaj umowę dla ' + esc(co.short) + ' w Umowach i SLA</a>';
    }
    if (st.coNew) {
      var reg = D.registryLookup(st.coNip), inK = reg && reg.inKontakty ? companyOf(reg.inKontakty) : null;
      return '<div class="p35-co-new"><div class="p35-row"><input class="input mono" data-p35-in="nip" value="' + esc(st.coNip) + '" placeholder="NIP, np. 583-000-12-34" aria-label="NIP" autocomplete="off"><button class="btn btn-sm btn-ghost" type="button" data-p35-act="co-cancel">Anuluj</button></div>' +
        (reg ? '<div class="p35-co-reg">' + icon('check-circle') + '<span class="cell-2"><b>' + esc(reg.name) + '</b><span class="cell-sub">' + (inK ? 'już w Kontaktach' : 'z rejestru firm') + ' · NIP ' + esc(reg.nip) + (reg.city ? ' · ' + esc(reg.city) : '') + ' · ' + esc(reg.country) + '</span></span><button class="btn btn-sm" type="button" data-p35-act="co-add">' + icon(inK ? 'check' : 'plus') + (inK ? 'Wybierz' : 'Dodaj do Kontaktów') + '</button></div>'
          : '<span class="p35-hint">Wpisz 10 cyfr NIP: nazwę, adres i kraj pobierzemy z rejestru firm.</span>') + '</div>';
    }
    var qy = PJ.fold(st.coQuery.trim()), digits = st.coQuery.replace(/\D/g, '');
    var recent = [];
    D.recentProjects.concat(D.projects.map(function (x) { return x.id; })).forEach(function (id) { var x = D.project(id); if (x && x.clientId && recent.indexOf(x.clientId) < 0) recent.push(x.clientId); });
    var list = qy ? companies().filter(function (c) { return PJ.fold(c.name + ' ' + c.short).indexOf(qy) >= 0 || (digits.length >= 3 && c.nip.replace(/\D/g, '').indexOf(digits) >= 0); }) : recent.map(companyOf).filter(Boolean).concat(D.companies.filter(function (c) { return c.isNew && recent.indexOf(c.id) < 0; })).slice(0, 4);
    return '<label class="search-box p35-co-q">' + icon('search') + '<input type="text" data-p35-in="coq" value="' + esc(st.coQuery) + '" placeholder="Szukaj firmy w Kontaktach (nazwa, NIP)" aria-label="Szukaj firmy w Kontaktach" autocomplete="off"></label>' +
      '<div class="p35-sub-t">' + (qy ? 'Wyniki w Kontaktach' : 'Ostatnie firmy') + '</div><div class="p35-co-list">' + (list.length ? list.map(function (c) {
        var ks = contractsOf(c.id);
        return '<button class="p35-co-opt" type="button" data-p35-co="' + c.id + '"><span class="cell-ico">' + icon('building') + '</span><span class="cell-2"><span class="cell-title">' + esc(c.name) + '</span><span class="cell-sub">NIP ' + esc(c.nip) + ' · ' + (ks.length ? plural(ks.length, 'umowa', 'umowy', 'umów') : 'bez umowy') + '</span></span></button>';
      }).join('') : '<div class="p35-hint">Brak firmy o tej nazwie lub NIP w Kontaktach.</div>') + '</div>' +
      '<button class="pj-link p35-co-newbtn" type="button" data-p35-act="co-new">' + icon('plus') + 'Nowa firma po NIP</button>';
  }
  function inheritHtml() {
    var p = parentP();
    if (!p) return '';
    var acc = (p.access || []).map(function (a) { return accName(a.kind, a.ref) + ' (' + LEVEL_LABEL[a.level] + ')'; });
    var ppl = {};
    (p.functions || []).forEach(function (f) { ppl[f.person] = 1; });
    var co = p.clientId ? companyOf(p.clientId) : null;
    var rows = [
      ['people', 'Ludzie', Object.keys(ppl).length ? Object.keys(ppl).map(function (x) { return person(x).initials; }).join(', ') + ' z funkcjami rodzica' : 'rodzic nie ma osób z funkcjami'],
      ['access', 'Dostęp', acc.length ? acc.join(', ') : 'rodzic nie ma udostępnień'],
      ['modules', 'Moduły', plural(p.modules.length, 'moduł', 'moduły', 'modułów') + ' rodzica zamiast szablonu'],
      ['client', 'Klient', co ? co.short + (p.contract ? ' · ' + p.contract : '') : 'rodzic bez klienta']
    ];
    return '<div class="p35-inh">' + rows.map(function (r) {
      var on = !!st.inherit[r[0]], lock = st.priv && (r[0] === 'people' || r[0] === 'access');
      return '<div class="p35-inh-row"><button class="toggle' + (on && !lock ? ' on' : '') + '" type="button" role="switch" aria-checked="' + (on && !lock) + '" data-p35-inh="' + r[0] + '" aria-label="Dziedzicz: ' + r[1] + '"' + (lock ? ' aria-disabled="true" data-tip="Prywatny podprojekt: tylko jawni członkowie, bez dziedziczenia"' : '') + '></button>' +
        '<span class="cell-2"><span class="cell-title">' + r[1] + '</span><span class="cell-sub">' + esc(r[2]) + '</span></span></div>';
    }).join('') +
      '<div class="p35-inh-more"><label class="p35-check"><button class="pj-check" type="button" role="checkbox" aria-checked="' + !!st.inherit.types + '" data-p35-inh="types" aria-label="Dziedzicz typy zadań">' + icon('check') + '</button>Typy zadań i procedury</label>' +
      '<label class="p35-check" data-tip="Tylko jawni członkowie podprojektu; dostęp rodzica nie przechodzi"><button class="pj-check" type="button" role="checkbox" aria-checked="' + !!st.priv + '" data-p35-act="priv" aria-label="Prywatny podprojekt">' + icon('check') + '</button>Prywatny</label></div></div>';
  }
  function step2() {
    var p = parentP(), parents = activeProjects();
    var deal = st.deal ? D.deal(st.deal) : null;
    host.innerHTML = (deal ? dealBox(deal) : '') + '<div class="p35-cols">' +
      '<div class="p35-col">' +
        '<div class="p35-f"><label for="p35-name">Nazwa</label><input class="input" id="p35-name" data-p35-in="name" value="' + esc(st.name) + '" placeholder="' + esc(namePlaceholder()) + '" autocomplete="off"></div>' +
        '<div class="p35-f"><label for="p35-key">Klucz</label><div class="p35-keyrow"><input class="input mono p35-key" id="p35-key" data-p35-in="key" maxlength="8" value="' + esc(st.key) + '" placeholder="' + esc(keyFrom(st.name) || 'np. ABC') + '" autocomplete="off" spellcheck="false"><span data-p35="keyst">' + keyStatusHtml() + '</span></div></div>' +
        '<div class="p35-f"><label for="p35-about">Opis</label><textarea class="textarea" id="p35-about" data-p35-in="about" rows="2" placeholder="Jedno zdanie: po co jest projekt">' + esc(st.about) + '</textarea></div>' +
        '<div class="p35-f"><label for="p35-parent">Rodzic <span class="pj-muted">(opcjonalnie)</span></label><select class="select" id="p35-parent" data-p35-in="parent"><option value="">Brak: projekt główny</option>' +
          parents.map(function (x) { return '<option value="' + x.id + '"' + (x.id === st.parent ? ' selected' : '') + '>' + esc(x.fullName) + '</option>'; }).join('') + '</select></div>' +
        (needsClientProject() ? '<p class="p35-hint">' + icon('info') + 'Klient nie ma jeszcze projektu klienta: powstanie razem z tym projektem i zostanie jego rodzicem.</p>' : '') +
        (p ? '<div class="p35-sub-t">Co podprojekt dziedziczy z ' + esc(p.name) + '</div>' + inheritHtml() : '<p class="p35-hint">Podprojekt dziedziczy z rodzica ludzi, dostęp, moduły i klienta; każdą część wyłączysz osobno.</p>') +
      '</div>' +
      '<div class="p35-col"><div class="p35-f-l">Klient <span class="pj-muted">(opcjonalnie)</span></div><div class="p35-co" data-p35="co">' + companyHtml() + '</div></div>' +
    '</div>';
  }
  function namePlaceholder() { return { dokumenty: 'np. Przetargi 2027', realizacja: 'np. Realizacja - etap 2', utrzymanie: 'np. Utrzymanie NextApp', produkt: 'np. NextApp Mobile', rnd: 'np. Asystent konfiguracji BMS', ml: 'np. Detekcja wycieków', pusty: 'np. Notatki zespołu' }[st.template]; }

  // =============================================================================
  // Step 3: people (roles, departments, people and groups, agents) or sharing
  // =============================================================================
  function accName(kind, ref) { return kind === 'unit' ? (unit(ref) || { name: ref }).name : kind === 'group' ? (group(ref) || { name: ref }).name : (person(ref) || { name: ref }).name; }
  function levelChip(lv, attr, lock) {
    return '<button class="p35-lv" type="button" data-lv="' + lv + '" ' + attr + ' aria-haspopup="menu"' + (lock ? ' aria-disabled="true" data-tip="' + esc(lock) + '"' : '') + '>' + esc(LEVEL_LABEL[lv]) + icon('chevron-d') + '</button>';
  }
  function slotHtml(s) {
    var own = roleList(s.fn), inh = holders(s.fn).filter(function (x) { return !own.some(function (a) { return a.id === x; }); });
    var miss = s.req && !own.length && !inh.length, full = SINGLE[s.fn] && own.length + inh.length >= 1;
    return '<div class="p35-slot' + (miss ? ' is-miss' : '') + '" data-p35-slot="' + esc(s.fn) + '"><span class="p35-slot-l"><span class="p35-slot-n">' + esc(slotLabel(s.fn, st.template)) + '</span><span class="p35-slot-s">' + (s.req ? 'wymagana' : 'opcjonalnie') + ' · ' + LEVEL_LABEL[fnLevel(s.fn)] + '</span></span>' +
      '<span class="p35-slot-v">' + own.map(function (a, i) {
        var p = person(a.id);
        return '<button class="p35-pchip" type="button" data-p35-pchip="' + esc(s.fn) + '|' + i + '" aria-haspopup="menu" data-tip="' + esc(p.name + ' · obciążenie ' + loadText(p) + (a.until ? ' · wygasa ' + F.date(a.until) : '') + (a.admin ? ' · administrator projektu' : '')) + '">' + avHtml(a.id) + '<span>' + esc(p.first + ' ' + p.name.split(' ')[1][0] + '.') + '</span>' + (a.until ? icon('clock') : '') + (a.admin ? icon('key') : '') + '</button>';
      }).join('') + inh.map(function (x) { var p = person(x); return '<span class="p35-pchip is-inh" data-tip="Z rodzica: ' + esc(p.name) + '">' + avHtml(x) + '<span>' + esc(p.initials) + '</span>' + icon('merge') + '</span>'; }).join('') +
      (full ? '' : '<button class="pj-fchip is-add p35-add" type="button" data-p35-pick="' + esc(s.fn) + '" aria-haspopup="menu">' + icon('plus') + (own.length || inh.length ? 'Dodaj' : 'Wybierz') + '</button>') + '</span></div>';
  }
  function accRow(a, i) {
    var name = accName(a.kind, a.ref), sub, ic;
    if (a.kind === 'unit') { var n = D.unitMembers(a.ref, a.withChildren).length, kids = unitKids(a.ref).length; ic = '<span class="cell-ico is-unit">' + icon('sitemap') + '</span>'; sub = plural(n, 'osoba', 'osoby', 'osób') + (kids ? ' · ' + plural(kids, 'jednostka', 'jednostki', 'jednostek') + ' podrz.' : ''); }
    else if (a.kind === 'group') { ic = '<span class="cell-ico is-group">' + icon('users') + '</span>'; sub = 'grupa · ' + plural(group(a.ref).members.length, 'osoba', 'osoby', 'osób'); }
    else { var p = person(a.ref); ic = avHtml(a.ref); sub = p.fn + ' · ' + loadText(p); }
    return '<div class="p35-acc" data-kind="' + a.kind + '">' + ic + '<span class="cell-2"><span class="cell-title">' + esc(name) + '</span><span class="cell-sub">' + esc(sub) + '</span></span>' +
      (a.kind === 'unit' ? '<label class="p35-check" data-tip="' + (unitKids(a.ref).length ? 'Także osoby jednostek podrzędnych, również nowe' : 'Ten dział nie ma jednostek podrzędnych') + '"><button class="pj-check" type="button" role="checkbox" aria-checked="' + !!a.withChildren + '" data-p35-wc="' + i + '" aria-label="Z jednostkami podrzędnymi: ' + esc(name) + '"' + (unitKids(a.ref).length ? '' : ' aria-disabled="true" data-tip="Ten dział nie ma jednostek podrzędnych"') + '>' + icon('check') + '</button>z podrzędnymi</label>'
        : '<button class="p35-exp' + (a.expires ? ' is-set' : '') + '" type="button" data-p35-exp="' + i + '" aria-label="Wygasa: ' + esc(name) + '" data-tip="' + (a.expires ? 'Dostęp wygasa ' + F.date(a.expires) : 'Data wygaśnięcia dostępu; teraz bezterminowo') + '">' + icon('clock') + (a.expires ? '<span>do ' + esc(F.date(a.expires)) + '</span>' : '') + '</button>') +
      levelChip(a.level, 'data-p35-lvl="' + (a.kind === 'unit' ? 'u' : 's') + i + '"') +
      '<button class="pj-icon-btn is-sm" type="button" data-p35-rm="' + (a.kind === 'unit' ? 'u' : 's') + i + '" aria-label="Usuń dostęp: ' + esc(name) + '">' + icon('x') + '</button></div>';
  }
  function inheritedHtml() {
    var p = parentP(), rows = inhRows();
    if (!p) return '';
    if (!rows.length) return '<section class="p35-sec"><div class="pj-sec-title">' + icon('merge') + 'Z rodzica: ' + esc(p.name) + '</div><p class="p35-hint">Dziedziczenie ludzi i dostępu wyłączone w kroku Podstawowe.</p></section>';
    return '<section class="p35-sec"><div class="pj-sec-title">' + icon('merge') + 'Z rodzica: ' + esc(p.name) + '<span class="n">' + rows.length + '</span><span class="pj-spacer"></span><button class="pj-link" type="button" data-p35-go="2" data-tip="Zmień dziedziczenie w kroku Podstawowe">Zmień</button></div>' +
      '<div class="p35-list">' + rows.map(function (r) {
        var mode = modeOf(r.key), lv = capped(r.level, mode);
        var name = r.kind === 'fnperson' ? person(r.ref).name : accName(r.kind, r.ref), sub = r.kind === 'fnperson' ? 'funkcja ' + r.fns.join(', ') : r.kind === 'unit' ? 'dział' + (r.withChildren ? ' z podrzędnymi' : '') : r.kind === 'group' ? 'grupa' : 'udostępnienie';
        var ic = r.kind === 'unit' ? '<span class="cell-ico is-unit">' + icon('sitemap') + '</span>' : r.kind === 'group' ? '<span class="cell-ico is-group">' + icon('users') + '</span>' : avHtml(r.ref);
        return '<div class="p35-acc is-inh' + (mode === 'none' ? ' is-off' : '') + '">' + ic + '<span class="cell-2"><span class="cell-title">' + esc(name) + '</span><span class="cell-sub">' + esc(sub) + '</span></span>' +
          (mode === 'read' ? '<span class="st warn is-outline no-dot">zawężone</span>' : mode === 'none' ? '<span class="st muted is-outline no-dot">bez dostępu</span>' : '') +
          '<button class="p35-lv' + (mode !== 'keep' ? ' is-changed' : '') + '" type="button" data-p35-mode="' + esc(r.key) + '" data-base="' + r.level + '" aria-haspopup="menu">' + (mode === 'none' ? 'Brak' : esc(LEVEL_LABEL[lv])) + icon('chevron-d') + '</button></div>';
      }).join('') + '</div></section>';
  }
  function step3() {
    if (sharing()) { step3Sharing(); return; }
    var slots = slotsOf(st.template), req = slots.filter(function (s) { return s.req; }), opt = slots.filter(function (s) { return !s.req; });
    var miss = problems(3), needUnit = tpl().requiredRoles.indexOf('dzial') >= 0;
    host.innerHTML = (miss.length ? blockBox(miss) : '') + '<div class="p35-cols">' +
      '<div class="p35-col">' +
        '<section class="p35-sec"><div class="pj-sec-title">Wymagane role szablonu</div>' + req.map(slotHtml).join('') + '</section>' +
        (opt.length ? '<section class="p35-sec"><div class="pj-sec-title">Pozostałe funkcje</div>' + opt.map(slotHtml).join('') + '</section>' : '') +
        '<section class="p35-sec"><div class="pj-sec-title">' + icon('bot') + 'Agenci<span class="pj-spacer"></span><button class="pj-fchip is-add" type="button" data-p35-act="add-agent" aria-haspopup="menu">' + icon('plus') + 'Agent</button></div>' +
          (st.agents.length ? '<div class="p35-list">' + st.agents.map(function (a, i) {
            var ag = person(a.ref);
            return '<div class="p35-acc">' + avHtml(a.ref) + '<span class="cell-2"><span class="cell-title">' + esc(ag.name) + '</span><span class="cell-sub">' + (ag.local ? 'lokalny ' : '') + esc(ag.model) + '</span></span><button class="p35-lv" type="button" data-p35-agfn="' + i + '" aria-haspopup="menu">' + esc(a.fn) + icon('chevron-d') + '</button>' +
              '<button class="pj-icon-btn is-sm" type="button" data-p35-rm="a' + i + '" aria-label="Usuń agenta: ' + esc(ag.name) + '">' + icon('x') + '</button></div>';
          }).join('') + '</div>' : '<p class="p35-hint">Agent jest członkiem z funkcją; nigdy nie udaje człowieka. Dodanie włącza moduł Agenci.</p>') + '</section>' +
      '</div>' +
      '<div class="p35-col">' + inheritedHtml() +
        '<section class="p35-sec' + (needUnit && !hasUnit() ? ' is-miss' : '') + '"><div class="pj-sec-title">' + icon('sitemap') + 'Działy' + (needUnit ? '<span class="p35-req">wymagany</span>' : '') + '<span class="pj-spacer"></span><button class="pj-fchip is-add" type="button" data-p35-act="add-unit" aria-haspopup="menu">' + icon('plus') + 'Dział</button></div>' +
          (st.units.length ? '<div class="p35-list">' + st.units.map(function (u, i) { return accRow({ kind: 'unit', ref: u.ref, level: u.level, withChildren: u.withChildren }, i); }).join('') + '</div>' : '<p class="p35-hint">Dział daje dostęp wszystkim swoim osobom, także nowym.</p>') + '</section>' +
        '<section class="p35-sec"><div class="pj-sec-title">' + icon('users') + 'Osoby i grupy<span class="pj-spacer"></span><button class="pj-fchip is-add" type="button" data-p35-act="add-share" aria-haspopup="menu">' + icon('plus') + 'Osoba lub grupa</button></div>' +
          (st.shares.length ? '<div class="p35-list">' + st.shares.map(function (s, i) { return accRow(s, i); }).join('') + '</div>' : '<p class="p35-hint">Np. obserwator albo podwykonawca z datą wygaśnięcia.</p>') + '</section>' +
      '</div></div>';
  }
  function blockBox(miss) {
    var sugg = [];
    miss.forEach(function (m) {
      if (m.role === 'dzial') {
        // first the departments of projects from the same template, then the departments of the chosen people and of the signed-in person
        var mine = [];
        D.projects.forEach(function (x) { if (x.template === st.template && x.unit && unit(x.unit) && mine.indexOf(x.unit) < 0) mine.push(x.unit); });
        Object.keys(st.roles).forEach(function (fn) { roleList(fn).forEach(function (a) { var u = unitOfPerson(a.id); if (u && mine.indexOf(u.id) < 0) mine.push(u.id); }); });
        var me = unitOfPerson(D.me);
        if (me && mine.indexOf(me.id) < 0) mine.push(me.id);
        mine.slice(0, 3).forEach(function (uid) { sugg.push('<button class="btn btn-sm" type="button" data-p35-quick="unit:' + uid + '">' + icon('sitemap') + esc(unit(uid).name) + '</button>'); });
      } else if (m.role) {
        var best = suggestFor(m.role)[0];
        if (best) sugg.push('<button class="btn btn-sm" type="button" data-p35-quick="role:' + esc(m.role) + ':' + best.id + '">' + avHtml(best.id) + esc(best.name) + ' jako ' + esc(slotLabel(m.role, st.template)) + '<span class="pj-muted">' + esc(loadText(best)) + '</span></button>');
      }
    });
    return '<div class="pj-box is-warn p35-block"><div class="pj-box-title">' + icon('alert') + 'Brakuje: ' + esc(miss.map(function (m) { return m.role ? reqLabel(m.role, st.template) : m.text; }).join(', ')) + '</div>' +
      '<div class="pj-box-text">Szablon ' + esc(tpl().label) + ' wymaga tych ról; kreator nie przepuści dalej bez nich. Podpowiedź na podstawie funkcji, obciążenia i działów:</div>' + (sugg.length ? '<div class="pj-box-acts">' + sugg.join('') + '</div>' : '') + '</div>';
  }
  function step3Sharing() {
    var me = person(st.owner), unitMe = unitOfPerson(st.owner);
    var quick = [];
    if (unitMe && !st.units.some(function (u) { return u.ref === unitMe.id; })) quick.push('<button class="btn btn-sm" type="button" data-p35-quick="unit:' + unitMe.id + '">' + icon('sitemap') + 'Mój dział: ' + esc(unitMe.name) + '</button>');
    D.groups.forEach(function (g) { if (!st.shares.some(function (s) { return s.kind === 'group' && s.ref === g.id; })) quick.push('<button class="btn btn-sm" type="button" data-p35-quick="group:' + g.id + '">' + icon('users') + esc(g.name) + '</button>'); });
    var all = st.units.map(function (u, i) { return accRow({ kind: 'unit', ref: u.ref, level: u.level, withChildren: u.withChildren }, i); }).concat(st.shares.map(function (s, i) { return accRow(s, i); }));
    host.innerHTML = '<div class="p35-cols">' +
      '<div class="p35-col">' +
        '<section class="p35-sec"><div class="pj-sec-title">' + icon('crown') + 'Właściciel</div><div class="p35-acc is-owner">' + avHtml(me.id) + '<span class="cell-2"><span class="cell-title">' + esc(me.name) + (me.id === D.me ? ' <span class="pj-muted">(Ty)</span>' : '') + '</span><span class="cell-sub">' + esc(me.fn) + ' · Zarządzanie, bezterminowo</span></span><button class="pj-link" type="button" data-p35-act="owner" aria-haspopup="menu">Zmień</button></div></section>' +
        '<section class="p35-sec"><div class="pj-sec-title">Szybko dodaj</div>' + (quick.length ? '<div class="p35-quick">' + quick.join('') + '</div>' : '<p class="p35-hint">Twój dział i grupy są już na liście.</p>') +
          '<p class="p35-hint">Bez ról: zobaczy projekt tylko właściciel i lista obok. Dział daje dostęp swoim osobom, także nowym.</p></section>' +
        (inheritedHtml()) +
      '</div>' +
      '<div class="p35-col"><section class="p35-sec"><div class="pj-sec-title">' + icon('share') + 'Udostępnione dla<span class="n">' + all.length + '</span><span class="pj-spacer"></span><button class="pj-fchip is-add" type="button" data-p35-act="add-any" aria-haspopup="menu">' + icon('plus') + 'Osoba, grupa lub dział</button></div>' +
        (all.length ? '<div class="p35-list">' + all.join('') + '</div>' : '<div class="pj-empty p35-empty">' + icon('lock') + '<b>Tylko Ty</b><span>Dodaj dział, grupę albo osobę z poziomem dostępu.</span></div>') + '</section></div>' +
    '</div>';
  }
  // exact function first, then a fitting one (Dyrektor Działu Realizacji for PM), then present before absent, then the lower load
  function suggestFor(fn) {
    var fits = FIT[fn] || [fn];
    var taken = roleList(fn).map(function (a) { return a.id; });
    var match = D.people.filter(function (p) { return taken.indexOf(p.id) < 0 && p.functions.some(function (f) { return fits.indexOf(f) >= 0; }); });
    function exact(p) { return p.functions.indexOf(fn) >= 0 ? 0 : 1; }
    return match.sort(function (a, b) { return exact(a) - exact(b) || (a.absence ? 1 : 0) - (b.absence ? 1 : 0) || a.load - b.load; });
  }
  function personMenu(fn, anchor) {
    var taken = roleList(fn).map(function (a) { return a.id; }), sug = suggestFor(fn);
    var rest = D.people.filter(function (p) { return taken.indexOf(p.id) < 0 && sug.indexOf(p) < 0; });
    function item(p) { return { label: p.name, html: avHtml(p.id), end: loadText(p), run: function () { assign(fn, p.id); } }; }
    PJ.menu(anchor, [{ header: 'Pasują do funkcji: ' + slotLabel(fn, st.template) }].concat(sug.length ? sug.map(item) : [{ note: 'Nikt w organizacji nie ma tej funkcji' }]).concat([{ sep: true }, { header: 'Pozostałe osoby (obciążenie)' }]).concat(rest.map(item)));
  }
  function assign(fn, pid) {
    var list = roleList(fn);
    if (SINGLE[fn]) list.length = 0;
    list.push({ id: pid, until: '', admin: fn === 'PM' });
    var p = person(pid);
    render();
    PJ.toast(p.name + ': ' + slotLabel(fn, st.template) + (p.absence ? ' (' + p.absence + ')' : ''), { icon: 'user-plus', undo: function () { var i = list.map(function (a) { return a.id; }).indexOf(pid); if (i >= 0) list.splice(i, 1); render(); } });
  }
  function addAccess(kind, ref, level) {
    if (kind === 'unit') { if (st.units.some(function (u) { return u.ref === ref; })) return; st.units.push({ ref: ref, level: level || 'collab', withChildren: false }); }
    else { if (st.shares.some(function (s) { return s.kind === kind && s.ref === ref; })) return; st.shares.push({ kind: kind, ref: ref, level: level || (kind === 'group' ? 'collab' : 'read'), expires: '' }); }
    render();
    PJ.toast('Dostęp: ' + accName(kind, ref) + ' (' + LEVEL_LABEL[level || (kind === 'person' ? 'read' : 'collab')] + ')', { icon: kind === 'unit' ? 'sitemap' : kind === 'group' ? 'users' : 'user-plus', undo: function () {
      if (kind === 'unit') st.units = st.units.filter(function (u) { return u.ref !== ref; }); else st.shares = st.shares.filter(function (s) { return !(s.kind === kind && s.ref === ref); });
      render();
    } });
  }
  function unitItems() {
    return D.orgUnits.map(function (u) {
      var on = st.units.some(function (x) { return x.ref === u.id; });
      return { label: (unitDepth(u) ? new Array(unitDepth(u) + 1).join('› ') : '') + u.name, icon: 'sitemap', end: plural(D.unitMembers(u.id, false).length, 'osoba', 'osoby', 'osób'), disabled: on ? 'Dział jest już na liście' : null, run: function () { addAccess('unit', u.id); } };
    });
  }
  function shareItems() {
    var taken = st.shares.map(function (s) { return s.kind + ':' + s.ref; });
    return [{ header: 'Grupy' }].concat(D.groups.map(function (g) { return { label: g.name, icon: 'users', end: plural(g.members.length, 'osoba', 'osoby', 'osób'), disabled: taken.indexOf('group:' + g.id) >= 0 ? 'Grupa jest już na liście' : null, run: function () { addAccess('group', g.id); } }; }))
      .concat([{ sep: true }, { header: 'Osoby' }]).concat(D.people.filter(function (p) { return p.id !== st.owner; }).map(function (p) {
        return { label: p.name, html: avHtml(p.id), end: p.fn, disabled: taken.indexOf('person:' + p.id) >= 0 ? 'Osoba jest już na liście' : null, run: function () { addAccess('person', p.id); } };
      }));
  }
  function levelMenu(anchor, current, apply) {
    PJ.menu(anchor, [{ header: 'Poziom dostępu' }].concat(LEVELS.map(function (l) {
      return { label: l[1], end: l[2], checked: current === l[0], run: function () { apply(l[0]); } };
    })));
  }

  // =============================================================================
  // Step 4: modules and the matrix function x module
  // =============================================================================
  function baseCell(fn, mod) {
    var m = tpl().matrix[fn];
    if (mod === 'finanse' && D.financeFunctions.indexOf(fn) < 0) return { lv: '-', src: 'fin' };
    if (m && m[mod] !== undefined) return { lv: m[mod], src: 'tpl' };
    if (fn === 'PM') return { lv: 'A', src: 'role' };
    var role = D.roles.filter(function (r) { return r.id === fn; })[0], hit = role ? role.grants.split(' ').filter(function (g) { return g.split(':')[0] === AREA[mod]; })[0] : null;
    return { lv: hit ? hit.split(':')[1] : 'R', src: 'role' };
  }
  function cell(fn, mod) { var o = st.matrix[fn] && st.matrix[fn][mod]; var b = baseCell(fn, mod); return o && o !== b.lv ? { lv: o, src: b.src, changed: true, base: b.lv } : b; }
  function matrixChanges() {
    if (sharing()) return 0;
    var n = 0, mods = modules();
    Object.keys(tpl().matrix).forEach(function (fn) { mods.forEach(function (m) { if (cell(fn, m).changed) n++; }); });
    return n;
  }
  function modLock(m) {
    var p = parentP();
    if (m.always) return 'Dane są zawsze włączone';
    if (st.inherit.modules && p) return 'Moduły dziedziczone z rodzica ' + p.name + ' (krok Podstawowe)';
    if (m.app && !D.apps[m.app]) return 'Wymaga aplikacji ' + m.app;
    return null;
  }
  function step4() {
    var on = modules(), base = tpl().modules, groups = [];
    D.modules.forEach(function (m) { var g = groups.filter(function (x) { return x.name === m.group; })[0]; if (!g) { g = { name: m.group, mods: [] }; groups.push(g); } g.mods.push(m); });
    var modsHtml = '<section class="p35-sec"><div class="pj-sec-title">Moduły<span class="n">' + on.length + '</span><span class="pj-spacer"></span>' + (st.modules && !st.inherit.modules ? '<button class="pj-link" type="button" data-p35-act="mods-reset">Przywróć moduły szablonu</button>' : '') + '</div><div class="p35-mgroups">' + groups.map(function (g) {
      return '<div class="p35-mgroup"><div class="p35-mgroup-t">' + esc(g.name) + '</div><div class="p35-mchips">' + g.mods.map(function (m) {
        var is = on.indexOf(m.id) >= 0, lock = modLock(m), diff = is !== (base.indexOf(m.id) >= 0) && !st.inherit.modules;
        var req = m.requires ? MOD[m.requires] : null;
        var tip = m.label + (req ? ' · wymaga: ' + req.label : '') + (m.app ? ' · dane aplikacji ' + m.app : '') + (lock ? ' · ' + lock : '') + (diff ? ' · zmienione względem szablonu' : '');
        return '<button class="p35-mod' + (is ? ' is-on' : '') + (diff ? ' is-diff' : '') + '" type="button" role="switch" aria-checked="' + is + '" data-p35-mod="' + m.id + '"' + (lock ? ' aria-disabled="true"' : '') + ' data-tip="' + esc(tip) + '">' + icon(m.icon) + '<span>' + esc(m.label) + '</span>' + (m.app ? '<span class="p35-app">' + esc(m.app) + '</span>' : '') + '</button>';
      }).join('') + '</div></div>';
    }).join('') + '</div></section>';
    host.innerHTML = modsHtml + (sharing() ? levelsTable(on) : matrixHtml(on));
  }
  function levelsTable(on) {
    return '<section class="p35-sec p35-mx-sec"><div class="pj-sec-title">Poziomy dostępu w modułach</div><p class="p35-hint">W szablonie Dokumenty i chat uprawnienia wynikają z poziomu udostępnienia, bez funkcji.</p><div class="p35-mx-wrap"><table class="p35-mx"><thead><tr><th>Poziom</th>' + on.map(function (m) { return '<th data-tip="' + esc(MOD[m].label) + '">' + icon(MOD[m].icon) + '<span class="p35-mx-l">' + esc(MOD[m].label) + '</span></th>'; }).join('') + '</tr></thead><tbody>' +
      LEVELS.map(function (l) { return '<tr><th>' + l[1] + '</th>' + on.map(function (m) { var lv = l[0] === 'manage' ? 'A' : l[0] === 'collab' || m === 'chat' ? 'W' : 'R'; return '<td><span class="p35-c" data-lv="' + lv + '">' + lv + '</span></td>'; }).join('') + '</tr>'; }).join('') + '</tbody></table></div></section>';
  }
  function matrixHtml(on) {
    var fns = Object.keys(tpl().matrix), n = matrixChanges(), base = tpl().modules;
    return '<section class="p35-sec p35-mx-sec"><div class="pj-sec-title">Uprawnienia: funkcja × moduł<span class="p35-from">z szablonu ' + esc(tpl().label) + '</span><span class="pj-spacer"></span>' +
      (n ? '<span class="p35-changed">' + plural(n, 'zmiana', 'zmiany', 'zmian') + '</span><button class="pj-link" type="button" data-p35-act="mx-reset">Przywróć szablon</button>' : '') + '</div>' +
      '<div class="p35-mx-wrap"><table class="p35-mx"><thead><tr><th>Funkcja</th>' + on.map(function (m) { var extra = base.indexOf(m) < 0; return '<th class="' + (extra ? 'is-extra' : '') + '" data-tip="' + esc(MOD[m].label + (extra ? ' · spoza szablonu: poziomy z katalogu ról' : '')) + '">' + icon(MOD[m].icon) + '<span class="p35-mx-l">' + esc(MOD[m].label) + '</span></th>'; }).join('') + '</tr></thead><tbody>' +
      fns.map(function (fn) {
        return '<tr><th><span class="p35-mx-fn">' + esc(fn) + '</span>' + (D.financeFunctions.indexOf(fn) >= 0 ? '<span class="p35-fin" data-tip="Dostęp do finansów: widzi marżę i kalkulację">' + icon('wallet') + '</span>' : '') + '</th>' + on.map(function (m) {
          var c = cell(fn, m);
          return '<td><button class="p35-c' + (c.changed ? ' is-changed' : '') + (c.src === 'role' ? ' is-role' : '') + '" type="button" data-lv="' + c.lv + '" data-p35-cell="' + esc(fn) + '|' + m + '" aria-haspopup="menu" aria-label="' + esc(fn + ', ' + MOD[m].label + ': ' + c.lv) + '" data-tip="' + esc(fn + ' · ' + MOD[m].label + ': ' + lvName(c.lv) + (c.changed ? ' (szablon: ' + lvName(c.base) + ')' : '')) + '">' + c.lv + '</button></td>';
        }).join('') + '</tr>';
      }).join('') + '</tbody></table></div>' +
      '<div class="p35-mx-foot"><span class="p35-legend">' + MATRIX_LV.map(function (l) { return '<span><span class="p35-c" data-lv="' + l[0] + '">' + l[0] + '</span>' + l[1] + '</span>'; }).join('') + '<span><span class="p35-c is-changed" data-lv="W">W</span>zmienione</span></span>' +
      '<span class="p35-finnote">' + icon('wallet') + 'Marżę i kalkulację widzą tylko funkcje z dostępem do finansów: ' + esc(D.financeFunctions.join(', ')) + '.</span></div></section>';
  }
  function lvName(lv) { return MATRIX_LV.filter(function (l) { return l[0] === lv; })[0][1].toLowerCase(); }
  function toggleModule(id) {
    var list = modules(), before = list.slice(), extra = [];
    if (list.indexOf(id) >= 0) {
      var drop = [id];
      for (var grew = true; grew;) { grew = false; D.modules.forEach(function (m) { if (m.requires && drop.indexOf(m.requires) >= 0 && drop.indexOf(m.id) < 0 && list.indexOf(m.id) >= 0) { drop.push(m.id); grew = true; } }); }
      if (id === 'agenci' && st.agents.length) { PJ.toast('Najpierw usuń agentów z kroku Ludzie (' + st.agents.length + ')', { tone: 'info', icon: 'bot' }); return; }
      list = list.filter(function (x) { return drop.indexOf(x) < 0; });
      extra = drop.slice(1);
    } else {
      (function add(x) { var m = MOD[x]; if (m.requires && list.indexOf(m.requires) < 0) { add(m.requires); extra.push(m.requires); } if (list.indexOf(x) < 0) list.push(x); })(id);
    }
    st.modules = list;
    render();
    var on = list.indexOf(id) >= 0;
    PJ.toast((on ? 'Włączono ' : 'Wyłączono ') + MOD[id].label + (extra.length ? (on ? '; włączono też: ' : '; wyłączono też zależne: ') + extra.map(function (x) { return MOD[x].label; }).join(', ') : ''), { icon: MOD[id].icon, undo: function () { st.modules = before; render(); } });
  }

  // =============================================================================
  // Step 5: summary and creation
  // =============================================================================
  function srcHtml(s) {
    function why(ic, text, cls) { return '<span class="p35-why' + (cls ? ' ' + cls : '') + '" data-tip="' + esc(text) + '">' + icon(ic) + '<span>' + esc(text) + '</span></span>'; }
    if (s.kind === 'owner') return why('crown', 'właściciel');
    if (s.kind === 'function') return why('user', 'funkcja ' + s.ref);
    if (s.kind === 'unit') return why('sitemap', unit(s.ref).name + (s.withChildren ? ' z podrzędnymi' : ''));
    if (s.kind === 'group') return why('users', 'grupa ' + group(s.ref).name);
    if (s.kind === 'person') return why('share', 'udostępnienie');
    var via = (s.via || []).map(function (v) { return v.kind === 'unit' ? unit(v.ref).name : v.kind === 'group' ? 'grupa ' + group(v.ref).name : v.kind === 'function' ? 'funkcja ' + v.ref : v.kind === 'owner' ? 'właściciel' : v.kind === 'inherited' ? 'dziedziczenie' : 'udostępnienie'; });
    return why('merge', 'z rodzica: ' + via.filter(function (x, i) { return via.indexOf(x) === i; }).join(', ') + (s.narrowed ? ', zawężone' : ''), 'is-inh');
  }
  function accessListHtml(acc) {
    return '<div class="p35-who-list">' + acc.map(function (e) {
      var p = person(e.person);
      return '<div class="p35-who-row">' + avHtml(e.person) + '<span class="cell-2"><button class="cell-title pj-link" type="button" data-peek="person:' + p.id + '" data-entity="person:' + p.id + '">' + esc(p.name) + '</button><span class="cell-sub">' + esc(p.fn) + '</span></span>' +
        '<span class="st ' + (e.level === 'manage' ? 'accent' : e.level === 'collab' ? 'info' : 'muted') + ' no-dot">' + LEVEL_LABEL[e.level] + '</span><span class="p35-whys">' + e.sources.map(srcHtml).join('') + '</span></div>';
    }).join('') + '</div>';
  }
  function step5() {
    var t = tpl(), p = parentP(), co = companyOf(clientId()), k = contractId(), mods = modules(), acc = draftAccess(), miss = problems();
    var fnRows = sharing() ? [] : slotsOf(st.template).filter(function (s) { return holders(s.fn).length; });
    var counts = { manage: 0, collab: 0, read: 0 };
    acc.forEach(function (e) { counts[e.level]++; });
    host.innerHTML = '<div class="p35-cols is-sum">' +
      '<div class="p35-col">' +
        '<section class="p35-card"><div class="p35-pv-id"><span class="cell-ico is-lg" data-tpl="' + t.id + '">' + icon(t.icon) + '</span><span class="cell-2"><span class="p35-sum-name">' + esc(st.name.trim() || 'Bez nazwy') + '</span><span class="cell-sub">' + (p ? esc(p.fullName) + ' › ' : '') + 'szablon ' + esc(t.label) + (st.key ? ' · <span class="pj-key">' + esc(st.key) + '</span>' : '') + '</span></span><button class="pj-link" type="button" data-p35-go="2">Zmień</button></div>' +
          (st.about ? '<p class="p35-about">' + esc(st.about) + '</p>' : '') +
          '<dl class="p35-props">' +
          '<dt>Klient</dt><dd>' + (co ? esc(co.name) + (k ? ' · <span class="pj-key">' + esc(k) + '</span>' : ' · bez umowy') + (st.inherit.client && p && p.clientId ? ' <span class="pj-muted">(z rodzica)</span>' : '') : '<span class="pj-muted">bez klienta</span>') + '</dd>' +
          (needsClientProject() ? '<dt>Projekt klienta</dt><dd>powstanie razem z projektem: ' + esc(co.short) + ' (rodzic)</dd>' : '') +
          '<dt>Moduły</dt><dd><span class="p35-mis">' + modIcons(mods) + '</span><span class="cell-sub">' + esc(mods.map(function (m) { return MOD[m].label; }).join(', ')) + '</span></dd>' +
          (sharing() ? '<dt>Właściciel</dt><dd>' + PJ.who(st.owner) + '</dd>' : '<dt>Funkcje</dt><dd class="p35-fnlist">' + (fnRows.length ? fnRows.map(function (s) { return '<span><b>' + esc(slotLabel(s.fn, st.template)) + '</b> ' + esc(holders(s.fn).map(function (x) { return person(x).name; }).join(', ')) + '</span>'; }).join('') : '<span class="pj-muted">brak</span>') + '</dd>') +
          (matrixChanges() ? '<dt>Uprawnienia</dt><dd>macierz szablonu, ' + plural(matrixChanges(), 'zmiana', 'zmiany', 'zmian') + ' <button class="pj-link" type="button" data-p35-go="4">Pokaż</button></dd>' : '<dt>Uprawnienia</dt><dd>macierz szablonu bez zmian</dd>') +
          (st.agents.length ? '<dt>Agenci</dt><dd>' + st.agents.map(function (a) { return esc(person(a.ref).name + ' (' + a.fn + ')'); }).join(', ') + '</dd>' : '') +
          (p ? '<dt>Dziedziczy</dt><dd>' + esc(['people', 'access', 'modules', 'client', 'types'].filter(function (x) { return st.inherit[x] && !(st.priv && (x === 'people' || x === 'access')); }).map(function (x) { return { people: 'ludzi', access: 'dostęp', modules: 'moduły', client: 'klienta', types: 'typy zadań' }[x]; }).join(', ') || 'nic') + (st.priv ? ' · prywatny' : '') + '</dd>' : '') +
          '</dl></section>' +
        (miss.length ? '<section class="pj-box is-bad p35-miss"><div class="pj-box-title">' + icon('alert') + 'Blokuje utworzenie: ' + miss.length + '</div>' + miss.map(function (m) { return '<button class="p35-pv-mi" type="button" data-p35-go="' + m.step + '" data-field="' + (m.field || '') + '">' + esc(m.text) + '<span class="pj-muted">krok ' + m.step + '</span>' + icon('chevron-r') + '</button>'; }).join('') + '</section>'
          : '<div class="p35-pv-ok">' + icon('check-circle') + 'Nic nie blokuje utworzenia</div>') +
      '</div>' +
      '<div class="p35-col"><section class="p35-card p35-who"><div class="pj-sec-title">' + icon('eye') + 'Kto zobaczy projekt</div>' +
        '<div class="p35-who-top"><span class="p35-who-n">' + acc.length + '</span><span class="cell-2"><span class="cell-title">' + PJ.plural(acc.length, 'osoba', 'osoby', 'osób') + ' z dostępem</span><span class="cell-sub">liczone ze szkicu, tak jak „Dlaczego widzi?” w ustawieniach</span></span></div>' +
        '<div class="p35-who-split">' + ['manage', 'collab', 'read'].map(function (lv) { return '<span><b>' + counts[lv] + '</b>' + LEVEL_LABEL[lv] + '</span>'; }).join('') + '</div>' +
        '<button class="p35-who-toggle" type="button" data-p35-act="who" aria-expanded="' + !!st.showAccess + '">' + icon('chevron-d') + (st.showAccess ? 'Ukryj listę' : 'Pokaż, kto i dlaczego') + '</button>' +
        (st.showAccess ? accessListHtml(acc) : '') + '</section></div>' +
    '</div>';
  }
  // the created project is the draft plus its basics; D.addProject gives it the fields of the data contract and joins the index,
  // the parent's children and the recent list (kept in localStorage, so every screen of the set shows it)
  function buildProject() {
    var d = draftProject(), coId = clientId();
    d.name = st.name.trim(); d.template = st.template; d.key = st.key || null; d.about = st.about; d.modules = modules();
    d.pm = holders('PM')[0] || st.owner; d.client = coId || null; d.contract = contractId() || null; d.agents = st.agents.slice();
    d.matrix = JSON.parse(JSON.stringify(st.matrix)); d.next = 'Pierwszy krok · do ustalenia'; d.isNew = true; d.deal = st.deal || null;
    if (d.parent) d.inherit = { modules: !!st.inherit.modules, types: !!st.inherit.types, priv: !!st.priv };
    return d;
  }
  function addClientProject(d) {
    var co = companyOf(d.client), pm = d.pm;
    return D.addProject({ name: co.short, template: 'klient', client: co.id, contract: d.contract, unit: 'realizacja', owner: pm, pm: pm,
      access: [{ kind: 'unit', ref: 'realizacja', level: 'collab', withChildren: false, expires: null }, { kind: 'unit', ref: 'sprzedaz', level: 'read', withChildren: true, expires: null }],
      functions: [{ person: pm, fn: 'PM', expires: null, admin: true }], next: 'Pierwszy krok · do ustalenia', isNew: true });
  }
  function create() {
    var snapshot = JSON.parse(JSON.stringify(st)), d = buildProject(), parentMade = needsClientProject() ? addClientProject(d) : null;
    if (parentMade) { d.parent = parentMade.id; d.inherit = { modules: false, types: true, priv: false }; }
    var proj = D.addProject(d), id = proj.id;
    if (st.deal) D.patchDeal(st.deal, { project: id });
    PJ.ui.set('draft', null);
    st.done = id;
    render();
    PJ.toast('Utworzono ' + proj.name + (proj.key ? ' (' + proj.key + ')' : '') + (parentMade ? ' pod nowym projektem klienta ' + parentMade.name : '') + ': ' + plural(proj.modules.length, 'moduł', 'moduły', 'modułów') + ', ' + plural(D.effectiveAccess(id).length, 'osoba', 'osoby', 'osób') + ' z dostępem', {
      icon: 'check-circle', undo: function () { removeCreated(id); if (parentMade) D.removeProject(parentMade.id); st = restore(snapshot); st.step = 5; PJ.ui.set('draft', st); render(); },
      action: { label: 'Otwórz projekt', run: function () { openCreated(id); } } });
  }
  function removeCreated(id) {
    if (PJ.project() && PJ.project().id === id) PJ.setProject('nextapp');
    D.removeProject(id);
    if (st.deal) D.patchDeal(st.deal, { project: null });
  }
  function openCreated(id) {
    var p = D.project(id);
    if (!p) return;
    PJ.setProject(id);
    PJ.toggleSide(true);
    PJ.toast('Panel projektu: ' + p.name, { icon: 'folder-open', tone: 'info' });
  }
  function doneView() {
    var p = D.project(st.done);
    if (!p) { st.done = null; render(); return; }
    var t = TPL[p.template];
    host.innerHTML = '<div class="p35-done"><span class="p35-done-ico">' + icon('check-circle') + '</span><div class="p35-done-t">' + esc(p.name) + (p.key ? ' <span class="pj-key">' + esc(p.key) + '</span>' : '') + '</div>' +
      '<div class="p35-done-s">szablon ' + esc(t.label) + (p.parent ? ' · podprojekt ' + esc(D.project(p.parent).name) : '') + ' · ' + plural(p.modules.length, 'moduł', 'moduły', 'modułów') + ' · ' + plural(D.effectiveAccess(p.id).length, 'osoba', 'osoby', 'osób') + ' z dostępem</div>' +
      '<div class="p35-done-mods">' + p.modules.map(function (m) { return '<span class="p35-chip">' + icon(MOD[m].icon) + esc(MOD[m].label) + '</span>'; }).join('') + '</div>' +
      '<div class="pj-actions"><button class="btn" type="button" data-p35-act="again">' + icon('plus') + 'Utwórz kolejny projekt</button><button class="btn" type="button" data-p35-act="child">' + icon('merge') + 'Dodaj podprojekt</button><a class="btn btn-ghost" href="p02-projekty.html">' + icon('folder') + 'Wszystkie projekty</a></div>' +
      (p.modules.indexOf('wymagania') >= 0 ? '<div class="pj-box is-agent p35-done-plan"><div class="pj-box-title">' + icon('clipboard') + 'Masz dokumenty wymagań?</div><div class="pj-box-text">Wgraj SWZ albo OPZ, umowę i arkusze wymagań (PDF, Word, Excel), a przygotujemy propozycję zadań, zależności i harmonogramu do Twojej korekty.</div><div class="pj-box-acts"><a class="btn btn-sm" href="p39-wymagania.html?scene=start">' + icon('sparkles') + 'Plan z dokumentów</a></div></div>' : '') +
      '<p class="p35-hint">Główna akcja „Otwórz projekt” przełącza panel projektu na nowy projekt.</p></div>';
  }

  // =============================================================================
  // Render and navigation
  // =============================================================================
  function render() {
    if (st.seen.indexOf(st.step) < 0) st.seen.push(st.step);
    renderHead();
    if (st.done) doneView();
    else if (st.step === 1) step1(); else if (st.step === 2) step2(); else if (st.step === 3) step3(); else if (st.step === 4) step4(); else step5();
    renderRail(); renderPreview(); renderToolbar();
    if (!st.done) save();
  }
  function light() {
    renderRail(); renderPreview(); renderToolbar();
    var ks = q('keyst');
    if (ks) ks.innerHTML = keyStatusHtml();
    save();
  }
  function go(n, field) {
    if (st.done) return;
    n = Math.max(1, Math.min(5, n));
    // forward only over valid steps: the first invalid one stops the jump and says why
    for (var i = st.step; i < n; i++) {
      var bad = problems(i);
      if (bad.length) { st.step = i; render(); PJ.toast('Brakuje: ' + bad.map(function (x) { return x.text; }).join('; '), { tone: 'warn' }); focusField(bad[0].field); return; }
    }
    st.step = n;
    render();
    host.parentNode.scrollTop = 0;
    if (field) focusField(field);
    else if (n === 2 && !st.name) focusField('name');
  }
  function focusField(f) { if (!f) return; var el = host.querySelector('[data-p35-in="' + f + '"]'); if (el) { el.focus({ preventScroll: true }); if (el.setSelectionRange) el.setSelectionRange(el.value.length, el.value.length); } }
  function next() {
    if (st.done) { openCreated(st.done); return; }
    if (st.step < 5) { go(st.step + 1); return; }
    var bad = problems();
    if (bad.length) { PJ.toast('Nie można utworzyć: ' + bad.map(function (x) { return x.text; }).join('; '), { tone: 'warn' }); return; }
    create();
  }

  // =============================================================================
  // Events
  // =============================================================================
  nextBtn.addEventListener('click', function () { next(); });
  backBtn.addEventListener('click', function () { if (st.step > 1) { st.step--; render(); } });
  q('more').addEventListener('click', function (e) {
    PJ.menu(e.currentTarget, [
      { header: 'Szkic' },
      { label: 'Zacznij od nowa', icon: 'refresh', run: function () { var snap = JSON.parse(JSON.stringify(st)); st = fresh(); render(); PJ.toast('Nowy szkic', { icon: 'refresh', undo: function () { st = restore(snap); render(); } }); } },
      { label: 'Porzuć szkic…', icon: 'trash', danger: true, run: discardAsk },
      { sep: true },
      { label: 'Z wygranej szansy', icon: 'trending-up', items: D.deals.map(function (d) { return { label: d.title, end: d.stage, run: function () { applyDeal(d.id); render(); } }; }) },
      { label: 'Importuj archiwum projektu…', icon: 'upload', href: 'p02-projekty.html?scene=import' },
      { label: 'Wszystkie projekty', icon: 'folder', href: 'p02-projekty.html' }
    ], { align: 'end' });
  });
  rail.addEventListener('click', function (e) { var b = e.target.closest('[data-p35-go]'); if (b) go(+b.getAttribute('data-p35-go')); });
  preview.addEventListener('click', function (e) { var b = e.target.closest('[data-p35-go]'); if (b) go(+b.getAttribute('data-p35-go'), b.getAttribute('data-field') || null); });
  // the live preview follows the hovered template card
  host.addEventListener('mouseover', function (e) {
    var c = e.target.closest('[data-tpl-pick]'), id = c ? c.getAttribute('data-tpl-pick') : null;
    if (id !== hoverTpl) { hoverTpl = id; renderPreview(); }
  });
  host.addEventListener('mouseleave', function () { if (hoverTpl) { hoverTpl = null; renderPreview(); } });
  function pickTemplate(id) {
    // a click on the chosen card continues, like a double click
    if (id === st.template) { go(2); return; }
    var before = st.template;
    st.template = id; st.modules = null; st.matrix = {};
    if (!sharing()) prefillPM();
    syncClientParent();
    render();
    PJ.toast('Szablon: ' + TPL[id].label + ' · ' + plural(TPL[id].modules.length, 'moduł', 'moduły', 'modułów') + ' na start', { icon: TPL[id].icon, undo: function () { st.template = before; st.modules = null; render(); } });
  }
  // the signed-in person leads by default when they are a PM (the wizard still asks for every required role)
  function prefillPM() { var me = person(D.me); if (me.functions.indexOf('PM') >= 0 && !roleList('PM').length && !holders('PM').length) roleList('PM').push({ id: D.me, until: '', admin: true }); }
  host.addEventListener('dblclick', function (e) { var c = e.target.closest('[data-tpl-pick]'); if (c) { st.template = c.getAttribute('data-tpl-pick'); go(2); } });
  host.addEventListener('click', function (e) {
    var t = e.target, n;
    if ((n = t.closest('[data-tpl-pick]'))) { pickTemplate(n.getAttribute('data-tpl-pick')); return; }
    if ((n = t.closest('[data-p35-go]'))) { go(+n.getAttribute('data-p35-go'), n.getAttribute('data-field') || null); return; }
    if ((n = t.closest('[data-p35-key]'))) { st.key = n.getAttribute('data-p35-key'); st.keyTouched = true; var ki = host.querySelector('[data-p35-in="key"]'); if (ki) ki.value = st.key; light(); return; }
    if ((n = t.closest('[data-p35-co]'))) { st.client = n.getAttribute('data-p35-co'); st.coQuery = ''; var ks = contractsOf(st.client); st.contract = (st.template === 'utrzymanie' || st.template === 'realizacja') && ks.length ? ks[0].id : null; syncClientParent(); render(); return; }
    if ((n = t.closest('[data-p35-contract]'))) { if (n.getAttribute('aria-disabled') === 'true') return; st.contract = n.getAttribute('data-p35-contract') || null; render(); return; }
    if ((n = t.closest('[data-p35-inh]'))) {
      if (n.getAttribute('aria-disabled') === 'true') return;
      var key = n.getAttribute('data-p35-inh');
      st.inherit[key] = !st.inherit[key];
      if (key === 'modules' && !st.inherit.modules) st.modules = null;
      render(); return;
    }
    if ((n = t.closest('[data-p35-pick]'))) { personMenu(n.getAttribute('data-p35-pick'), n); return; }
    if ((n = t.closest('[data-p35-pchip]'))) { chipMenu(n); return; }
    if ((n = t.closest('[data-p35-quick]'))) {
      var qv = n.getAttribute('data-p35-quick').split(':');
      if (qv[0] === 'role') assign(qv[1], qv[2]); else addAccess(qv[0], qv[1], null);
      return;
    }
    if ((n = t.closest('[data-p35-lvl]'))) {
      var v = n.getAttribute('data-p35-lvl'), arr = v[0] === 'u' ? st.units : st.shares, it = arr[+v.slice(1)];
      levelMenu(n, it.level, function (lv) { var old = it.level; it.level = lv; render(); PJ.toast(accName(it.kind || 'unit', it.ref) + ': ' + LEVEL_LABEL[lv], { icon: 'key', undo: function () { it.level = old; render(); } }); });
      return;
    }
    if ((n = t.closest('[data-p35-mode]'))) {
      var mk = n.getAttribute('data-p35-mode'), baseLv = n.getAttribute('data-base'), cur = modeOf(mk);
      PJ.menu(n, [{ header: 'Dostęp z rodzica' }, { label: 'Jak u rodzica: ' + LEVEL_LABEL[baseLv], checked: cur === 'keep', run: function () { delete st.inh[mk]; render(); } },
        { label: 'Zawęź do odczytu', checked: cur === 'read', disabled: baseLv === 'read' ? 'U rodzica to już Odczyt' : null, run: function () { st.inh[mk] = 'read'; render(); } },
        { label: 'Bez dostępu w podprojekcie', checked: cur === 'none', danger: true, run: function () { st.inh[mk] = 'none'; render(); } },
        { note: 'Poszerzenie: dodaj dział albo osobę z wyższym poziomem obok.' }]);
      return;
    }
    if ((n = t.closest('[data-p35-exp]'))) { var sh = st.shares[+n.getAttribute('data-p35-exp')]; expiryWindow(sh, 'expires', accName(sh.kind, sh.ref)); return; }
    if ((n = t.closest('[data-p35-wc]'))) { if (n.getAttribute('aria-disabled') === 'true') return; var u = st.units[+n.getAttribute('data-p35-wc')]; u.withChildren = !u.withChildren; render(); return; }
    if ((n = t.closest('[data-p35-rm]'))) {
      var rv = n.getAttribute('data-p35-rm'), list = rv[0] === 'u' ? st.units : rv[0] === 'a' ? st.agents : st.shares, idx = +rv.slice(1), gone = list[idx];
      list.splice(idx, 1); render();
      PJ.toast('Usunięto: ' + (rv[0] === 'a' ? person(gone.ref).name : accName(gone.kind || 'unit', gone.ref)), { icon: 'x', undo: function () { list.splice(idx, 0, gone); render(); } });
      return;
    }
    if ((n = t.closest('[data-p35-agfn]'))) {
      var ag = st.agents[+n.getAttribute('data-p35-agfn')], fnsA = D.agents.map(function (a) { return a.fn; }).filter(function (x, i, a) { return a.indexOf(x) === i; });
      PJ.menu(n, [{ header: 'Funkcja agenta' }].concat(fnsA.map(function (f) { return { label: f, checked: ag.fn === f, run: function () { ag.fn = f; render(); } }; })));
      return;
    }
    if ((n = t.closest('[data-p35-mod]'))) { if (n.getAttribute('aria-disabled') === 'true') return; toggleModule(n.getAttribute('data-p35-mod')); return; }
    if ((n = t.closest('[data-p35-cell]'))) { cellMenu(n); return; }
    if ((n = t.closest('[data-p35-act]'))) act(n.getAttribute('data-p35-act'), n);
  });
  function act(a, n) {
    if (a === 'co-change') { st.client = null; st.contract = null; render(); focusField('coq'); }
    else if (a === 'co-new') { st.coNew = true; st.coNip = ''; render(); focusField('nip'); }
    else if (a === 'co-cancel') { st.coNew = false; render(); }
    else if (a === 'co-add') addCompany();
    else if (a === 'priv') { st.priv = !st.priv; render(); }
    else if (a === 'add-unit') PJ.menu(n, [{ header: 'Działy ze struktury organizacyjnej' }].concat(unitItems()));
    else if (a === 'add-share') PJ.menu(n, shareItems());
    else if (a === 'add-any') PJ.menu(n, [{ header: 'Działy' }].concat(unitItems()).concat([{ sep: true }]).concat(shareItems()));
    else if (a === 'add-agent') PJ.menu(n, [{ header: 'Agenci organizacji' }].concat(D.agents.map(function (ag) {
      var on = st.agents.some(function (x) { return x.ref === ag.id; });
      return { label: ag.name, html: avHtml(ag.id), end: (ag.local ? 'lokalny ' : '') + ag.model, disabled: on ? 'Agent jest już w projekcie' : null, run: function () {
        var had = modules().indexOf('agenci') >= 0;
        st.agents.push({ ref: ag.id, fn: ag.fn }); render();
        PJ.toast(ag.name + ': ' + ag.fn + (had ? '' : '; włączono moduł Agenci'), { icon: 'bot', undo: function () { st.agents = st.agents.filter(function (x) { return x.ref !== ag.id; }); render(); } });
      } };
    })));
    else if (a === 'owner') PJ.menu(n, [{ header: 'Właściciel projektu' }].concat(D.people.map(function (p) { return { label: p.name, html: avHtml(p.id), end: p.fn, checked: p.id === st.owner, run: function () { var old = st.owner; st.owner = p.id; render(); PJ.toast('Właściciel: ' + p.name, { icon: 'crown', undo: function () { st.owner = old; render(); } }); } }; })));
    else if (a === 'mods-reset') { var before = st.modules; st.modules = null; render(); PJ.toast('Moduły jak w szablonie ' + tpl().label, { icon: 'refresh', undo: function () { st.modules = before; render(); } }); }
    else if (a === 'mx-reset') { var mx = st.matrix; st.matrix = {}; render(); PJ.toast('Macierz jak w szablonie ' + tpl().label, { icon: 'refresh', undo: function () { st.matrix = mx; render(); } }); }
    else if (a === 'who') { st.showAccess = !st.showAccess; render(); }
    else if (a === 'deal-off') { var d = st.deal; st.deal = null; render(); PJ.toast('Odłączono od szansy; pola zostały', { icon: 'trending-up', undo: function () { st.deal = d; render(); } }); }
    else if (a === 'again') { st = fresh(); render(); }
    else if (a === 'child') { var pid = st.done, made = D.project(pid); st = fresh(made.template === 'klient' ? 'realizacja' : made.template); st.parent = pid; prefillPM(); render(); }
  }
  // the company of the register joins Kontakty (D.addCompany, every screen finds it); one already there is just picked
  function addCompany() {
    var reg = D.registryLookup(st.coNip);
    if (!reg) return;
    var known = !!reg.inKontakty, c = known ? D.company(reg.inKontakty) : D.addCompany(reg.company);
    st.client = c.id; st.contract = null; st.coNew = false;
    render();
    if (known) { PJ.toast('Firma jest już w Kontaktach: ' + c.name, { icon: 'building', tone: 'info' }); return; }
    PJ.toast('Dodano do Kontaktów: ' + c.name + ' (NIP ' + c.nip + ')', { icon: 'building', undo: function () { if (st.client === c.id) st.client = null; D.removeCompany(c.id); render(); } });
  }
  function chipMenu(n) {
    var v = n.getAttribute('data-p35-pchip').split('|'), fn = v[0], list = roleList(fn), a = list[+v[1]], p = person(a.id);
    PJ.menu(n, [{ header: p.name + ' · ' + slotLabel(fn, st.template) }, { note: 'Obciążenie ' + loadText(p) },
      { label: 'Administrator projektu', icon: 'key', checked: !!a.admin, run: function () { a.admin = !a.admin; render(); } },
      { label: a.until ? 'Wygasa ' + F.date(a.until) + '…' : 'Data wygaśnięcia…', icon: 'clock', run: function () { expiryWindow(a, 'until', p.name); } },
      { label: 'Profil osoby', icon: 'user', run: function () { PJ.showEntity('person:' + p.id); } },
      { sep: true }, { label: 'Usuń z funkcji', icon: 'x', danger: true, run: function () { var i = list.indexOf(a); list.splice(i, 1); render(); PJ.toast('Usunięto: ' + p.name + ' (' + slotLabel(fn, st.template) + ')', { icon: 'x', undo: function () { list.splice(i, 0, a); render(); } }); } }]);
  }
  // one window for every expiry: a function of a person (until) and a share of a person or group (expires)
  function expiryWindow(obj, field, name) {
    var old = obj[field] || '';
    var w = PJ.window({ title: 'Dostęp czasowy: ' + name, icon: 'clock', size: 'sm',
      body: '<div class="pj-form"><label for="p35-until">Wygasa</label><input class="input" type="date" id="p35-until" value="' + esc(old) + '" min="' + TODAY + '"><span class="pj-form-hint">Puste = bezterminowo. Po tej dacie dostęp i funkcja wygasają same (konta czasowe, podwykonawcy).</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-p35-until-clear>Bezterminowo</button><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p35-until-save>Zapisz</button>',
      onOpen: function (bd) {
        function done(v) { obj[field] = v; w.close(); render(); PJ.toast(name + ': ' + (v ? 'wygasa ' + F.date(v) : 'bezterminowo'), { icon: 'clock', undo: function () { obj[field] = old; render(); } }); }
        bd.querySelector('[data-p35-until-save]').addEventListener('click', function () { done(bd.querySelector('#p35-until').value); });
        bd.querySelector('[data-p35-until-clear]').addEventListener('click', function () { done(''); });
        var inp = bd.querySelector('#p35-until'); inp.focus({ preventScroll: true });
      } });
  }
  function cellMenu(n) {
    var v = n.getAttribute('data-p35-cell').split('|'), fn = v[0], mod = v[1], c = cell(fn, mod), b = baseCell(fn, mod), fin = mod === 'finanse' && D.financeFunctions.indexOf(fn) < 0;
    PJ.menu(n, [{ header: fn + ' · ' + MOD[mod].label }].concat(MATRIX_LV.map(function (l) {
      return { label: l[0] + ' · ' + l[1], end: l[0] === b.lv ? 'szablon' : l[2], checked: c.lv === l[0], disabled: fin && l[0] !== '-' ? 'Marżę i kalkulację widzą tylko funkcje z dostępem do finansów (' + D.financeFunctions.join(', ') + ')' : null, run: function () {
        var m = st.matrix[fn] || (st.matrix[fn] = {}), old = m[mod];
        if (l[0] === b.lv) delete m[mod]; else m[mod] = l[0];
        render();
        PJ.toast(fn + ' · ' + MOD[mod].label + ': ' + l[1].toLowerCase() + (l[0] === b.lv ? ' (jak w szablonie)' : ''), { icon: 'key', undo: function () { if (old === undefined) delete m[mod]; else m[mod] = old; render(); } });
      } };
    })));
  }
  host.addEventListener('input', function (e) {
    var t = e.target, k = t.getAttribute('data-p35-in');
    if (k === 'name') { st.name = t.value; if (!st.keyTouched) { st.key = keyFrom(t.value); var ki = host.querySelector('[data-p35-in="key"]'); if (ki) { ki.value = st.key; ki.placeholder = st.key || 'np. ABC'; } } light(); }
    else if (k === 'key') { var pos = t.selectionStart; t.value = t.value.toUpperCase().replace(/[^A-Z0-9]/g, ''); t.setSelectionRange(pos, pos); st.key = t.value; st.keyTouched = !!t.value; light(); }
    else if (k === 'about') { st.about = t.value; save(); }
    else if (k === 'coq' || k === 'nip') {
      if (k === 'coq') st.coQuery = t.value; else st.coNip = t.value;
      var hc = q('co'); hc.innerHTML = companyHtml(); focusField(k); save();
    }
  });
  host.addEventListener('change', function (e) {
    var t = e.target;
    if (t.getAttribute('data-p35-in') === 'parent') {
      st.parent = t.value; st.inh = {};
      st.inherit = { people: true, access: true, modules: false, client: true, types: true };
      render(); return;
    }
  });

  // ----- keys: Enter = Dalej, Esc asks whether to discard the draft -----
  function discardAsk() {
    var w = PJ.window({ title: 'Porzucić szkic?', icon: 'trash', size: 'sm',
      body: '<p class="p35-confirm">Szkic „' + esc(st.name.trim() || 'Bez nazwy') + '” (' + esc(tpl().label) + ', krok ' + st.step + ' z 5) zniknie z tej przeglądarki. Zaraz po porzuceniu możesz go jeszcze przywrócić z komunikatu.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Wróć do kreatora</button><button class="btn btn-danger" type="button" data-p35-discard autofocus>' + icon('trash') + 'Porzuć szkic</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p35-discard]').addEventListener('click', function () {
          var snap = JSON.parse(JSON.stringify(st));
          w.close();
          PJ.ui.set('draft', null);
          st = fresh(); render();
          PJ.toast('Szkic porzucony', { icon: 'trash', undo: function () { st = restore(snap); render(); } });
        });
      } });
  }
  doc.addEventListener('keydown', function (e) {
    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
    var t = e.target, inLayer = t.closest && t.closest('.pj-layer, .tf-menu, .pj-palette, .pj-pop, .window-backdrop');
    if (doc.querySelector('.window-backdrop:not([hidden])') || doc.querySelector('.pj-layer .tf-menu, .pj-pop, .pj-pal-backdrop')) return;
    if (e.key === 'Escape') {
      if (t.matches && t.matches('[data-p35-in="coq"]') && t.value) { t.value = ''; st.coQuery = ''; q('co').innerHTML = companyHtml(); focusField('coq'); e.preventDefault(); return; }
      if (st.done) return;
      e.preventDefault(); discardAsk(); return;
    }
    if (e.key !== 'Enter' || e.shiftKey || inLayer) return;
    if (t.matches && t.matches('textarea, select, a, input[type="date"]')) return;
    if (t.matches && t.matches('[data-p35-in="coq"]')) { e.preventDefault(); var first = host.querySelector('[data-p35-co]'); if (first) first.click(); return; }
    if (t.matches && t.matches('[data-p35-in="nip"]')) { e.preventDefault(); var add = host.querySelector('[data-p35-act="co-add"]'); if (add) add.click(); return; }
    if (t.matches && t.matches('[data-tpl-pick]')) { e.preventDefault(); st.template = t.getAttribute('data-tpl-pick'); go(2); return; }
    if (t.matches && t.matches('button, [role="button"]') && t !== nextBtn) return;
    e.preventDefault();
    next();
  });

  // =============================================================================
  // Scenes and parameters
  // =============================================================================
  function applyDeal(id) {
    var d = D.deal(id);
    if (!d) return;
    var co = String(d.company).replace(/^company:/, '');
    st.deal = d.id;
    // a won deal starts a realisation; it goes under the client's project when the client has one
    st.template = 'realizacja';
    st.parent = '';
    st.inherit = { people: true, access: true, modules: false, client: true, types: true };
    st.client = co; var ks = contractsOf(co), own = ks.filter(function (k) { return k.commercial && k.commercial.deal === 'deal:' + d.id; })[0];
    st.contract = own ? own.id : ks.length ? ks[0].id : null;
    // "Szpital - moduł BMS 2027" -> "Realizacja - moduł BMS 2027"
    var rest = d.title.split(' - ').slice(1).join(' - ');
    st.name = 'Realizacja - ' + (rest || d.title);
    st.key = keyFrom(st.name); st.keyTouched = false;
    st.about = 'Z szansy „' + d.title + '” (' + F.int(d.value) + ' zł).';
    st.roles = {}; st.shares = []; st.modules = null; st.matrix = {}; st.inh = {};
    syncClientParent();
    d.team.forEach(function (x) {
      var fn = x[1].replace(/\s*\(.*\)$/, '');
      // the salesperson stays in Sprzedaż; under a client project they keep reading, narrowed to read
      if (fn === 'Handlowiec') { if (st.parent) st.inh['person:' + x[0]] = 'read'; return; }
      roleList(fn).push({ id: x[0], until: '', admin: fn === 'PM' });
    });
    st.step = 2; st.seen = [1, 2];
  }
  function scene(name) {
    st = fresh();
    if (name === 'podsumowanie' || name === 'brak-rol') {
      st.template = 'realizacja';
      if (name === 'brak-rol') {
        st.name = 'Realizacja - moduł parkingowy 2027'; st.about = 'Wdrożenie systemu parkingowego zintegrowanego z BMS.';
        st.client = 'szpital';
      } else {
        st.name = 'Realizacja - serwerownia C'; st.about = 'Rozbudowa DCIM o serwerownię C w 2027 r.: wdrożenie według zaakceptowanej oferty.';
        st.client = 'energetyka'; syncClientParent();
        roleList('PM').push({ id: 'ak', until: '', admin: true });
        roleList('Developer').push({ id: 'pz', until: '', admin: false });
        st.units = [{ ref: 'realizacja', level: 'collab', withChildren: false }];
      }
      st.key = keyFrom(st.name);
      st.step = name === 'podsumowanie' ? 5 : 3; st.seen = name === 'podsumowanie' ? [1, 2, 3, 4, 5] : [1, 2, 3];
      st.showAccess = name === 'podsumowanie';
    } else if (name === 'realizacja') {
      st.template = 'realizacja'; st.parent = 'en';
      st.name = 'Realizacja - etap 2 DCIM'; st.key = keyFrom(st.name); st.about = 'Drugi etap wdrożenia: serwerownia C i integracja z SDP v2.';
      roleList('Developer').push({ id: 'pz', until: '', admin: false });
      roleList('DevOps').push({ id: 'jw', until: '', admin: false });
      st.step = 3; st.seen = [1, 2, 3];
    } else if (name === 'rnd') {
      st.template = 'rnd';
      st.name = 'Asystent konfiguracji BMS'; st.key = keyFrom(st.name); st.about = 'Badanie: model lokalny podpowiada mapowanie punktów BACnet i Modbus przy wdrożeniu.';
      roleList('PM').push({ id: 'pz', until: '', admin: true });
      roleList('Developer').push({ id: 'ps', until: '', admin: false });
      roleList('Designer').push({ id: 'tl', until: '2027-03-31', admin: false });
      st.units = [{ ref: 'rozwoj', level: 'collab', withChildren: true }];
      st.agents = [{ ref: 'ag-dev', fn: 'Drobne poprawki' }];
      st.matrix = { 'Designer': { roadmapa: 'W' } };
      st.step = 4; st.seen = [1, 2, 3, 4];
    }
  }
  var draft = PJ.ui.get('draft', null);
  if (params.has('szansa') && D.deal(params.get('szansa'))) applyDeal(params.get('szansa'));
  else if (params.has('rodzic') && D.project(params.get('rodzic'))) {
    var par = D.project(params.get('rodzic'));
    st = fresh(params.get('szablon') && TPL[params.get('szablon')] ? params.get('szablon') : par.template === 'klient' ? 'realizacja' : par.template);
    st.parent = par.id; prefillPM();
  } else if (params.has('szablon') && TPL[params.get('szablon')]) { st = fresh(params.get('szablon')); prefillPM(); st.step = 2; st.seen = [1, 2]; }
  else if (params.has('scene') || !draft) scene(sc.scene);
  else {
    st = restore(draft);
    PJ.toast('Przywrócono szkic „' + (st.name.trim() || 'Bez nazwy') + '” (krok ' + st.step + ' z 5)', { icon: 'history', tone: 'info', action: { label: 'Zacznij od nowa', run: function () { st = fresh(); render(); } } });
  }
  if (explicit && draft && draft.name && !params.has('scene')) PJ.toast('Masz zapisany szkic „' + draft.name + '”', { icon: 'history', tone: 'info', action: { label: 'Przywróć szkic', run: function () { st = restore(draft); render(); } } });
  PJ.setHomeTab({ title: 'Nowy projekt', icon: 'plus' });
  render();
  if (st.step === 2 && !st.name) focusField('name');
})();
