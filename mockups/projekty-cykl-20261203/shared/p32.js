// ===== File: p32.js - P32 Aktywności: timeline of a client project with its subprojects (e-mails, meetings, calls, notes, planned steps), filters by client person and subproject, quick entry =====
// Activities belong to the core service Aktywności (D.activities); a ticket taken in by e-mail or phone is an activity too (założenia 7.1,
// SPEC-fala2 §13 P15 "nowe"): such intake activities are in D.activities (intake: true, who = the reporter). New entries, state changes and deletions are local and confirmed by a toast with "Cofnij".
// Scenes: domyslna (Realizacja WD) | osoba (A. Pawlak, Utrzymanie EC) | zgloszenia (e-mails, incl. tickets, EC) | wpis (quick entry) | kroki
// (planned steps, panel of the renewal meeting). Deep links: ?projekt=<id>, ?aktywnosc=<id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();

  var pid = PJ.project().id;
  if (['osoba', 'zgloszenia'].indexOf(sc.scene) >= 0) pid = 'ec';
  else if (['wpis', 'kroki'].indexOf(sc.scene) >= 0) pid = 'wd';
  PJ.setProject(pid);

  var bar = doc.querySelector('[data-p32="toolbar"]'), body = doc.querySelector('[data-p32="body"]');

  // =============================================================================
  // Model
  // =============================================================================
  var TYPES = [['note', 'Notatka', 'note'], ['call', 'Telefon', 'phone'], ['meeting', 'Spotkanie', 'users'], ['email', 'E-mail', 'mail'], ['task', 'Zaplanowany krok', 'check-square']];
  var TYPE = {};
  TYPES.forEach(function (t) { TYPE[t[0]] = { label: t[1], icon: t[2] }; });
  var STATES = [['wykonana', 'wykonana', 'ok'], ['zaplanowana', 'zaplanowana', 'info'], ['pominieta', 'pominięta', 'muted']];
  var STATE = {};
  STATES.forEach(function (s) { STATE[s[0]] = { label: s[1], tone: s[2] }; });
  var TODAY = D.NOW.slice(0, 10);
  var added = [];        // quick entries of this session
  var patch = {};        // id -> {state, at, note, why, removed}
  var activeId = null, query = '', composeType = 'note', flashId = null;

  function project() { return PJ.project(); }
  function family() { return D.familyOf(project().id); }
  function hasModule(p) { return p.modules.indexOf('aktywnosci') >= 0; }
  function toast(t, o) { return PJ.toast(t, o); }
  // intake activities of tickets taken in by e-mail or phone are in PJ_DATA.activities (intake: true)
  function isIntake(a) { if (a.intake) return true; if (!a.ref || a.ref.indexOf('ticket:') !== 0) return false; var t = D.ticket(a.ref.slice(7)); return !!t && t.reported === a.at; }
  function shown(a) { var p = patch[a.id]; if (!p) return a; var o = {}; for (var k in a) o[k] = a[k]; for (var j in p) o[j] = p[j]; return o; }
  function all() {
    var ids = family();
    return D.activitiesOf(project().id, true).concat(added.filter(function (a) { return ids.indexOf(a.project) >= 0; })).map(shown).filter(function (a) { return !a.removed; });
  }
  function byId(id) { return all().filter(function (a) { return a.id === id; })[0] || null; }
  function company() { var p = project(); return p.client ? D.company(p.client) : null; }
  function persons() { var c = company(); return c ? c.persons.map(function (id) { return D.person(id); }) : []; }
  function roleOf(personRef) {
    var c = company();
    if (!c) return '';
    var ct = D.contract(c.contract), r = ct ? ct.service.contacts.filter(function (x) { return x.person === personRef; })[0] : null;
    return r ? 'kontakt ' + r.role : '';
  }
  function whoName(a) { if (!a.who) return null; var p = D.entity(a.who); return p ? p.name : null; }

  // =============================================================================
  // Toolbar: filter chips (person, subproject pinned; kind and state under "+ Filtr"), search, the primary action
  // =============================================================================
  var chips = null;
  function defs() {
    var list = all(), p = project(), ids = family();
    function count(fn) { return list.filter(fn).length; }
    var d = [];
    if (persons().length) d.push({ key: 'osoba', label: 'Osoba klienta', icon: 'contact', pinned: true, options: persons().map(function (x) { return { v: x.id, label: x.name, count: count(function (a) { return a.who === 'person:' + x.id; }) }; }) });
    if (ids.length > 1) d.push({ key: 'projekt', label: 'Podprojekt', icon: 'folder', pinned: true, options: ids.map(function (id) { var pp = D.project(id); return { v: id, label: (pp.key ? pp.key + ' · ' : '') + (id === p.id ? pp.name + ' (wspólne)' : pp.name), count: count(function (a) { return a.project === id; }) }; }) });
    d.push({ key: 'rodzaj', label: 'Rodzaj', icon: 'activity', pinned: !persons().length, options: TYPES.map(function (t) { return { v: t[0], label: t[1], count: count(function (a) { return a.type === t[0]; }) }; }).concat([{ v: 'zgloszenia', label: 'Zgłoszenia z e-maila i telefonu', count: count(isIntake) }]) });
    d.push({ key: 'stan', label: 'Stan', icon: 'check-circle', options: STATES.map(function (s) { return { v: s[0], label: s[1], count: count(function (a) { return a.state === s[0]; }) }; }) });
    return d;
  }
  function toolbar() {
    var p = project();
    if (!hasModule(p)) { bar.innerHTML = '<span class="pj-toolbar-title">Aktywności</span><span class="pj-toolbar-meta">moduł wyłączony w projekcie ' + esc(p.name) + '</span>'; return; }
    bar.innerHTML = '<div class="pj-fchips p32-chips" data-p32="chips" aria-label="Filtry"></div>' +
      '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p32-search placeholder="Szukaj w aktywnościach" aria-label="Szukaj w aktywnościach" autocomplete="off" spellcheck="false"></label>' +
      '<span class="pj-toolbar-spacer"></span><button class="btn btn-primary" type="button" data-p32-add>' + icon('plus') + '<span class="pj-btn-text">Dodaj aktywność</span></button>';
    chips = PJ.filterChips(bar.querySelector('[data-p32="chips"]'), { name: 'aktywnosci-' + p.id, defs: defs(), onChange: function () { renderList(); } });
  }
  function filters() { return chips ? chips.values() : {}; }
  function visible() {
    var f = filters(), q = PJ.fold(query);
    return all().filter(function (a) {
      if (f.osoba && a.who !== 'person:' + f.osoba) return false;
      if (f.projekt && a.project !== f.projekt) return false;
      if (f.rodzaj === 'zgloszenia' && !isIntake(a)) return false;
      if (f.rodzaj && f.rodzaj !== 'zgloszenia' && a.type !== f.rodzaj) return false;
      if (f.stan && a.state !== f.stan) return false;
      if (q && PJ.fold(a.title + ' ' + (a.note || '') + ' ' + (whoName(a) || '') + ' ' + (a.ref || '')).indexOf(q) < 0) return false;
      return true;
    });
  }

  // =============================================================================
  // Body: quick entry and the timeline grouped by day; planned steps on top
  // =============================================================================
  function render() {
    var p = project();
    toolbar();
    if (!hasModule(p)) {
      body.innerHTML = '<div class="pj-empty">' + icon('activity') + '<b>Moduł Aktywności jest wyłączony</b><span>Projekt ' + esc(p.fullName) + ' nie pokazuje osi aktywności. Aktywności są usługą platformy: włączenie modułu nic nie kopiuje.</span><div class="pj-actions"><a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>';
      return;
    }
    body.innerHTML = '<div class="p32-wrap"><div class="p32-compose" data-p32="compose">' + composeHtml() + '</div><div class="p32-scroll" data-p32="list"></div></div>';
    renderList();
  }
  var TYPE_HINT = {
    note: ['Notatka', 'Ustalenie lub uwaga, np. „Klient prosi o dostęp do bazy od 04.12”'],
    call: ['Telefon', 'Z kim i o czym, np. „Rozmowa z T. Grabowskim: dostęp do bazy od 04.12”'],
    meeting: ['Spotkanie', 'Temat i ustalenia, np. „Przegląd wdrożenia: akceptacja etapu 2”'],
    email: ['E-mail wychodzący', 'Temat wiadomości, np. „Potwierdzenie terminu odbioru”'],
    task: ['Zaplanowany krok', 'Co zaplanować, np. „Telefon: potwierdzić dostęp do bazy”']
  };
  // Polish date and time typed as dd.mm[.rrrr] gg:mm (the year defaults to 2026, like the dates shown) (a native datetime field follows the browser's locale, not ours); null when it is not one
  function parseWhen(t) {
    var m = /^\s*(\d{1,2})\.(\d{1,2})(?:\.(\d{4}))?(?:\s+(\d{1,2}):(\d{2}))?\s*$/.exec(t);
    if (!m || +m[1] > 31 || +m[2] > 12 || +m[4] > 23 || +m[5] > 59) return null;
    return (m[3] || '2026') + '-' + ('0' + m[2]).slice(-2) + '-' + ('0' + m[1]).slice(-2) + 'T' + ('0' + (m[4] || 10)).slice(-2) + ':' + (m[5] || '00');
  }
  function composeHtml() {
    var ids = family(), ppl = persons(), planned = composeType === 'task';
    return '<div class="segmented p32-types" role="group" aria-label="Rodzaj aktywności">' + TYPES.map(function (t) { return '<button type="button" data-p32-type="' + t[0] + '"' + (composeType === t[0] ? ' class="active"' : '') + ' data-tip="' + t[1] + '" aria-label="' + t[1] + '">' + icon(t[2]) + '</button>'; }).join('') + '</div>' +
      '<span class="p32-typename">' + esc(TYPE_HINT[composeType][0]) + '</span><input class="input p32-what" data-p32-what placeholder="' + esc(TYPE_HINT[composeType][1]) + '" aria-label="Treść aktywności: ' + esc(TYPE_HINT[composeType][0]) + '">' +
      (ppl.length ? '<select class="select p32-sel" data-p32-who aria-label="Osoba klienta"><option value="">bez osoby</option>' + ppl.map(function (x) { return '<option value="' + x.id + '">' + esc(x.name) + '</option>'; }).join('') + '</select>' : '') +
      (ids.length > 1 ? '<select class="select p32-sel" data-p32-proj aria-label="Podprojekt">' + ids.map(function (id) { var pp = D.project(id); return '<option value="' + id + '">' + esc(pp.key || pp.name) + '</option>'; }).join('') + '</select>' : '') +
      '<input class="input p32-when" data-p32-when value="' + F.dt(planned ? '2026-12-04T10:00' : D.NOW) + '" placeholder="dd.mm gg:mm" aria-label="Kiedy (dd.mm gg:mm)">' +
      '<button class="btn btn-sm" type="button" data-p32-save>' + icon('enter') + 'Zapisz</button>';
  }
  function dayLabel(iso) {
    var d = iso.slice(0, 10), dt = new Date(d + 'T12:00:00Z'), wd = ['niedziela', 'poniedziałek', 'wtorek', 'środa', 'czwartek', 'piątek', 'sobota'][dt.getUTCDay()];
    var diff = Math.round((D.time.toMin(d) - D.time.toMin(TODAY)) / 1440);
    return (diff === 0 ? 'Dziś' : diff === -1 ? 'Wczoraj' : diff === 1 ? 'Jutro' : wd.charAt(0).toUpperCase() + wd.slice(1)) + ' · ' + F.date(d);
  }
  function renderList() {
    var host = body.querySelector('[data-p32="list"]');
    if (!host) return;
    var list = visible(), planned = list.filter(function (a) { return a.state === 'zaplanowana'; }).sort(function (a, b) { return a.at < b.at ? -1 : 1; });
    var past = list.filter(function (a) { return a.state !== 'zaplanowana'; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; });
    var out = '';
    if (planned.length) out += '<section class="p32-group is-planned"><h4>' + icon('calendar') + 'Zaplanowane<span class="n">' + planned.length + '</span></h4>' + planned.map(itemHtml).join('') + '</section>';
    var day = null;
    past.forEach(function (a) {
      var d = a.at.slice(0, 10);
      if (d !== day) { if (day) out += '</section>'; day = d; out += '<section class="p32-group"><h4>' + esc(dayLabel(d)) + '</h4>'; }
      out += itemHtml(a);
    });
    if (day) out += '</section>';
    var total = all().length;
    host.innerHTML = list.length ? '<div class="p32-timeline">' + out + '</div><div class="pj-muted p32-foot">' + list.length + ' z ' + total + ' ' + PJ.plural(total, 'aktywności', 'aktywności', 'aktywności') + ' · usługa Aktywności; ta sama oś jest w karcie firmy (Kontakty) i w szansach (Sprzedaż)</div>'
      : '<div class="pj-empty">' + icon('activity') + '<b>' + (total ? 'Nic nie pasuje do filtrów' : 'Brak aktywności w projekcie') + '</b><span>' + (total ? 'Zmień filtr albo wyczyść wyszukiwanie.' : 'Pierwszy wpis dodasz polem nad osią.') + '</span>' + (total ? '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p32-clear>' + icon('x') + 'Wyczyść filtry</button></div>' : '') + '</div>';
    PJ.hydrate(host);
    if (flashId) { var f = host.querySelector('[data-p32-item="' + flashId + '"]'); if (f) { f.classList.add('is-flash'); f.scrollIntoView({ block: 'nearest' }); } flashId = null; }
  }
  function refLink(ref) {
    var info = PJ.entityInfo(ref);
    if (!info) return '';
    var key = info.kind === 'ticket' ? info.key : info.kind === 'offer' ? 'oferta ' + info.key : info.title;
    return '<button class="pj-link p32-ref" type="button" data-open-tab="' + esc(ref) + '" data-peek="' + esc(ref) + '">' + icon(info.icon) + esc(key) + '</button>';
  }
  function itemHtml(a) {
    var t = TYPE[a.type] || { label: a.type, icon: 'activity' }, pp = D.project(a.project), who = whoName(a), role = a.who ? roleOf(a.who) : '';
    var time = a.at.indexOf('T') > 0 ? a.at.split('T')[1] : '';
    var meta = [];
    meta.push('<span class="p32-kind">' + esc(t.label) + (a.dir === 'in' ? ' przychodzący' : a.dir === 'out' ? ' wychodzący' : '') + '</span>');
    if (who) meta.push('<span class="p32-person" data-peek="' + esc(a.who) + '">' + esc(who) + (role ? ' <span class="pj-muted">· ' + esc(role) + '</span>' : '') + '</span>');
    else if (a.intake && !a.who) meta.push('<span class="pj-muted">' + (a.type === 'email' ? 'nadawca z wiadomości' : 'rozmówca') + ': ' + esc(D.company(a.company).short) + '</span>');
    if (a.by) meta.push('<span class="p32-by">' + PJ.avatar(a.by, { size: 'sm' }) + '</span>');
    var planned = a.state === 'zaplanowana';
    return '<article class="p32-item' + (activeId === a.id ? ' is-active' : '') + (planned ? ' is-planned' : '') + (a.state === 'pominieta' ? ' is-skipped' : '') + '" data-p32-item="' + a.id + '" tabindex="0">' +
      '<span class="p32-time">' + (planned ? F.date(a.at) + '<br>' : '') + esc(time) + '</span><span class="p32-dot" data-type="' + a.type + '">' + icon(t.icon) + '</span>' +
      '<div class="p32-body"><div class="p32-title"><span>' + esc(a.title) + '</span>' + (isIntake(a) ? '<span class="st info" data-tip="Zgłoszenie klienta zarejestrowane z tej wiadomości">' + icon('briefcase') + 'zgłoszenie z ' + (a.type === 'email' ? 'e-maila' : 'telefonu') + '</span>' : '') + '</div>' +
      '<div class="p32-meta">' + meta.join('<span class="pj-sep-dot"></span>') + '</div>' +
      (a.note ? '<div class="p32-note">' + esc(a.note) + '</div>' : '') + (a.why ? '<div class="p32-note">pominięta: ' + esc(a.why) + '</div>' : '') +
      '<div class="p32-foot-row">' + (pp.key ? '<span class="p32-proj" data-tip="' + esc(pp.fullName) + '">' + esc(pp.key) + '</span>' : '') + (a.ref ? refLink(a.ref) : '') + '<span class="pj-spacer"></span>' +
      (planned ? '<button class="btn btn-ghost btn-sm" type="button" data-p32-done="' + a.id + '">' + icon('check') + 'Wykonana</button><button class="btn btn-ghost btn-sm" type="button" data-p32-skip="' + a.id + '">' + icon('minus-circle') + 'Pomiń</button>' : PJ.st(STATE[a.state].tone, STATE[a.state].label)) +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p32-act" data-ref="' + a.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div></div></article>';
  }

  // =============================================================================
  // Context panel and tab page of an activity
  // =============================================================================
  function detailHtml(a) {
    var t = TYPE[a.type], pp = D.project(a.project), who = whoName(a);
    var out = '<dl class="pj-props"><dt>Rodzaj</dt><dd>' + icon(t.icon, 'icon-sm') + ' ' + esc(t.label) + (a.dir ? ' · ' + (a.dir === 'in' ? 'przychodzący' : 'wychodzący') : '') + '</dd>' +
      '<dt>Kiedy</dt><dd>' + F.dt(a.at) + '</dd><dt>Stan</dt><dd>' + PJ.st(STATE[a.state].tone, STATE[a.state].label) + '</dd>' +
      '<dt>Osoba klienta</dt><dd>' + (who ? '<span class="pj-link" data-peek="' + esc(a.who) + '" tabindex="0">' + esc(who) + '</span>' + (roleOf(a.who) ? '<span class="pj-muted">' + esc(roleOf(a.who)) + '</span>' : '') : '<span class="pj-muted">' + (a.derived ? 'z wiadomości: ' + esc(D.company(a.company).name) : 'bez osoby') + '</span>') + '</dd>' +
      (a.by ? '<dt>Prowadzi</dt><dd>' + PJ.who(a.by) + '</dd>' : '') + '<dt>Projekt</dt><dd>' + esc(pp.fullName) + '</dd>' + (a.note ? '<dt>Notatka</dt><dd>' + esc(a.note) + '</dd>' : '') + (a.why ? '<dt>Powód pominięcia</dt><dd>' + esc(a.why) + '</dd>' : '') + '</dl>';
    if (isIntake(a)) out += '<div class="pj-box"><div class="pj-box-title">' + icon('briefcase') + 'Zgłoszenie przyjęte ' + (a.type === 'email' ? 'e-mailem' : 'telefonicznie') + '</div><div class="pj-box-text">Koordynator zarejestrował zgłoszenie z tej wiadomości; aktywność jest dowodem przyjęcia dla zegara SLA i nie da się jej usunąć.</div></div>';
    if (a.ref) out += '<section><div class="pj-sec-title">' + icon('link') + 'Dotyczy</div>' + (PJ.rowHtml(a.ref) || '') + '</section>';
    if (a.state === 'zaplanowana') out += '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p32-done="' + a.id + '">' + icon('check') + 'Oznacz jako wykonaną</button><button class="btn btn-sm" type="button" data-p32-move="' + a.id + '">' + icon('calendar') + 'Przełóż</button><button class="btn btn-sm" type="button" data-p32-skip="' + a.id + '">' + icon('minus-circle') + 'Pomiń</button></div>';
    else if (a.type === 'email' && a.dir === 'in') out += '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p32-reply="' + a.id + '">' + icon('mail') + 'Odpowiedz</button><button class="btn btn-sm" type="button" data-p32-followup="' + a.id + '">' + icon('calendar') + 'Zaplanuj krok</button></div>';
    else out += '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p32-followup="' + a.id + '">' + icon('calendar') + 'Zaplanuj następny krok</button></div>';
    return out;
  }
  function ctxView(a) {
    var t = TYPE[a.type];
    return { type: 'Aktywność · ' + t.label.toLowerCase(), icon: t.icon, title: a.title, sub: PJ.st(STATE[a.state].tone, STATE[a.state].label) + '<span>' + F.dt(a.at) + '</span>',
      openTab: { id: 'act:' + a.id, icon: t.icon, title: a.title }, menu: function () { return actMenu(a.id); },
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () { return detailHtml(a); } }] };
  }
  function openAct(id) {
    var a = byId(id);
    if (!a) return;
    activeId = id;
    body.querySelectorAll('.p32-item').forEach(function (x) { x.classList.toggle('is-active', x.getAttribute('data-p32-item') === id); });
    PJ.ctx(ctxView(a));
  }
  function refreshCtx() { if (!activeId) return; var a = byId(activeId); if (a) PJ.ctx(ctxView(a), { open: false }); else { activeId = null; PJ.ctx(null); } }
  PJ.tabRenderer('act:', function (host, tab) {
    var a = byId(String(tab.id).slice(4)), t = a ? TYPE[a.type] : null;
    host.innerHTML = a ? '<div class="pj-page-inner"><div class="pj-page-kicker">' + icon(t.icon) + '<span>Aktywność · ' + esc(t.label.toLowerCase()) + '</span></div><div class="pj-page-head"><h1 style="flex:1">' + esc(a.title) + '</h1><button class="pj-icon-btn" type="button" data-menu="p32-act" data-ref="' + a.id + '" aria-label="Więcej" data-tip="Więcej">' + icon('more') + '</button></div><div class="p32-page">' + detailHtml(a) + '</div></div>'
      : '<div class="pj-page-inner"><div class="pj-empty">' + icon('activity') + '<b>Aktywność niedostępna</b><span>Wpis został usunięty albo należy do innego projektu.</span></div></div>';
    PJ.hydrate(host);
  });

  // =============================================================================
  // Actions: quick entry, done, skip, move, delete (shared impact window), reply
  // =============================================================================
  function setPatch(id, p) { var prev = patch[id] ? JSON.parse(JSON.stringify(patch[id])) : null, cur = patch[id] = patch[id] || {}; for (var k in p) cur[k] = p[k]; return prev; }
  function undoPatch(id, prev) { return function () { if (prev) patch[id] = prev; else delete patch[id]; renderList(); refreshCtx(); }; }
  function save() {
    var c = body.querySelector('[data-p32="compose"]'), what = c.querySelector('[data-p32-what]').value.trim();
    if (!what) { c.querySelector('[data-p32-what]').focus(); toast('Wpisz, co się wydarzyło albo co zaplanować', { tone: 'info' }); return; }
    var who = c.querySelector('[data-p32-who]'), proj = c.querySelector('[data-p32-proj]'), when = parseWhen(c.querySelector('[data-p32-when]').value);
    if (!when) { c.querySelector('[data-p32-when]').focus(); toast('Wpisz termin jako dd.mm gg:mm, np. 04.12 10:00', { tone: 'info' }); return; }
    var a = { id: 'nowa-' + (added.length + 1), kind: 'activity', type: composeType, project: proj ? proj.value : project().id, company: company() ? company().ref : null, at: when.slice(0, 16), who: who && who.value ? 'person:' + who.value : null, by: D.me, title: what,
      dir: composeType === 'email' ? 'out' : null, state: when.slice(0, 16) > D.NOW ? 'zaplanowana' : 'wykonana' };
    added.push(a);
    flashId = a.id;
    c.querySelector('[data-p32-what]').value = '';
    if (chips) { var f = chips.values(); if ((f.osoba && a.who !== 'person:' + f.osoba) || (f.projekt && a.project !== f.projekt) || f.rodzaj || f.stan) chips.clear(); }
    renderList();
    toast((a.state === 'zaplanowana' ? 'Zaplanowano: ' : 'Zapisano: ') + what + ' · ' + F.dt(a.at), { undo: function () { added.splice(added.indexOf(a), 1); if (activeId === a.id) { activeId = null; PJ.ctx(null); } renderList(); } });
  }
  function done(id) { var a = byId(id), prev = setPatch(id, { state: 'wykonana' }); renderList(); refreshCtx(); toast('Wykonana: ' + a.title, { undo: undoPatch(id, prev) }); }
  function skipWindow(id) {
    var a = byId(id);
    var w = PJ.window({ title: 'Pomiń zaplanowany krok', icon: 'minus-circle', size: 'sm', body: '<p>„' + esc(a.title) + '” zostanie w osi jako pominięty, z powodem.</p><div class="pj-form"><label for="p32-why">Powód</label><input class="input" id="p32-why" value="klient przełożył rozmowę na styczeń" autofocus></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p32-skip-go>' + icon('minus-circle') + 'Pomiń</button>' });
    w.el.querySelector('[data-p32-skip-go]').addEventListener('click', function () { var why = w.el.querySelector('#p32-why').value.trim() || 'bez powodu', prev = setPatch(id, { state: 'pominieta', why: why }); w.close(); renderList(); refreshCtx(); toast('Pominięto: ' + a.title, { undo: undoPatch(id, prev) }); });
  }
  function moveWindow(id) {
    var a = byId(id);
    var w = PJ.window({ title: 'Przełóż zaplanowany krok', icon: 'calendar', size: 'sm', body: '<div class="pj-form"><label for="p32-at">Nowy termin</label><input class="input" id="p32-at" value="' + esc(F.dt(a.at.length > 10 ? a.at : a.at + 'T10:00')) + '" placeholder="dd.mm gg:mm" autofocus></div><p class="p32-hint">Osoba klienta i projekt zostają bez zmian; spotkanie zsynchronizuje się z kalendarzem przez konektor.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p32-move-go>' + icon('check') + 'Przełóż</button>' });
    w.el.querySelector('[data-p32-move-go]').addEventListener('click', function () { var at = parseWhen(w.el.querySelector('#p32-at').value); if (!at) { toast('Wpisz termin jako dd.mm gg:mm', { tone: 'info' }); return; } var prev = setPatch(id, { at: at }); w.close(); renderList(); refreshCtx(); toast('Przełożono na ' + F.dt(at) + ': ' + a.title, { undo: undoPatch(id, prev) }); });
  }
  function followup(id) {
    var a = byId(id);
    composeType = 'task';
    var c = body.querySelector('[data-p32="compose"]');
    c.innerHTML = composeHtml();
    c.querySelector('[data-p32-what]').value = 'Odpowiedź w sprawie: ' + a.title;
    if (a.who && c.querySelector('[data-p32-who]')) c.querySelector('[data-p32-who]').value = a.who.replace('person:', '');
    if (c.querySelector('[data-p32-proj]')) c.querySelector('[data-p32-proj]').value = a.project;
    c.querySelector('[data-p32-what]').focus();
    c.classList.add('is-flash');
    setTimeout(function () { c.classList.remove('is-flash'); }, 900);
  }
  function removeAct(id) {
    var a = byId(id), t = TYPE[a.type];
    if (isIntake(a)) {
      PJ.impactWindow({ title: 'Usunąć aktywność?', icon: t.icon, name: a.title, kicker: t.label + ' · ' + F.dt(a.at), blocks: ['To wiadomość, z której przyjęto zgłoszenie ' + a.ref.slice(7) + '. Jest dowodem przyjęcia dla zegara SLA i raportu SLA dla klienta.'], blockTip: 'Aktywność przyjęcia zgłoszenia jest dowodem SLA', gone: [], stays: [['briefcase', 'Zgłoszenie ' + esc(a.ref.slice(7)) + ' i jego zegary', 'bez zmian']], undo: 'Ukryj z osi przez filtr „Rodzaj”, jeśli przeszkadza.' });
      return;
    }
    PJ.impactWindow({ title: 'Usunąć aktywność?', icon: t.icon, name: a.title, kicker: t.label + ' · ' + F.dt(a.at) + ' · ' + D.project(a.project).fullName,
      gone: [[t.icon, 'Wpis znika z osi projektu, szansy i karty firmy', 'usługa Aktywności jest jedna dla wszystkich aplikacji']].concat(a.type === 'meeting' && a.state === 'zaplanowana' ? [['calendar', 'Spotkanie zniknie z kalendarza uczestników', 'konektor kalendarza wyśle odwołanie']] : []),
      stays: [['audit', 'Wpis w dzienniku audytu', 'kto i kiedy usunął aktywność']].concat(a.ref ? [['link', 'Powiązany obiekt', esc((PJ.entityInfo(a.ref) || { title: a.ref }).title)]] : []),
      undo: 'Do zamknięcia komunikatu można cofnąć bez skutków.', confirm: 'Usuń',
      onConfirm: function () { var prev = setPatch(id, { removed: true }); if (activeId === id) { activeId = null; PJ.ctx(null); } renderList(); toast('Usunięto aktywność: ' + a.title, { icon: 'trash', undo: undoPatch(id, prev) }); } });
  }
  function actMenu(id) {
    var a = byId(id);
    if (!a) return [];
    var planned = a.state === 'zaplanowana';
    return [
      { label: 'Pokaż w panelu', icon: 'panel-right', run: function () { openAct(id); } },
      { label: 'Otwórz w karcie', icon: 'external', run: function () { PJ.openTab({ id: 'act:' + id, icon: TYPE[a.type].icon, title: a.title }); } },
      { sep: true },
      { label: 'Oznacz jako wykonaną', icon: 'check', disabled: planned ? undefined : 'Aktywność nie jest zaplanowana', run: function () { done(id); } },
      { label: 'Przełóż', icon: 'calendar', disabled: planned ? undefined : 'Przełożyć można tylko zaplanowany krok', run: function () { moveWindow(id); } },
      { label: 'Pomiń z powodem', icon: 'minus-circle', disabled: planned ? undefined : 'Pominąć można tylko zaplanowany krok', run: function () { skipWindow(id); } },
      { label: 'Zaplanuj następny krok', icon: 'check-square', run: function () { followup(id); } },
      a.type === 'email' && a.dir === 'in' ? { label: 'Odpowiedz e-mailem', icon: 'mail', run: function () { reply(id); } } : null,
      { sep: true },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href.split('?')[0] + '?projekt=' + project().id + '&aktywnosc=' + id, 'Link do aktywności skopiowany'); } },
      { label: 'Usuń', icon: 'trash', danger: true, run: function () { removeAct(id); } }
    ].filter(Boolean);
  }
  function reply(id) { var a = byId(id); toast('Odpowiedź do ' + (whoName(a) || D.company(a.company).short) + ': okno nowej wiadomości usługi e-mail; wysłana wiadomość zapisze się w tej osi', { icon: 'mail', tone: 'info' }); }
  PJ.registerMenu('p32-act', function (anchor, ref) { return actMenu(ref); });

  // =============================================================================
  // Events
  // =============================================================================
  bar.addEventListener('input', function (e) { if (e.target.matches('[data-p32-search]')) { query = e.target.value.trim(); renderList(); } });
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p32-add]'))) { var w = body.querySelector('[data-p32-what]'); if (w) { w.focus(); body.querySelector('[data-p32="compose"]').classList.add('is-flash'); setTimeout(function () { var c = body.querySelector('[data-p32="compose"]'); if (c) c.classList.remove('is-flash'); }, 900); } return; }
    if ((n = t.closest('[data-p32-type]'))) { var keep = body.querySelector('[data-p32-what]').value; composeType = n.getAttribute('data-p32-type'); var c = body.querySelector('[data-p32="compose"]'); c.innerHTML = composeHtml(); c.querySelector('[data-p32-what]').value = keep; c.querySelector('[data-p32-what]').focus(); return; }
    if ((n = t.closest('[data-p32-save]'))) { save(); return; }
    if ((n = t.closest('[data-p32-done]'))) { done(n.getAttribute('data-p32-done')); return; }
    if ((n = t.closest('[data-p32-skip]'))) { skipWindow(n.getAttribute('data-p32-skip')); return; }
    if ((n = t.closest('[data-p32-move]'))) { moveWindow(n.getAttribute('data-p32-move')); return; }
    if ((n = t.closest('[data-p32-reply]'))) { reply(n.getAttribute('data-p32-reply')); return; }
    if ((n = t.closest('[data-p32-followup]'))) { followup(n.getAttribute('data-p32-followup')); return; }
    if ((n = t.closest('[data-p32-clear]'))) { if (chips) chips.clear(); query = ''; var si = bar.querySelector('[data-p32-search]'); if (si) si.value = ''; renderList(); return; }
    if (t.closest('[data-menu], [data-open-tab], .pj-link, a, button')) return;
    if ((n = t.closest('[data-p32-item]'))) openAct(n.getAttribute('data-p32-item'));
  });
  body.addEventListener('keydown', function (e) {
    if (e.target.matches && e.target.matches('[data-p32-what]') && e.key === 'Enter') { e.preventDefault(); save(); return; }
    var it = e.target.closest && e.target.closest('[data-p32-item]');
    if (it && e.target === it && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); openAct(it.getAttribute('data-p32-item')); }
  });
  PJ.on('ctx', function (v) { if (!v) { activeId = null; body.querySelectorAll('.p32-item.is-active').forEach(function (x) { x.classList.remove('is-active'); }); } });

  // =============================================================================
  // Scenes
  // =============================================================================
  render();
  // an explicit scene wins over the filters stored from an earlier visit
  if (chips && sc.param('scene')) chips.clear();
  if (chips && sc.scene === 'osoba') chips.set('osoba', 'pawlak');
  if (chips && sc.scene === 'zgloszenia') chips.set('rodzaj', 'email');
  if (chips && sc.scene === 'kroki') chips.set('stan', 'zaplanowana');
  if (sc.scene === 'wpis' && hasModule(project())) {
    composeType = 'call';
    var c = body.querySelector('[data-p32="compose"]');
    c.innerHTML = composeHtml();
    c.querySelector('[data-p32-what]').value = 'Telefon z T. Grabowskim: dostęp do bazy źródłowej od 04.12, migracja próbna w piątek';
    if (c.querySelector('[data-p32-who]')) c.querySelector('[data-p32-who]').value = 'grabowski';
    if (c.querySelector('[data-p32-proj]')) c.querySelector('[data-p32-proj]').value = 'wd';
    c.querySelector('[data-p32-what]').focus();
  }
  var deep = sc.param('aktywnosc');
  if (deep && byId(deep)) openAct(deep);
  else if (sc.scene === 'kroki' && byId('a-en-train')) openAct('a-en-train');
  doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === sc.scene); });
})();
