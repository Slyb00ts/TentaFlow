// ===== File: pj.js - shared behaviour of the Projekty mockups (window.PJ): shell, panels, tabs, project switcher, palette, menus, toasts, windows, context panel, table, clocks, procedures =====
// Classic script, no dependencies, works from file://. Load after shared/sprite.js and shared/data.js; screen scripts
// (shared/pXX.js) load after it and use window.PJ. One .pj-shell per page.
//
// PUBLIC SURFACE: window.PJ (full description in SPEC.md, section 8)
//   PJ.D                                   window.PJ_DATA
//   PJ.scene() -> {scene, rola, param(name)}   ?scene= and ?rola= (defaults: body[data-scene-default], body[data-rola-default])
//   PJ.on(name, fn) / PJ.off(name, fn)     events: project, me, tab, ctx, layout, action, filters, palette
//   PJ.toast(text, {undo, tone, icon, duration})            undo: function -> "Cofnij"; tone: ok | info | warn | danger
//   PJ.menu(anchor, items, {align})        items: {label, icon, kbd, hint, danger, disabled: 'reason', checked, run(ev), href,
//                                          items: [...] (submenu), sep: true, header: 'Text', keepOpen}
//   PJ.registerMenu(name, fn(anchor, ref) -> items)        used by [data-menu="name"] (+ data-ref)
//   PJ.window(id | {title, icon, body, foot, size: 'sm'|'lg', onOpen(el)}) -> {el, close}; PJ.closeWindow()
//   PJ.openTab({ref} | {id, icon, title, href}); PJ.closeTab(id); PJ.activateTab(id)
//   PJ.ctx(html | node | null, {title, type, icon, key, sub, ref, tabs: [{id, label, n, render(host) | html}], tab, menu, openTab})
//                                          content opens the panel, null gives its space back; only the user's own open/close is stored
//   PJ.showEntity(ref, {tab, highlight})   the context panel for any entity ('task:NA-231', 'item:d-spec', 'ticket:EC-118', ...)
//   PJ.palette(text)                       Ctrl+K
//   PJ.setProject(id), PJ.project()        the project of the panel; modules are rebuilt from its enabled modules
//   PJ.setHomeTab({title, icon})           title and icon of the screen's own tab, set by a scene (not stored)
//   PJ.openTab({id, icon, title, render(host, tab)}), PJ.tabRenderer('prefix:', fn)   tabs with their own content (restored after reload)
//   PJ.effectsWindow(o), PJ.impactWindow(o), PJ.deleteItemWindow(item, {onConfirm})   the ONE deletion window (gone, stays, undo, locks)
//   PJ.setInboxCount(n)                    unread badge of "Skrzynka" in the TentaFlow sidebar
//   links: an <a href> to another screen inside content opens a new browser tab; panel, sidebar, menus and palette navigate
//   PJ.newItem('task'|'ticket'|'item'|'psirt', {type, client, kind, title})   "+ Nowe" windows with preset fields
//   PJ.setMe(personId), PJ.me()            the signed-in person (sidebar chip)
//   PJ.toggleSide(force), PJ.toggleCtx(force), PJ.toggleNav(force), PJ.resetLayout()
//   PJ.table(host, opts) -> controller     see "Table" below
//   PJ.filterChips(host, opts) -> controller
//   PJ.clock(def | 'ticket:EC-118/resolve', {size: 'sm'|'md'|'lg', label}) -> html
//   PJ.procHtml({proc, step, who, due, note}) -> html; PJ.procDiagram(procId, stepId, {due, deadline, allDone}) -> {el, close, viewer}
//   PJ.diagramView(host, procId, {step, deadline, allDone, onReady}) -> viewer {highlight(step, o), fit(), clear(), focusId(id), markTerms(ids, on),
//                                          find(id), setProc(id, {step, deadline}), proc()}: pan (drag, arrows), zoom (wheel, + / - / 0), Dopasuj, Bieżący krok
//   PJ.procLegendHtml(procId) -> html; PJ.bindProcLegend(host, procId, viewer)   deadline legend (hover lights the events, click focuses)
//   PJ.procHighlight(svgRoot, stepId, {proc, deadline, done})   a viewer's drawing is never scrolled (transform only)
//   PJ.avatar(id, {size}), PJ.who(id), PJ.st(tone, text), PJ.typeBadge(type), PJ.rowHtml(ref, opts), PJ.entityInfo(ref), PJ.icon(name)
//   PJ.bind(root) / PJ.hydrate(root)       data-bind, data-count, data-clock inside a subtree rendered later
//   PJ.ui.get(key, fallback) / PJ.ui.set(key, value)          per-screen state in localStorage pj.ui.<screen>
//   PJ.esc, PJ.fold, PJ.fuzzy, PJ.highlight, PJ.copy(text, label)
//
// MARKUP HOOKS
//   .sidebar (empty)                       rendered: TentaFlow sidebar, active item from .sidebar[data-active] (default projekty)
//   .pj-side (empty)                       rendered: project panel; active item from .pj-shell[data-nav] ('moja-praca', 'mod:dane', 'org:sla', ...)
//   .pj-tabs[data-home-title][data-home-icon][data-tabs="ref,ref"]   rendered tab strip; data-tabs = extra tabs at first start;
//                                          data-new="off" drops "+ Nowe", data-side-tip names the panel button (platform screens)
//   [data-window="poprawka"]               the "Poprawka dla klienta" window exists on every screen (shared ticket view)
//   .pj-ctx (empty)                        rendered context panel (empty state until PJ.ctx / PJ.showEntity)
//   [data-bind="sla.atRisk"]               value from PJ_DATA.facts; [data-count] counts up from 0 on entry
//   [data-clock="ticket:EC-118/resolve"]   a clock (data-clock-size, data-clock-label)
//   [data-peek="item:d-spec"]              card after 300 ms of hover
//   [data-entity="ticket:EC-118"]          a click shows the entity in the context panel
//   [data-open-tab="task:NA-231"]          a click opens a new tab (links to tasks, cases, elements, MR/PR)
//   [data-menu="name" data-ref="..."]      a registered menu; built in: new, side, item, inbox
//   [data-window="id"]                     opens .window-backdrop[data-window-host="id"]; [data-window-close] closes
//   [data-toast="text" data-toast-undo data-toast-tone="info"]   a toast
//   [data-cmd="id" data-arg="x"]           a command (palette + buttons); [data-copy="text"] copies
//   [data-pj-toggle="side|ctx|nav"]        panel toggles; [data-pj-search="tableName"] search field of a table
//   [data-proc-open="procId:stepId"]       opens the procedure diagram
//   [aria-disabled="true"][data-tip]       dimmed action; a click repeats the reason as a toast
//   .pj-scenes a[data-scene-set] / [data-rola-set]   scene links of the screen header (marked active)
//
// STORAGE (all cleared by ?reset=1 and "Przywróć układ")
//   tentaflow.sidebar  expanded | collapsed (plain string, platform key)
//   pj.widths          {side, ctx}
//   pj.ui.<screen>     {side, ctx, tabs, active, filters, ctxTab, sections, sort, cols} and keys set by the screen (PJ.ui)
//   pj.favs            favourite project ids
(function () {
  'use strict';

  var D = window.PJ_DATA;
  var doc = document;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var isMac = /Mac|iPhone|iPad/.test(navigator.platform || '');
  var query = new URLSearchParams(location.search);
  // ?jako=<personId> signs in as that person on every screen, over the seat a screen would pick for its scene
  var JAKO = D.person(query.get('jako') || '') ? query.get('jako') : null;
  if (JAKO) D.me = JAKO;
  var SCREEN = (location.pathname.split('/').pop() || 'index').replace(/\.html$/, '');
  var F = D.fmt;

  // =============================================================================
  // Helpers
  // =============================================================================
  function $(sel, root) { return (root || doc).querySelector(sel); }
  function $$(sel, root) { return Array.prototype.slice.call((root || doc).querySelectorAll(sel)); }
  function esc(s) { return String(s === undefined || s === null ? '' : s).replace(/[&<>"]/g, function (c) { return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]; }); }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  function icon(name, cls) { return '<svg class="icon' + (cls ? ' ' + cls : '') + '" aria-hidden="true"><use href="#i-' + name + '"/></svg>'; }
  var FOLD = { 'ą': 'a', 'ć': 'c', 'ę': 'e', 'ł': 'l', 'ń': 'n', 'ó': 'o', 'ś': 's', 'ź': 'z', 'ż': 'z' };
  function fold(s) { s = String(s).toLowerCase(); var out = ''; for (var i = 0; i < s.length; i++) out += FOLD[s[i]] || s[i]; return out; }
  function kbd(spec) {
    var parts = String(spec).split('+');
    if (isMac) return parts.map(function (p) { return { Mod: '⌘', Shift: '⇧', Alt: '⌥' }[p] || p; }).join('');
    return parts.map(function (p) { return p === 'Mod' ? 'Ctrl' : p; }).join('+');
  }
  function el(html) { var t = doc.createElement('template'); t.innerHTML = html.trim(); return t.content.firstElementChild; }
  function isSep(c) { return c === 32 || c === 45 || c === 58 || c === 40 || c === 47 || c === 46 || c === 35; }
  // Each query token must match as a substring (word starts rank higher) or as a compact subsequence starting a word.
  function fuzzy(q, text) {
    var tokens = q.split(/\s+/), score = 0, pos = [];
    for (var t = 0; t < tokens.length; t++) {
      var tok = tokens[t];
      if (!tok) continue;
      var i = text.indexOf(tok);
      if (i >= 0) {
        var j = i, bound = false;
        while (j >= 0) { if (j === 0 || isSep(text.charCodeAt(j - 1))) { bound = true; break; } j = text.indexOf(tok, j + 1); }
        if (bound) i = j;
        score += 100 + tok.length * 10 + (bound ? 40 : 0) - Math.min(30, i);
        for (var k = 0; k < tok.length; k++) pos.push(i + k);
      } else {
        var p = -1, last = -2, first = -1, s = 0;
        for (var c = 0; c < tok.length; c++) {
          p = text.indexOf(tok[c], p + 1);
          if (p < 0) return null;
          if (first < 0) first = p;
          s += p === last + 1 ? 8 : (p === 0 || isSep(text.charCodeAt(p - 1)) ? 6 : -Math.min(6, p - last));
          pos.push(p); last = p;
        }
        if (last - first > tok.length * 2 + 3 || !(first === 0 || isSep(text.charCodeAt(first - 1)))) return null;
        score += 20 + s;
      }
    }
    return { score: score - text.length * 0.2, pos: pos };
  }
  function highlight(text, positions) {
    if (!positions || !positions.length) return esc(text);
    var marks = {}, out = '', on = false, buf = '';
    positions.forEach(function (p) { marks[p] = 1; });
    for (var i = 0; i < text.length; i++) {
      var m = !!marks[i];
      if (m !== on) { out += on ? '<mark>' + esc(buf) + '</mark>' : esc(buf); buf = ''; on = m; }
      buf += text[i];
    }
    return out + (on ? '<mark>' + esc(buf) + '</mark>' : esc(buf));
  }
  function plural(n, a, b, c) { return F.plural(n, a, b, c); }
  function getPath(obj, path) { return String(path).split('.').reduce(function (o, k) { return o === undefined || o === null ? undefined : o[k]; }, obj); }
  function fmtValue(v) { return typeof v === 'number' ? (Number.isInteger(v) ? F.int(v) : String(v).replace('.', ',')) : String(v); }

  // =============================================================================
  // Storage
  // =============================================================================
  var NAV_KEY = 'tentaflow.sidebar';
  var store = {
    get: function (key, fallback) { try { var v = localStorage.getItem('pj.' + key); return v === null ? fallback : JSON.parse(v); } catch (e) { return fallback; } },
    set: function (key, value) { try { localStorage.setItem('pj.' + key, JSON.stringify(value)); } catch (e) { /* storage blocked */ } },
    clear: function () { try { Object.keys(localStorage).forEach(function (k) { if (k.indexOf('pj.') === 0 || k === NAV_KEY) localStorage.removeItem(k); }); } catch (e) { /* storage blocked */ } }
  };
  var navStore = {
    get: function () { try { var v = localStorage.getItem(NAV_KEY); return v === 'collapsed' || v === 'expanded' ? v : null; } catch (e) { return null; } },
    set: function (v) { try { localStorage.setItem(NAV_KEY, v); } catch (e) { /* storage blocked */ } }
  };
  if (query.has('reset')) {
    store.clear();
    query.delete('reset');
    try { history.replaceState(null, '', location.pathname.split('/').pop() + (query.toString() ? '?' + query.toString() : '') + location.hash); } catch (e) { /* no history for this origin */ }
  }
  var UI_KEY = 'ui.' + SCREEN;
  var saved = store.get(UI_KEY, {});
  function persist(patch) { for (var k in patch) saved[k] = patch[k]; store.set(UI_KEY, saved); }

  var listeners = {};
  function emit(name, detail) { (listeners[name] || []).slice().forEach(function (fn) { fn(detail); }); }

  // =============================================================================
  // Entities: one description per kind (icon, labels, links), used by rows, peeks, the palette, the context panel and tabs
  // =============================================================================
  var TYPE_ICON = { feature: 'zap', bug: 'bug', tech: 'settings', security: 'shield', client: 'briefcase', epic: 'layers', task: 'check-square' };
  var SEV_TONE = { Critical: 'bad', High: 'bad', Medium: 'warn', Low: 'muted' };
  var STEP_LABEL = {};
  D.procedures.forEach(function (p) { p.steps.forEach(function (s) { STEP_LABEL[p.id + ':' + s.id] = s.label; }); });
  function stepLabel(proc, step) { return STEP_LABEL[proc + ':' + step] || step; }
  function personName(id) { var p = D.person(id); return p ? p.name : 'nieprzypisane'; }
  function clientName(id) { var c = D.client(id); return c ? c.short : id; }
  function itemTypeOf(it) { return D.itemTypes[it.type] || D.itemTypes.file; }
  var ITEM_STATE = { gotowe: ['ok', 'Gotowe'], 'bez-grafu': ['ok', 'Gotowe bez grafu'], nieaktualne: ['warn', 'Nieaktualne'], czeka: ['muted', 'Czeka'], przetwarzanie: ['info', 'Przetwarzanie'], blad: ['bad', 'Błąd'], pominiete: ['muted', 'Pominięte'] };
  var RISK_ST = { zagrozone: ['warn', 'zagrożone'], przekroczone: ['bad', 'przekroczone'], pauza: ['muted', 'w pauzie'], ok: ['ok', 'w terminie'] };
  var GATE_ST = { ok: ['ok', 'spełniona'], czeka: ['warn', 'czeka'], 'w-toku': ['info', 'w toku'], szkic: ['muted', 'szkic'] };

  function entityInfo(ref) {
    var i = String(ref).indexOf(':'), kind = ref.slice(0, i), id = ref.slice(i + 1), e = D.entity(ref);
    if (!e) return null;
    var info = { ref: ref, kind: kind, id: id, e: e, icon: 'file', label: '', key: '', title: '', sub: '', screen: null, t: null };
    switch (kind) {
      case 'task':
        info.label = D.typeLabel[e.type]; info.icon = TYPE_ICON[e.type]; info.t = e.type; info.key = e.key; info.title = e.title;
        info.sub = stepLabel(e.proc, e.step) + (e.stepNote ? ' · ' + e.stepNote : '');
        info.screen = 'p06-zadanie.html' + (e.key === 'NA-231' ? '' : '?zadanie=' + e.key); break;
      case 'ticket':
        info.label = 'Zgłoszenie klienta'; info.icon = 'briefcase'; info.t = 'client'; info.key = e.key; info.title = e.title;
        info.sub = clientName(e.client) + ' · ' + e.p + ' · ' + stepLabel(e.proc, e.step);
        info.screen = e.key === 'EC-118' ? 'p15-sla.html?scene=zgloszenie' : 'p15-sla.html'; break;
      case 'finding':
        info.label = 'Znalezisko'; info.icon = 'shield'; info.t = 'security'; info.key = e.key; info.title = e.title; info.sub = e.sev + ' · ' + e.source; info.screen = e.project === 'tentaflow' ? 'p10-podatnosci.html?projekt=tentaflow' : 'p10-podatnosci.html'; break;
      case 'psirt':
        info.label = 'Sprawa PSIRT'; info.icon = 'shield-alert'; info.t = 'security'; info.key = e.key; info.title = e.title; info.sub = 'poufna · prowadzi ' + personName(e.lead); info.screen = e.key === 'SEC-2026-014' ? 'p12-psirt.html' : null; break;
      case 'incident':
        info.label = 'Poważny incydent (CRA)'; info.icon = 'alert'; info.t = 'security'; info.key = e.key; info.title = e.title; info.sub = e.state + ' ' + F.date(e.closed) + ' · prowadzi ' + personName(e.lead); info.screen = 'p12-psirt.html?scene=incydent'; break;
      case 'item':
        var ty = itemTypeOf(e); info.label = 'Element danych · ' + ty.label + (e.ext ? ' ' + e.ext : ''); info.icon = ty.icon; info.key = ''; info.title = e.name; info.sub = e.from; break;
      case 'release':
        info.label = 'Wydanie ' + e.type; info.icon = 'rocket'; info.key = e.v; info.title = (e.product === 'tentaflow' ? 'TentaFlow ' : 'NextApp ') + e.v;
        info.sub = e.state === 'wydane' ? 'wydane ' + F.date(e.released) : (e.planned ? 'planowane ' + F.date(e.planned) : e.state); info.screen = e.product === 'tentaflow' ? 'p08-wydania.html?projekt=tentaflow' : (e.v === '2.4.4' ? 'p08-wydania.html?scene=lata' : 'p08-wydania.html'); break;
      case 'mr':
        info.label = e.provider === 'github' ? 'Pull request (GitHub)' : 'Merge request (GitLab)'; info.icon = 'git-pr'; info.key = e.num; info.title = e.title; info.sub = e.source + ' → ' + e.target; break;
      case 'person': case 'agent':
        if (e.kind === 'contact') { info.label = 'Osoba kontaktowa · ' + clientName(e.company); info.icon = 'user'; info.title = e.name; info.sub = e.title + ' · ' + e.email; info.screen = 'p34-firma.html?osoba=' + e.id; break; }
        info.label = e.kind === 'agent' ? 'Agent · ' + e.model + (e.local ? ' (lokalny)' : '') : e.fn; info.icon = e.kind === 'agent' ? 'bot' : 'user'; info.title = e.name; info.sub = e.kind === 'agent' ? e.fn : (e.note || e.fn); break;
      case 'project':
        info.label = D.types[e.type].label; info.icon = D.types[e.type].icon; info.key = e.key || ''; info.title = e.fullName || e.name; info.sub = e.client ? D.client(e.client).short : (e.product || D.org.short); info.screen = 'p02-projekty.html'; break;
      case 'client': case 'company':
        info.label = 'Firma (Kontakty)'; info.icon = 'building'; info.key = e.contract || ''; info.title = e.name; info.sub = (e.contract ? 'umowa ' + e.contract + ' · ' + D.plans[D.contract(e.contract).plan].name : 'bez umowy') + ' · NIP ' + e.nip; info.screen = 'p34-firma.html?firma=' + e.id; break;
      case 'contract':
        info.label = 'Umowa ' + e.typeLabel; info.icon = 'contract'; info.key = e.id; info.title = 'Umowa ' + e.id + ' · ' + clientName(e.client); info.sub = D.plans[e.plan].name; info.screen = 'p14-umowy.html?umowa=' + e.id; break;
      case 'deal':
        info.label = 'Szansa (Sprzedaż)'; info.icon = 'trending-up'; info.title = e.title; info.sub = e.stage + ' · ' + F.int(e.value) + ' zł · ' + e.probability + '%'; info.screen = 'p37-szansa.html?szansa=' + e.id; break;
      case 'offer':
        info.label = 'Oferta ' + e.version + ' (Sprzedaż)'; info.icon = 'file-text'; info.key = e.version; info.title = D.deal(e.deal).title + ' · oferta ' + e.version; info.sub = F.int(e.revenue) + ' zł · ' + e.state; info.screen = 'p31-oferty.html?oferta=' + e.id; break;
      case 'activity':
        info.label = 'Aktywność · ' + ({ email: 'e-mail', meeting: 'spotkanie', call: 'telefon', note: 'notatka', task: 'zaplanowany krok' }[e.type] || e.type); info.icon = { email: 'mail', meeting: 'users', call: 'phone', note: 'note', task: 'check-square' }[e.type] || 'activity';
        info.title = e.title; info.sub = F.dt(e.at) + ' · ' + e.state; info.screen = e.project ? 'p32-aktywnosci.html?projekt=' + e.project : 'p37-szansa.html?szansa=' + e.deal; break;
      case 'risk':
        info.label = 'Ryzyko ' + (e.level === 'high' ? 'wysokie' : 'średnie'); info.icon = 'alert'; info.title = e.title; info.sub = 'właściciel: ' + personName(e.owner); break;
      case 'commitment':
        info.label = 'Zobowiązanie wobec klienta'; info.icon = 'flag'; info.title = e.title; info.sub = clientName(e.client) + (e.due ? ' · do ' + F.date(e.due) : '') + ' · ' + e.state; info.screen = 'p07-roadmapa.html'; break;
      case 'milestone':
        var mp = D.project(e.project || 'wd'); info.label = 'Kamień milowy · ' + mp.name; info.icon = 'milestone'; info.title = e.title; info.sub = F.date(e.date) + ' · ' + e.state; info.screen = 'p07-roadmapa.html?projekt=' + mp.id; break;
      case 'roadmap':
        info.label = 'Inicjatywa roadmapy'; info.icon = 'roadmap'; info.title = e.title; info.sub = (e.release ? 'wersja ' + e.release : 'bez wersji') + ' · ' + Math.round(e.progress * 100) + '% zrobione'; info.screen = 'p07-roadmapa.html'; break;
      case 'env':
        info.label = 'Środowisko'; info.icon = 'server'; info.key = e.version; info.title = e.title; info.sub = e.url.replace('https://', ''); break;
      case 'round':
        info.label = 'Runda testów'; info.icon = 'flask'; info.key = e.release; info.title = e.title; info.sub = e.passed + ' z ' + e.total + ' zdanych · środowisko ' + e.env; info.screen = 'p09-testy.html'; break;
      case 'verify':
        var vt = e.task && D.task(e.task); info.label = 'Do weryfikacji · ' + e.source; info.icon = 'bot'; info.key = e.task || ''; info.title = vt ? vt.title : e.title; info.sub = e.occurrences + ' ' + plural(e.occurrences, 'wystąpienie', 'wystąpienia', 'wystąpień') + ' · ' + F.timeOrDt(e.at); info.screen = 'p09-testy.html?scene=weryfikacja'; break;
      case 'install':
        info.label = 'Instalacja'; info.icon = 'server'; info.key = e.version; info.title = clientName(e.client) + ' · ' + e.env; info.sub = 'NextApp ' + e.version + ' od ' + F.date(e.since); break;
      case 'duty':
        info.label = 'Obowiązek'; info.icon = 'calendar'; info.title = e.title; info.sub = 'termin ' + F.dt(e.due); break;
      case 'component':
        info.label = 'Komponent SBOM'; info.icon = 'package'; info.key = e.version; info.title = e.name + ' ' + e.version; info.sub = e.license + (e.direct ? ' · bezpośredni' : ' · przez ' + e.by); info.screen = 'p11-sbom.html'; break;
      case 'proc':
        info.label = 'Procedura' + (e.mandatory ? ' obowiązkowa' : ''); info.icon = 'workflow'; info.key = e.version; info.title = e.name; info.sub = e.inProgress + ' ' + plural(e.inProgress, 'instancja', 'instancje', 'instancji') + ' w toku'; info.screen = 'p13-procedury.html'; break;
      default: return null;
    }
    return info;
  }

  // ----- Small HTML builders shared by every screen -----
  function avatar(id, o) {
    o = o || {};
    var p = D.person(id), size = o.size === 'sm' ? ' is-sm' : o.size === 'lg' ? ' is-lg' : '';
    if (!p) return '<span class="pj-av is-none' + size + '" data-tip="Nieprzypisane">' + icon('user-plus') + '</span>';
    if (p.kind === 'agent') return '<span class="pj-av is-agent' + size + '" data-peek="agent:' + p.id + '" aria-label="' + esc(p.name) + '">' + icon('bot') + '</span>';
    return '<span class="pj-av av-' + p.av + size + '" data-peek="person:' + p.id + '" aria-label="' + esc(p.name) + '">' + p.initials + '</span>';
  }
  function who(id, o) {
    var p = D.person(id);
    if (!p) return '<span class="pj-who" data-tip="Nieprzypisane: osobę wybierze reguła kroku procedury">' + avatar(null, o) + '<span class="pj-muted">brak</span></span>';
    return '<span class="pj-who">' + avatar(id, o) + '<span>' + esc(o && o.short ? p.first || p.name : p.name) + (p.kind === 'agent' && !(o && o.noModel) ? ' <span class="pj-model">' + esc(p.model) + '</span>' : '') + '</span></span>';
  }
  function st(tone, text, ic) { return '<span class="st ' + tone + '">' + (ic ? icon(ic) : '') + esc(text) + '</span>'; }
  function typeIcon(t) { return TYPE_ICON[t] || 'file'; }
  // who takes a step of a procedure: the function and the rule come from the step in the procedure definition (D.procedures, shown in P13);
  // the person is the least loaded member of the project with that function
  function stepRule(procId, stepId, pid) {
    var st = (D.proc(procId).steps.filter(function (x) { return x.id === stepId; })[0]) || {}, r = [st.fn || 'Developer', st.rule || 'developer modułu, najmniej obciążony'];
    pid = pid || S.project;
    var ids = (D.members[pid] || []).map(function (m) { return m[0]; });
    var people = D.people.filter(function (p) { return p.functions.indexOf(r[0]) >= 0 && (!ids.length || ids.indexOf(p.id) >= 0); }).sort(function (a, b) { return a.load - b.load; });
    return { fn: r[0], text: r[1], people: people };
  }
  function procOfType(t) { var id = D.taskTypes.proc[t]; return id ? D.proc(id) : null; }
  function typeBadge(t) { return '<span class="pj-type" data-t="' + t + '">' + icon(TYPE_ICON[t] || 'file') + esc(D.typeLabel[t] || t) + '</span>'; }
  function confBadge() { return '<span class="st conf" data-tip="Poufne: tylko funkcje z dostępem poufnym, wyłącznie model lokalny">' + icon('lock') + 'poufne</span>'; }
  function prio(p) { return '<span class="pj-prio" data-p="' + p + '">' + p + '</span>'; }

  // ----- Clock -----
  function clockDefOf(spec) {
    if (typeof spec !== 'string') return spec;
    var parts = spec.split('/'), e = D.entity(parts[0]);
    return e && e.clocks ? e.clocks[parts[1]] : null;
  }
  function clock(spec, o) {
    o = o || {};
    var def = clockDefOf(spec);
    if (!def) return '';
    var c = D.time.clock(def), size = o.size ? ' is-' + o.size : '';
    var dash = c.status === 'met' ? 100 : Math.round(c.v * 100);
    var tip = def.label + (def.due ? ' · termin ' + F.dt(def.due) : '') + ' · ' + (D.calendars[c.cal] ? D.calendars[c.cal].label : c.cal) + (c.used !== undefined && c.status !== 'met' && c.status !== 'na' ? ' · zużyte ' + Math.round(c.used * 100) + '%' : '') + (c.paused ? ' · ' + c.paused.reason + ' (strona: ' + c.paused.side + ')' : '');
    var text = o.textless ? '' : '<span class="pj-clock-t">' + (o.label ? '<span class="pj-clock-l">' + esc(def.label) + ' </span>' : '') + esc(c.text) + '</span>';
    return '<span class="pj-clock is-' + c.status + size + '" data-tip="' + esc(tip) + '"><svg viewBox="0 0 36 36" aria-hidden="true"><circle class="tr" cx="18" cy="18" r="14"/>' +
      '<circle class="ar" cx="18" cy="18" r="14" pathLength="100" stroke-dasharray="' + dash + ' 100"/></svg>' + text + '</span>';
  }
  function clockCards(ent) {
    return '<div class="pj-clocks">' + ['reaction', 'workaround', 'resolve'].filter(function (k) { return ent.clocks[k]; }).map(function (k) {
      var def = ent.clocks[k];
      return '<div class="pj-clock-card"><span class="pj-clock-l">' + esc(def.label) + '</span>' + clock(def) + (def.due && !def.na ? '<span class="due">termin ' + F.dt(def.due) + '</span>' : '') + '</div>';
    }).join('') + '</div>';
  }

  // ----- Procedure bar -----
  function procHtml(o) {
    var p = D.proc(o.proc);
    if (!p) return '';
    var at = p.steps.map(function (s) { return s.id; }).indexOf(o.step);
    var steps = p.steps.map(function (s, i) {
      if (i < at) return '<span class="pj-step is-done" data-tip="' + esc(s.label) + ' · zakończony">' + icon('check') + '</span>';
      if (i === at) return '<span class="pj-step is-current">' + avatar(o.who, { size: 'sm' }) + '<span>' + esc(s.label) + '</span></span>';
      return '<span class="pj-step is-next" data-tip="' + esc(s.label) + '"></span>';
    }).join('');
    var whoName = o.who ? personName(o.who) : 'nieprzypisane';
    return '<button class="pj-proc" type="button" data-proc-open="' + p.id + ':' + o.step + '"' + (o.due ? ' data-proc-due="' + esc(o.due) + '"' : '') + '>' +
      '<span class="pj-proc-head">' + icon('workflow') + '<b>' + esc(p.name) + '</b> ' + esc(p.version) + (p.mandatory ? ' ' + icon('lock') : '') + '<span class="pj-spacer"></span>krok ' + (at + 1) + ' z ' + p.steps.length + '</span>' +
      '<span class="pj-proc-steps">' + steps + '</span>' +
      '<span class="pj-proc-foot"><span>' + esc(stepLabel(p.id, o.step)) + ' · ' + esc(whoName) + (o.note ? ' · ' + esc(o.note) : '') + '</span><span class="pj-spacer"></span>' + (o.due ? '<span class="pj-muted">termin ' + F.date(o.due) + '</span>' : '') + icon('chevron-r') + '</span></button>';
  }

  // ----- Generic compact row of an entity (lists, queues) -----
  function rowMeta(info, o) {
    var e = info.e, out = [];
    if (o.clock && e.clocks && e.clocks[o.clock]) out.push(clock(e.clocks[o.clock]));
    else if (info.kind === 'ticket') out.push(clock(e.clocks.resolve.na ? e.clocks.reaction : (e.clocks.workaround && !e.clocks.workaround.na && !e.clocks.workaround.met ? e.clocks.workaround : e.clocks.resolve)));
    else if (info.kind === 'psirt' && e.clocks.report) out.push(clock(e.clocks.report));
    else if (info.kind === 'task') { out.push(avatar(e.who, { size: 'sm' })); }
    else if (info.kind === 'finding') out.push(st(SEV_TONE[e.sev], e.sev + (e.cvss ? ' ' + String(e.cvss).replace('.', ',') : '')));
    else if (info.kind === 'release') { var waiting = (e.gates || []).filter(function (g) { return g.state === 'czeka'; }).length; out.push(e.state === 'wydane' ? st('ok', 'wydane') : waiting ? st('warn', waiting + ' ' + plural(waiting, 'bramka czeka', 'bramki czekają', 'bramek czeka')) : st('info', { 'w-toku': 'w toku', planowane: 'planowane', stabilizacja: 'stabilizacja' }[e.state] || e.state)); }
    else if (info.kind === 'mr') out.push(st(e.pipeline === 'failed' ? 'bad' : 'ok', e.pipeline === 'failed' ? 'pipeline czerwony' : 'pipeline zielony'));
    else if (info.kind === 'risk') out.push(st(e.level === 'high' ? 'bad' : 'warn', e.level === 'high' ? 'wysokie' : 'średnie'));
    else if (info.kind === 'commitment') out.push(st(e.risk === 'warn' ? 'warn' : 'ok', e.due ? 'do ' + F.date(e.due) : 'umowa'));
    else if (info.kind === 'roadmap') out.push('<span class="pj-progress" style="width:72px;--p:' + e.progress + '"><i></i></span>');
    else if (info.kind === 'round') out.push('<span class="pj-progress is-ok" style="width:72px;--p:' + (e.passed / e.total).toFixed(2) + '"><i></i></span>');
    else if (info.kind === 'install') out.push(st('muted', e.version));
    if (o.due) out.push('<span>termin ' + F.date(o.due) + '</span>');
    return out.join('');
  }
  function rowHtml(ref, o) {
    o = o || {};
    var info = entityInfo(ref);
    if (!info) return '';
    var ic = '<span class="cell-ico"' + (info.t ? ' data-t="' + info.t + '"' : '') + '>' + icon(info.icon) + '</span>';
    var conf = info.e.conf ? ' ' + icon('lock', 'icon-sm') : '';
    return '<button class="pj-row' + (o.active ? ' is-active' : '') + '" type="button" data-entity="' + esc(ref) + '" data-peek="' + esc(ref) + '">' + ic +
      '<span class="cell-2"><span class="cell-title">' + esc(info.title) + conf + '</span><span class="cell-sub">' + (info.key ? '<span class="pj-key">' + esc(info.key) + '</span> · ' : '') + esc(o.why || info.sub) + '</span></span>' +
      '<span class="pj-row-meta">' + rowMeta(info, o) + '</span></button>';
  }

  // =============================================================================
  // Shell
  // =============================================================================
  var app = $('.app'), root = $('.pj-shell'), frame = $('.screen-frame');
  // a page without the shell (przyklad.html) needs only the plural forms and the message for the next screen
  if (!app || !root) { window.PJ = { D: D, plural: plural, note: function (text) { note(text); } }; return; }
  var side = $('.pj-side', root), work = $('.pj-work', root), ctxEl = $('.pj-ctx', root), tabsEl = $('.pj-tabs', root);
  var layer = doc.createElement('div');
  layer.className = 'pj-layer';
  app.appendChild(layer);
  if (!$(':scope > .pj-scrim', root)) { var scrim = doc.createElement('div'); scrim.className = 'pj-scrim'; root.appendChild(scrim); }
  var S = { project: root.getAttribute('data-project') || query.get('projekt') || 'nextapp', bp: 'wide', tabs: [], active: 'home' };
  if (!D.project(S.project)) S.project = 'nextapp';
  if (query.get('projekt') && D.project(query.get('projekt'))) S.project = query.get('projekt');

  function placeIn(node, a, o) {
    o = o || {};
    var L = layer.getBoundingClientRect(), w = node.offsetWidth, h = node.offsetHeight, gap = o.gap === undefined ? 6 : o.gap, pos = o.side || 'bottom', x, y;
    if (pos === 'right' && a.right + gap + w > L.right - 8) pos = 'bottom';
    if (pos === 'right') { x = a.right + gap; y = a.top + a.height / 2 - h / 2; }
    else {
      x = o.align === 'center' ? a.left + a.width / 2 - w / 2 : o.align === 'end' ? a.right - w : a.left;
      y = pos === 'top' ? a.top - gap - h : a.bottom + gap;
      if (pos === 'bottom' && y + h > L.bottom - 8 && a.top - gap - h >= L.top + 8) y = a.top - gap - h;
      if (pos === 'top' && y < L.top + 8) y = a.bottom + gap;
    }
    node.style.left = Math.round(clamp(x, L.left + 8, Math.max(L.left + 8, L.right - 8 - w)) - L.left) + 'px';
    node.style.top = Math.round(clamp(y, L.top + 8, Math.max(L.top + 8, L.bottom - 8 - h)) - L.top) + 'px';
  }

  // ----- Tooltip -----
  var tipEl = null, tipFor = null, tipHiddenAt = 0, tipMuted = null;
  function navCollapsed() { return app.getAttribute('data-nt-nav') === 'collapsed' && frameW() >= 1100; }
  function showTip(target) {
    hideTip();
    var text = target.getAttribute('data-tip'), k = target.getAttribute('data-kbd'), inNav = !!target.closest('.sidebar');
    if (!text || (inNav && target.classList.contains('nav-item') && !navCollapsed())) return;
    tipEl = doc.createElement('div');
    tipEl.className = 'pj-tip' + (performance.now() - tipHiddenAt < 400 ? ' is-instant' : '') + (target.hasAttribute('data-tip-wide') || text.length > 60 ? ' is-wide' : '');
    tipEl.setAttribute('role', 'tooltip');
    tipEl.setAttribute('data-transient', '');
    tipEl.innerHTML = '<span>' + esc(text) + '</span>' + (k ? '<kbd>' + esc(kbd(k)) + '</kbd>' : '');
    layer.appendChild(tipEl);
    placeIn(tipEl, target.getBoundingClientRect(), { side: target.getAttribute('data-tip-pos') || (inNav && navCollapsed() ? 'right' : 'bottom'), align: 'center', gap: 7 });
    tipFor = target;
  }
  function hideTip() { if (tipEl) { tipEl.remove(); tipEl = null; tipFor = null; tipHiddenAt = performance.now(); } }

  // ----- TentaFlow sidebar (rendered) -----
  // [key, label, icon, href]: without href the item says it is another application of the platform (toast).
  // Kontakty points to p34-firma.html once wave 3 adds it; until then it is a toast like Sprzedaż, Kalendarz and Rozliczenia.
  var NAV = [
    [null, null, [['skrzynka', 'Skrzynka', 'bell', 'p27-skrzynka.html']]],
    ['Aplikacje', 'activity', [['projekty', 'Projekty', 'folder', 'p01-moja-praca.html'], ['sprzedaz', 'Sprzedaż', 'trending-up', 'p36-sprzedaz.html'], ['kontakty', 'Kontakty', 'contact', 'p34-firma.html'], ['notatki', 'Notatki', 'note', '../notatki-20261202/n01-obszar-roboczy.html'],
      ['kalendarz', 'Kalendarz', 'calendar'], ['rozliczenia', 'Rozliczenia', 'wallet', 'r01-rozliczenia.html'], ['chat', 'Chat', 'message'], ['ml', 'ML Studio', 'brain'], ['agenci', 'Agenci', 'bot'], ['flow', 'Flow Builder', 'workflow', 'b01-procesy.html']]],
    ['Zarządzanie', 'users', [['uzytkownicy', 'Użytkownicy', 'users'], ['struktura', 'Struktura organizacyjna', 'sitemap', 'o01-struktura.html'], ['polaczenia', 'Połączenia aplikacji', 'plug', 'b02-polaczenia.html'], ['uprawnienia', 'Uprawnienia', 'key'], ['serwisy', 'Serwisy', 'services', 'p20-uslugi-bezpieczenstwa.html'], ['audyt', 'Dziennik audytu', 'audit']]]
  ];
  // unread notifications of the platform inbox (P27 sets it when the user reads or archives)
  function inboxUnread() { return D.facts.inbox.unread; }
  function setInboxCount(n) { $$('[data-pj="inbox-badge"]').forEach(function (b) { b.textContent = n; b.hidden = !n; }); $$('[data-nav-key="skrzynka"] .pj-nav-count').forEach(function (b) { b.textContent = n; b.hidden = !n; }); }
  function renderNav() {
    var sb = $('.sidebar', app);
    if (!sb || sb.children.length) return;
    var active = sb.getAttribute('data-active') || 'projekty', me = D.person(D.me);
    var html = '<div class="logo"><span class="pj-nav-mark" aria-hidden="true">T</span><span class="name">TentaFlow</span>' +
      '<button class="pj-icon-btn" type="button" data-pj-toggle="nav" aria-label="Zwiń pasek TentaFlow" data-tip="Zwiń pasek TentaFlow" data-tip-pos="right">' + icon('nav-close') + '</button></div>';
    NAV.forEach(function (sec) {
      html += '<div class="nav-section">' + (sec[0] ? '<div class="heading">' + icon(sec[1]) + sec[0] + '</div>' : '');
      sec[2].forEach(function (it) {
        if (!canApp(it[0])) return;
        var cls = 'nav-item' + (it[0] === active ? ' active' : '') + (it[0] === 'skrzynka' ? ' pj-nav-inbox' : ''), un = inboxUnread();
        var inner = icon(it[2]) + '<span class="pj-nav-text">' + it[1] + '</span>' + (it[0] === 'skrzynka' ? '<span class="badge danger pj-nav-badge" data-pj="inbox-badge"' + (un ? '' : ' hidden') + '>' + un + '</span>' : '');
        html += it[3] ? '<a class="' + cls + '" href="' + it[3] + '" data-tip="' + it[1] + '"' + (it[0] === active ? ' aria-current="page"' : '') + '>' + inner + '</a>'
          : '<button class="' + cls + '" type="button" data-tip="' + it[1] + '" data-toast="' + it[1] + ' to inna aplikacja platformy; ten zestaw pokazuje Projekty" data-toast-tone="info">' + inner + '</button>';
      });
      html += '</div>';
    });
    html += '<div class="footer"><div class="user-chip" data-pj="me" data-tip="' + esc(me.name + ' · ' + me.fn) + '" data-tip-pos="right"><div class="avatar">' + me.initials + '</div><div><div class="name-t">' + esc(me.name) + '</div><div class="role">' + esc(me.functions[0]) + ' · ' + esc(D.org.short) + '</div></div></div></div>';
    sb.innerHTML = html;
  }
  // an application of the sidebar the signed-in person has no right to is not shown at all (D.person(D.me).apps)
  var GATED_APPS = { sprzedaz: 1, rozliczenia: 1 };
  function canApp(key) { var me = D.person(D.me); return !GATED_APPS[key] || !me || !me.apps || me.apps.indexOf(key) >= 0; }
  function renderMe() {
    var sb = $('.sidebar', app);
    // the sidebar is drawn again: another person may see other applications
    if (sb && sb.children.length) { sb.innerHTML = ''; renderNav(); }
    var chip = $('.sidebar [data-pj="me"]', app), me = D.person(D.me);
    if (!chip || !me) return;
    chip.setAttribute('data-tip', me.name + ' · ' + me.fn);
    chip.innerHTML = '<div class="avatar">' + me.initials + '</div><div><div class="name-t">' + esc(me.name) + '</div><div class="role">' + esc(me.functions[0]) + ' · ' + esc(D.org.short) + '</div></div>';
  }

  // ----- Project panel (rendered) -----
  function moduleHref(mod, p) {
    var m = D.modules.filter(function (x) { return x.id === mod; })[0] || mod;
    if (!m.screen) return null;
    if (m.id === 'dane' && p.template === 'dokumenty') return 'p03-dane.html?scene=wiedza';
    if (m.id === 'roadmapa' && p.template === 'realizacja') return 'p07-roadmapa.html?projekt=' + p.id;
    if (p.id === 'nextapp') return m.screen;
    return m.screen + (m.screen.indexOf('?') > 0 ? '&' : '?') + 'projekt=' + p.id;
  }
  function moduleCount(mod, p) {
    var f = D.facts;
    if (mod === 'dane') return { n: D.itemsOf(p.id).length, bind: p.id === 'nextapp' ? 'data.total' : p.id === 'przetargi' ? 'przetargi.items' : null };
    if (p.id === 'tentaflow') {
      if (mod === 'zadania') return { n: D.tasksOf('tentaflow').filter(function (t) { return ['gotowe', 'wydanie'].indexOf(t.step) < 0; }).length };
      if (mod === 'bezpieczenstwo') return { n: D.findingsOf('tentaflow').filter(function (x) { return !x.exception; }).length, tip: 'otwarte znaleziska' };
      if (mod === 'wydania') return { n: D.releasesOf('tentaflow').filter(function (r) { return r.state !== 'wydane'; }).length, tip: 'wydania w toku' };
    }
    if (mod === 'dokumentacja') { var dl = D.documentsOf(p.id); return dl.length ? { n: dl.length, tip: 'dokumenty projektu' } : null; }
    if (mod === 'repozytoria') { var rl = D.reposOf(p.id); return rl.length ? { n: rl.length, tip: 'podpięte repozytoria' } : null; }
    if (mod === 'ml') { var ml = D.ml[p.id]; return ml ? { n: ml.links.length, tip: 'powiązane projekty ML Studio' } : null; }
    if (mod === 'zadania' && p.id === 'wd') return { n: D.tasksOf('wd').filter(function (t) { return t.step !== 'gotowe'; }).length };
    if (p.id === 'nextapp') {
      if (mod === 'zadania') return { n: f.tasks.open, bind: 'tasks.open' };
      if (mod === 'testy') return { n: f.tasks.verify, bind: 'tasks.verify', tip: 'do weryfikacji' };
      if (mod === 'bezpieczenstwo') return { n: f.security.open, bind: 'security.open', cls: f.security.high ? 'is-alert' : '', tip: 'otwarte znaleziska' };
      if (mod === 'cra') return { n: f.cra.missing, bind: 'cra.missing', cls: 'is-alert', tip: 'braki w Załączniku I' };
      if (mod === 'wydania') return { n: D.releases.filter(function (r) { return !r.product && r.state !== 'wydane'; }).length, tip: 'wydania w toku' };
    }
    if (mod === 'sla' && p.client) {
      var list = D.ticketsOf(p.id, true);
      var bad = list.some(function (t) { return t.risk === 'przekroczone'; }), warn = list.some(function (t) { return t.risk === 'zagrozone'; });
      return { n: list.length, cls: bad ? 'is-bad' : warn ? 'is-alert' : '', tip: 'otwarte zgłoszenia' };
    }
    return null;
  }
  function countHtml(c) {
    if (!c) return '';
    return '<span class="pj-nav-count' + (c.cls ? ' ' + c.cls : '') + '"' + (c.bind ? ' data-bind="' + c.bind + '"' : '') + (c.tip ? ' data-tip="' + esc(c.tip) + '"' : '') + '>' + F.int(c.n) + '</span>';
  }
  function navItem(key, label, ic, href, count, extraCls, attrs) {
    var cls = 'pj-nav-item' + (extraCls ? ' ' + extraCls : '');
    var inner = icon(ic) + '<span class="pj-nav-label">' + esc(label) + '</span>' + (count || '');
    return href ? '<a class="' + cls + '" href="' + href + '" data-nav-key="' + key + '">' + inner + '</a>'
      : '<button class="' + cls + '" type="button" data-nav-key="' + key + '" ' + (attrs || '') + '>' + inner + '</button>';
  }
  // A screen of one project: its modules, settings and trash. Everything else (Moja praca, Skrzynka, the lists of the
  // whole organisation) belongs to the application and lives in the left panel.
  var LEVELS = ['-', 'R', 'W', 'A'];
  function level(mod, pid) {
    var p = D.project(pid || S.project), row = (D.members[p.id] || []).filter(function (m) { return m[0] === D.me; })[0];
    if (!row) return '-';
    var mx = p.matrix || D.templateOf(p.id).matrix, fns = row[1] ? row[1].split(',') : D.person(D.me).functions;
    return LEVELS[fns.reduce(function (best, fn) { return Math.max(best, LEVELS.indexOf((mx[fn] || {})[mod] || '-')); }, 0)];
  }
  function inProject() { var k = root.getAttribute('data-nav') || ''; return k.indexOf('mod:') === 0 || k === 'ustawienia' || k === 'kosz'; }
  // the tabs of the open project, in the top bar: enabled modules (with their sub-views), then settings and trash
  function projectTabs(p) {
    var out = [];
    D.modules.filter(function (m) { return p.modules.indexOf(m.id) >= 0; }).forEach(function (m) {
      var label = m.id === 'roadmapa' && p.template === 'realizacja' ? 'Harmonogram' : m.label;
      // a module showing another application's data is dimmed without that application (in the organisation or for the person)
      var appKey = { 'Sprzedaż': 'sprzedaz', 'Rozliczenia': 'rozliczenia' }[m.app], noApp = !!m.app && (!D.apps[m.app] || !canApp(appKey));
      var href = noApp ? null : moduleHref(m.id, p);
      out.push({ key: 'mod:' + m.id, label: label, icon: m.icon, href: href, count: noApp ? null : moduleCount(m.id, p),
        hint: href ? '' : noApp ? 'Moduł ' + label + ' wymaga aplikacji ' + m.app + (D.apps[m.app] ? ' (brak uprawnień)' : '') : 'Moduł ' + label + ' nie ma ekranu w tym zestawie mockupów' });
      (m.children || []).forEach(function (c) { out.push({ key: 'mod:' + c.id, label: c.label, icon: c.icon, href: p.id === 'nextapp' ? c.screen : c.screen + '?projekt=' + p.id }); });
    });
    out.push({ key: 'ustawienia', label: 'Ustawienia projektu', icon: 'settings', href: settingsHref(p), fixed: true });
    out.push({ key: 'kosz', label: 'Kosz projektu', icon: 'trash', href: 'p28-kosz.html?projekt=' + p.id, fixed: true });
    return out;
  }
  function switchHtml(p) {
    var t = D.types[p.type], c = p.client ? D.client(p.client) : null, par = p.parent ? D.project(p.parent) : null;
    return '<span class="pj-switch-ico" data-ptype="' + p.type + '">' + icon(t.icon) + '</span><span class="pj-switch-txt"><span class="pj-switch-name">' + esc(p.name) + '</span>' +
      '<span class="pj-switch-sub"><span class="pj-tpl-tag" data-tip="Szablon projektu (etykieta)">' + esc(t.label) + '</span>' + (par ? esc(par.name) + ' › ' : '') + (c && !par ? esc(c.short) + ' · ' : '') + (p.key ? p.key : '') + '</span></span>' + icon('chevrons');
  }
  function settingsHref(p) { return p.id === 'nextapp' ? 'p04-ustawienia.html' : 'p04-ustawienia.html?projekt=' + p.id; }
  // The project tree under "Projekty": main projects with their subprojects. A click opens the project (on a module screen
  // the same module of that project), the open project is marked, and its branch is always unfolded.
  var treeState = store.get('tree', {});
  function chevHtml(id, open, name) {
    return '<button class="pj-tree-chev" type="button" data-tree-toggle="' + id + '" aria-expanded="' + open + '" aria-label="' + (open ? 'Zwiń' : 'Rozwiń') + ' ' + esc(name) + '">' + icon('chevron-d') + '</button>';
  }
  function treeNodeHtml(p, kids) {
    var here = inProject() && p.id === S.project, open = treeState[p.id] !== false || kids.some(function (c) { return inProject() && c.id === S.project; });
    return '<div class="pj-tree-line' + (kids.length ? '' : ' is-leaf') + '"><button class="pj-nav-item pj-tree-item' + (here ? ' active' : '') + '" type="button" data-tree-pick="' + p.id + '" data-ptype="' + p.type + '"' +
      (here ? ' aria-current="true"' : '') + ' data-tip="' + esc(p.fullName + ' · ' + D.types[p.type].label) + '" data-tip-pos="right">' + icon(D.types[p.type].icon) + '<span class="pj-nav-label">' + esc(p.name) + '</span></button>' +
      (kids.length ? chevHtml(p.id, open, p.name) : '') + '</div>' +
      (kids.length && open ? '<div class="pj-tree-kids">' + kids.map(function (c) { return treeNodeHtml(c, []); }).join('') + '</div>' : '');
  }
  function projTreeHtml() {
    if (treeState.root === false) return '';
    return D.projectTree().map(function (n) { return treeNodeHtml(n.project, n.children); }).join('');
  }
  function renderProjTree() {
    var host = side && $('[data-pj="tree"]', side);
    if (!host) return;
    host.innerHTML = projTreeHtml();
    var chev = $('[data-tree-toggle="root"]', side);
    if (chev) chev.setAttribute('aria-expanded', treeState.root !== false);
  }
  function toggleTree(id) {
    treeState[id] = treeState[id] === false;
    store.set('tree', treeState);
    renderProjTree();
  }
  // The project module "Umowa i SLA" has two views on two screens: the tickets of the project (P15) and its contract (P14).
  function slaViews(toolbar, active) {
    var q = '?projekt=' + S.project, seg = el('<div class="segmented" role="group" aria-label="Widok">' +
      '<button type="button" data-go="p15-sla.html' + q + '"' + (active === 'zgloszenia' ? ' class="active"' : '') + '>' + icon('briefcase') + 'Zgłoszenia</button>' +
      '<button type="button" data-go="p14-umowy.html' + q + '"' + (active === 'umowa' ? ' class="active"' : '') + '>' + icon('contract') + 'Umowa</button></div>');
    seg.addEventListener('click', function (e) { var b = e.target.closest('[data-go]'); if (b && !b.classList.contains('active')) location.href = b.getAttribute('data-go'); });
    toolbar.insertBefore(seg, toolbar.firstChild);
  }
  // The Sprzedaż application has its own menu: deals and offers are its records, a project only links to them.
  var SALES_NAV = [['dzis', 'Na dziś', 'check-square', 'p36-sprzedaz.html'], ['lejek', 'Lejek', 'gauge', 'p36-sprzedaz.html?scene=lejek'], ['kwalifikacja', 'Kwalifikacja', 'workflow', 's01-kwalifikacja.html'], ['szanse', 'Szanse', 'trending-up', 'p30-szanse.html'],
    ['oferty', 'Oferty', 'file-text', 'p31-oferty.html'], ['akceptacje', 'Zgody', 'check', 'p36-sprzedaz.html?scene=akceptacje'], ['przekazanie', 'Przekazanie', 'rocket', 's02-przekazanie.html'], ['prognoza', 'Prognoza', 'activity', 'p36-sprzedaz.html?scene=prognoza']];
  var BILL_NAV = [['dzis', 'Na dziś', 'check-square'], ['sprzedaz', 'Faktury sprzedaży', 'file-text'], ['koszty', 'Faktury kosztowe', 'receipt'], ['projekty', 'Projekty', 'folder']].map(function (x) { return x.concat('r01-rozliczenia.html?widok=' + x[0]); });
  function renderAppSide(key, title, nav) {
    side.innerHTML = '<div class="pj-resize" data-resize="side"></div>' +
      '<header class="pj-side-head is-app"><span class="pj-side-title">' + title + '</span>' +
      '<div class="pj-side-head-acts"><button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń menu" data-tip="Zwiń menu" data-kbd="Mod+\\">' + icon('panel-left') + '</button></div></header>' +
      '<div class="pj-side-scroll">' + nav.map(function (it) {
        return navItem(key + ':' + it[0], it[1], it[2], it[3]);
      }).join('') + '</div>';
    markNav();
  }
  function renderSide() {
    if (!side) return;
    var own = { sprzedaz: ['Sprzedaż', SALES_NAV], rozliczenia: ['Rozliczenia', BILL_NAV] }, act = $('.sidebar', app).getAttribute('data-active');
    if (own[act]) { renderAppSide(act, own[act][0], own[act][1]); return; }
    var f = D.facts, todo = (D.work[roleOf(D.me)] || D.work.pm).today.length;
    side.innerHTML = '<div class="pj-resize" data-resize="side"></div>' +
      '<header class="pj-side-head is-app"><span class="pj-side-title">Projekty</span>' +
      '<div class="pj-side-head-acts"><button class="pj-icon-btn is-sm" type="button" data-menu="side" aria-label="Więcej" data-tip="Więcej">' + icon('more') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń menu Projektów" data-tip="Zwiń menu Projektów" data-kbd="Mod+\\">' + icon('panel-left') + '</button></div></header>' +
      '<div class="pj-side-scroll">' +
      navItem('moja-praca', 'Moja praca', 'check-square', 'p01-moja-praca.html', countHtml({ n: todo, tip: 'na dziś' })) +
      navItem('skrzynka', 'Skrzynka', 'inbox', 'p27-skrzynka.html?projekt=' + S.project, countHtml({ n: f.inbox.unread, bind: 'inbox.unread', cls: 'is-alert', tip: 'nieprzeczytane' })) +
      '<div class="pj-side-sep"></div>' +
      '<div class="pj-tree-line">' + navItem('org:projekty', 'Projekty', 'folder', 'p02-projekty.html', countHtml({ n: D.projects.length })) + chevHtml('root', treeState.root !== false, 'projekty') + '</div>' +
      '<div class="pj-tree" data-pj="tree">' + projTreeHtml() + '</div>' +
      navItem('org:zasoby', 'Zasoby', 'users', 'p40-zasoby.html') +
      navItem('org:klienci', 'Umowy i SLA', 'contract', 'p14-umowy.html', countHtml({ n: f.contracts.count, bind: 'contracts.count', tip: 'umowy z częścią serwisową' })) +
      navItem('org:sla', 'SLA', 'gauge', 'p15-sla.html', countHtml({ n: f.sla.open, bind: 'sla.open', cls: f.sla.breached ? 'is-bad' : '', tip: f.sla.atRisk + ' zagrożone, ' + f.sla.breached + ' przekroczone' })) +
      navItem('org:psirt', 'PSIRT', 'shield-alert', 'p12-psirt.html?scene=lista', countHtml({ n: f.psirt.open, bind: 'psirt.open', cls: 'is-alert', tip: 'sprawy w toku' })) +
      navItem('org:procedury', 'Procedury', 'workflow', 'p13-procedury.html', countHtml({ n: D.procedures.length })) +
      navItem('org:integracje', 'Integracje', 'plug', 'p17-integracje.html') +
      '</div>';
    markNav();
  }
  function markNav() {
    var key = root.getAttribute('data-nav');
    $$('[data-nav-key]', side || root).forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-nav-key') === key); });
  }
  function roleOf(personId) { for (var k in D.work) if (D.work[k].who === personId) return k; return 'pm'; }

  // ----- Breakpoints, panels, widths -----
  var widths = store.get('widths', {});
  var DEFAULTS = { side: 264, ctx: 380 }, LIMITS = { side: [220, 400], ctx: [320, 600] }, MIN_WORK = 420;
  // pref.ctx is the user's explicit decision only (button, shortcut, Esc): 'open' | 'closed' | null (never decided).
  // Without a decision the context panel takes space only while it shows something (a selected row opened it).
  var pref = { side: saved.side || root.getAttribute('data-side') || 'open', ctx: saved.ctx === 'open' || saved.ctx === 'closed' ? saved.ctx : null };
  function wantCtx() { return pref.ctx === 'open' || !!(ctxState.view && ctxState.forced); }
  app.setAttribute('data-nt-nav', navStore.get() || app.getAttribute('data-nt-nav') || 'expanded');
  function frameW() { return frame ? frame.getBoundingClientRect().width : window.innerWidth; }
  // a phone in either orientation: one column, the panel as a sheet, rows as cards (phone.css uses the same query)
  var PHONE = window.matchMedia ? window.matchMedia('(max-width: 767px), (max-height: 500px) and (pointer: coarse)') : { matches: false };
  function isPhone() { return PHONE.matches; }
  // the sheet covers the work, so nothing opens it on a phone before the first touch, unless the address names one record
  var acted = false;
  ['pointerdown', 'keydown'].forEach(function (n) { doc.addEventListener(n, function () { acted = true; }, true); });
  function mayCover() { return !isPhone() || acted || ['sprawa', 'faktura', 'plan', 'koszt', 'klucz', 'umowa'].some(function (k) { return query.get(k); }); }
  // the part of a drawing the user can see: the context panel lies over its right side, on a phone over its bottom
  function seen(el) {
    var r = el.getBoundingClientRect(), q = ctxEl && ctxEl.getBoundingClientRect();
    if (isPhone()) {
      var on = q && q.height, beside = on && ctxEl.offsetWidth < r.width * .9, top = root.getBoundingClientRect().bottom - dockH() - (on ? ctxEl.offsetHeight : 0);
      return { width: beside ? Math.min(r.width, q.left - r.left) : r.width, height: on && !beside && top - r.top > 60 ? Math.min(r.height, top - r.top) : r.height };
    }
    return { width: q && q.width && q.left > r.left + 240 && q.left < r.right ? q.left - r.left : r.width, height: r.height };
  }
  // Fingers on a drawing: two of them zoom and move it, one that stays in place picks an element up.
  // o: {begin() - forget what one finger has started, pinch(factor, x, y, dx, dy) - x and y inside the drawing, hold(event)}
  function touch(el, o) {
    var pts = {}, last = null, timer = null, used = false, n = function () { return Object.keys(pts).length; };
    function eat(e) { e.stopPropagation(); e.preventDefault(); }
    function two() { var k = Object.keys(pts), a = pts[k[0]], b = pts[k[1]]; return { d: Math.max(1, Math.hypot(a.x - b.x, a.y - b.y)), x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }; }
    function move(e) {
      var p = pts[e.pointerId];
      if (!p) return;
      p.x = e.clientX; p.y = e.clientY;
      if (Math.hypot(p.x - p.x0, p.y - p.y0) > 8) clearTimeout(timer);
      if (n() !== 2 || !last) return;
      var r = el.getBoundingClientRect(), t = two();
      o.pinch(t.d / last.d, t.x - r.left, t.y - r.top, t.x - last.x, t.y - last.y);
      last = t;
    }
    function up(e) {
      delete pts[e.pointerId]; last = null; clearTimeout(timer);
      // lifting a held finger still makes a click, which would close the menu it has just opened
      if (used && !n()) { used = false; ['mousedown', 'mouseup', 'click'].forEach(function (k) { addEventListener(k, eat, true); setTimeout(function () { removeEventListener(k, eat, true); }, 80); }); }
      if (!n()) { removeEventListener('pointermove', move); removeEventListener('pointerup', up); removeEventListener('pointercancel', up); }
    }
    el.addEventListener('pointerdown', function (e) {
      if (e.pointerType !== 'touch') return;
      if (!n()) { addEventListener('pointermove', move); addEventListener('pointerup', up); addEventListener('pointercancel', up); }
      pts[e.pointerId] = { x: e.clientX, y: e.clientY, x0: e.clientX, y0: e.clientY };
      clearTimeout(timer);
      if (n() === 2) { last = two(); used = true; o.begin(); }
      else if (n() === 1 && o.hold) timer = setTimeout(function () { used = true; if (navigator.vibrate) navigator.vibrate(12); o.hold(e); }, 380);
    }, true);
    // the system menu of a long press would take the finger away
    el.addEventListener('contextmenu', function (e) { if (e.pointerType === 'touch' || timer && isPhone()) { e.preventDefault(); e.stopImmediatePropagation(); } }, true);
  }
  // Bottom bar of a drawing on a phone, as in Flow Builder: [{id, label, icon, on, off, run}] are the tabs, acts are the icon buttons beside them
  var dockEl = null;
  function dockH() { return dockEl && !dockEl.hidden && isPhone() ? dockEl.offsetHeight : 0; }
  function dock(tabs, acts) {
    if (!tabs) { if (dockEl) dockEl.hidden = true; root.removeAttribute('data-dock'); return; }
    if (!dockEl) {
      dockEl = el('<nav class="pj-dock" aria-label="Części ekranu"></nav>');
      root.appendChild(dockEl);
      dockEl.addEventListener('click', function (e) { var b = e.target.closest('[data-dock-id]'); if (b && !b.disabled) dockEl._run[b.getAttribute('data-dock-id')](b); });
    }
    var all = tabs.concat(acts || []);
    dockEl._run = {}; all.forEach(function (x) { dockEl._run[x.id] = x.run; });
    dockEl.hidden = false; root.setAttribute('data-dock', '');
    dockEl.innerHTML = tabs.map(function (x) { return '<button class="pj-dock-tab' + (x.on ? ' active' : '') + '" type="button" data-dock-id="' + x.id + '" aria-pressed="' + !!x.on + '"' + (x.off ? ' disabled' : '') + '>' + icon(x.icon) + '<span>' + esc(x.label) + '</span></button>'; }).join('') +
      (acts && acts.length ? '<i></i>' + acts.map(function (x) { return '<button class="pj-icon-btn" type="button" data-dock-id="' + x.id + '" aria-label="' + esc(x.label) + '"' + (x.off ? ' disabled' : '') + '>' + icon(x.icon) + '</button>'; }).join('') : '');
  }
  // the panel over a drawing takes the lower half; its grip makes it tall, half again or closes it, by a tap or by pulling
  function bindGrip(g) {
    g.addEventListener('pointerdown', function (e) {
      var y = e.clientY, done = false;
      e.preventDefault();
      g.setPointerCapture(e.pointerId);
      function step(d) { var tall = root.hasAttribute('data-tall'); if (d < 0) root.setAttribute('data-tall', ''); else if (tall) root.removeAttribute('data-tall'); else if (d > 0) toggleCtx(false); else root.setAttribute('data-tall', ''); }
      g.onpointermove = function (ev) { if (!done && Math.abs(ev.clientY - y) > 28) { done = true; step(ev.clientY - y); } };
      g.onpointerup = g.onpointercancel = function (ev) { g.onpointermove = g.onpointerup = g.onpointercancel = null; if (!done && ev.type === 'pointerup') step(0); };
    });
  }
  function bpOf(w) { return w < 900 ? 'narrow' : w < 1360 ? 'mid' : 'wide'; }
  function applyBp(bp, first) {
    var was = S.bp;
    S.bp = bp;
    root.setAttribute('data-bp', bp);
    if (bp === 'wide') { root.setAttribute('data-side', pref.side); root.setAttribute('data-ctx', wantCtx() ? 'open' : 'closed'); }
    // below 1360 px the context panel lies over the work, so a narrower window starts with it closed
    // a two-column screen (data-side-auto="mid") starts with the project panel folded below 1360 px unless the user chose otherwise
    else if (bp === 'mid') { root.setAttribute('data-side', root.hasAttribute('data-side-auto') && !saved.side ? 'closed' : pref.side); if (first || was === 'wide' || root.getAttribute('data-ctx') !== 'open') root.setAttribute('data-ctx', 'closed'); }
    else { root.setAttribute('data-side', 'closed'); root.setAttribute('data-ctx', 'closed'); }
    if (bp === 'wide' || frameW() >= 1100) app.classList.remove('nav-open');
    syncToggles();
  }
  function syncToggles() {
    var st2 = { side: root.getAttribute('data-side') === 'open', ctx: root.getAttribute('data-ctx') === 'open', nav: app.getAttribute('data-nt-nav') !== 'collapsed' };
    $$('[data-pj-toggle]', app).forEach(function (b) {
      var which = b.getAttribute('data-pj-toggle');
      b.setAttribute('aria-pressed', st2[which] ? 'true' : 'false');
      if (which !== 'nav') return;
      b.setAttribute('data-tip', st2.nav ? 'Zwiń pasek TentaFlow' : 'Rozwiń pasek TentaFlow');
      b.setAttribute('aria-label', b.getAttribute('data-tip'));
      var use = $('use', b);
      if (use) use.setAttribute('href', st2.nav ? '#i-nav-close' : '#i-nav-open');
    });
  }
  function afterLayout() { syncToggles(); tables.forEach(function (t) { t.fit(); }); emit('layout', { side: root.getAttribute('data-side'), ctx: root.getAttribute('data-ctx'), bp: S.bp }); }
  function toggleSide(force) {
    var open = force === undefined ? root.getAttribute('data-side') !== 'open' : !!force;
    root.setAttribute('data-side', open ? 'open' : 'closed');
    if (S.bp !== 'narrow') { pref.side = open ? 'open' : 'closed'; persist({ side: pref.side }); }
    hideTip();
    afterLayout();
  }
  // explicit = a user decision (remembered); otherwise the panel follows the selection and nothing is stored
  function setCtxOpen(open, explicit) {
    if (!ctxEl) return;
    root.setAttribute('data-ctx', open ? 'open' : 'closed');
    if (S.bp === 'narrow' && open) root.setAttribute('data-side', 'closed');
    // a drawer over the work is a glance, not a layout choice: only the wide layout remembers it
    if (explicit) { if (S.bp === 'wide') { pref.ctx = open ? 'open' : 'closed'; persist({ ctx: pref.ctx }); } ctxState.forced = false; }
    hideTip();
    afterLayout();
  }
  function toggleCtx(force) { setCtxOpen(force === undefined ? root.getAttribute('data-ctx') !== 'open' : !!force, true); }
  function toggleNav(force) {
    var expanded = force === undefined ? app.getAttribute('data-nt-nav') === 'collapsed' : !!force;
    app.setAttribute('data-nt-nav', expanded ? 'expanded' : 'collapsed');
    navStore.set(expanded ? 'expanded' : 'collapsed');
    hideTip();
    afterLayout();
  }
  function setVar(name, value) { if (value) root.style.setProperty(name, value + 'px'); else root.style.removeProperty(name); }
  function applyWidths() { setVar('--pj-side', widths.side); setVar('--pj-ctx', widths.ctx); }
  function resizeTo(kind, value) {
    var other = kind === 'side' ? (S.bp === 'wide' && root.getAttribute('data-ctx') === 'open' && ctxEl ? ctxEl.offsetWidth : 0) : (root.getAttribute('data-side') === 'open' && side ? side.offsetWidth : 0);
    var room = root.clientWidth - other - MIN_WORK;
    widths[kind] = Math.round(clamp(value, LIMITS[kind][0], Math.max(LIMITS[kind][0], Math.min(LIMITS[kind][1], room))));
    applyWidths();
    tables.forEach(function (t) { t.fit(); });
  }
  function bindResize(h) {
    var kind = h.getAttribute('data-resize');
    h.setAttribute('role', 'separator'); h.setAttribute('tabindex', '0'); h.setAttribute('aria-orientation', 'vertical');
    h.setAttribute('aria-label', kind === 'side' ? 'Szerokość panelu projektu' : 'Szerokość panelu kontekstu');
    h.setAttribute('data-tip', 'Przeciągnij, aby zmienić szerokość · dwuklik przywraca');
    function valueAt(e) { return kind === 'side' ? e.clientX - side.getBoundingClientRect().left : ctxEl.getBoundingClientRect().right - e.clientX; }
    h.addEventListener('pointerdown', function (e) {
      if (e.button !== 0) return;
      e.preventDefault();
      h.setPointerCapture(e.pointerId);
      h.classList.add('is-active');
      root.classList.add('is-resizing');
      hideTip();
      function move(ev) { resizeTo(kind, valueAt(ev)); }
      function up() {
        h.classList.remove('is-active'); root.classList.remove('is-resizing');
        h.removeEventListener('pointermove', move); h.removeEventListener('pointerup', up); h.removeEventListener('pointercancel', up);
        store.set('widths', widths);
        afterLayout();
      }
      h.addEventListener('pointermove', move); h.addEventListener('pointerup', up); h.addEventListener('pointercancel', up);
    });
    h.addEventListener('dblclick', function () { delete widths[kind]; applyWidths(); store.set('widths', widths); afterLayout(); });
    h.addEventListener('keydown', function (e) {
      var step = { ArrowLeft: -16, ArrowRight: 16 }[e.key];
      if (!step) return;
      e.preventDefault();
      resizeTo(kind, (kind === 'side' ? side : ctxEl).offsetWidth + (kind === 'ctx' ? -step : step));
      store.set('widths', widths);
      afterLayout();
    });
  }
  function resetLayout() { store.clear(); location.reload(); }
  // a message for the screen that opens next
  function note(text) { try { localStorage.setItem('pj.note', text); } catch (e) { /* private mode: no message */ } }
  function readNote() { var t = null; try { t = localStorage.getItem('pj.note'); localStorage.removeItem('pj.note'); } catch (e) { t = null; } if (t) toast(t, { icon: 'info', tone: 'info', duration: 9000 }); }

  // ----- Toasts -----
  var toastHost = null;
  function toast(message, o) {
    o = o || {};
    if (!toastHost) { toastHost = doc.createElement('div'); toastHost.className = 'pj-toasts'; toastHost.setAttribute('role', 'status'); toastHost.setAttribute('aria-live', 'polite'); layer.appendChild(toastHost);
      // a phone screen gives the message room of its own (phone.css reads --toast), so it never covers a button
      new ResizeObserver(function () { doc.documentElement.style.setProperty('--toast', toastHost.offsetHeight ? toastHost.offsetHeight + 16 + 'px' : '0px'); }).observe(toastHost); }
    var t = doc.createElement('div'), timer = 0;
    t.className = 'pj-toast';
    if (o.tone) t.setAttribute('data-tone', o.tone);
    t.innerHTML = icon(o.icon || (o.tone === 'warn' || o.tone === 'danger' ? 'alert' : o.tone === 'info' ? 'info' : 'check-circle')) + '<span class="pj-toast-msg">' + esc(message) + '</span>' +
      (o.undo ? '<button class="pj-toast-undo" type="button">Cofnij</button>' : '') + (o.action ? '<button class="pj-toast-undo" type="button" data-act>' + esc(o.action.label) + '</button>' : '') +
      '<button class="pj-icon-btn" type="button" aria-label="Zamknij">' + icon('x') + '</button>';
    function close() {
      clearTimeout(timer);
      if (reduce) { t.remove(); return; }
      t.classList.add('is-out');
      t.addEventListener('animationend', function () { t.remove(); }, { once: true });
    }
    t.addEventListener('click', function (e) {
      e.stopPropagation();
      if (e.target.closest('[data-act]')) { o.action.run(); close(); }
      else if (e.target.closest('.pj-toast-undo')) { o.undo(); close(); toast('Cofnięto', { icon: 'restore', tone: 'info', duration: 2200 }); }
      else if (e.target.closest('.pj-icon-btn')) close();
    });
    toastHost.appendChild(t);
    while (toastHost.children.length > 3) toastHost.firstChild.remove();
    timer = setTimeout(close, o.duration || (o.undo ? 8000 : 4200));
    return { close: close };
  }

  // ----- Menus -----
  var menu = null;
  function closeMenu() {
    if (!menu) return false;
    var m = menu;
    menu = null;
    m.el.remove();
    if (m.anchor && m.anchor.setAttribute) m.anchor.setAttribute('aria-expanded', 'false');
    return true;
  }
  function menuHtml(items) {
    return items.map(function (it, i) {
      if (it.sep) return '<div class="mn-sep"></div>';
      if (it.header) return '<div class="mn-label">' + esc(it.header) + '</div>';
      if (it.note) return '<div class="mn-hint">' + esc(it.note) + '</div>';
      var attrs = ' data-i="' + i + '"' + (it.disabled ? ' aria-disabled="true"' : '') + (it.checked !== undefined ? ' role="menuitemcheckbox" aria-checked="' + !!it.checked + '"' : ' role="menuitem"');
      var inner = (it.icon ? icon(it.icon) : it.html || '') + '<span class="mn-text">' + (it.labelHtml || esc(it.label)) + '</span>' + (it.items ? icon('chevron-r', 'mn-end') : it.kbd ? '<kbd>' + esc(kbd(it.kbd)) + '</kbd>' : it.end ? '<span class="mn-end">' + esc(it.end) + '</span>' : '') + (it.checked !== undefined ? icon('check', 'mn-check') : '');
      return it.href ? '<a href="' + esc(it.href) + '"' + attrs + (it.danger ? ' class="danger"' : '') + '>' + inner + '</a>' : '<button type="button"' + attrs + (it.danger ? ' class="danger"' : '') + '>' + inner + '</button>';
    }).join('');
  }
  function openMenu(anchor, items, o) {
    o = o || {};
    var same = menu && menu.anchor === anchor && !o.replace;
    closeMenu();
    hideTip(); hidePeek(); closePop();
    if (same) return null;
    var m = doc.createElement('div');
    m.className = 'tf-menu';
    m.setAttribute('role', 'menu');
    m.innerHTML = menuHtml(items);
    layer.appendChild(m);
    var rect = anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : anchor;
    placeIn(m, rect, { align: o.align || (anchor.getAttribute && anchor.getAttribute('data-menu-align')) || 'start', gap: 4, side: o.side });
    if (anchor.setAttribute) anchor.setAttribute('aria-expanded', 'true');
    menu = { el: m, anchor: anchor, items: items };
    m.addEventListener('click', function (e) {
      e.stopPropagation();
      var b = e.target.closest('[data-i]');
      if (!b) return;
      var it = items[+b.getAttribute('data-i')];
      if (it.disabled) { toast(it.disabled, { tone: 'info', icon: 'lock' }); return; }
      if (it.items) { e.preventDefault(); openMenu(anchor, it.items, { replace: true, align: o.align }); return; }
      if (it.href) { closeMenu(); return; }
      if (!it.keepOpen) closeMenu();
      if (it.run) it.run(e);
      if (it.keepOpen && it.checked !== undefined) { it.checked = !it.checked; b.setAttribute('aria-checked', String(it.checked)); }
    });
    if (o.focus) { var first = $('button, a', m); if (first) first.focus(); }
    return m;
  }
  var MENUS = {};
  function registerMenu(name, fn) { MENUS[name] = fn; }

  // ----- Windows -----
  var wins = [];
  function openWindow(spec) {
    var bd, transient = false;
    if (typeof spec === 'string') {
      bd = $('.window-backdrop[data-window-host="' + spec + '"]', app);
      if (!bd) return null;
    } else {
      transient = true;
      bd = doc.createElement('div');
      bd.className = 'window-backdrop';
      bd.innerHTML = '<div class="window' + (spec.size ? ' is-' + spec.size : '') + '" role="dialog" aria-modal="true" aria-label="' + esc(spec.title) + '"><div class="window-head"><div class="window-title">' + icon(spec.icon || 'info') + esc(spec.title) + '</div>' +
        '<button class="window-close" type="button" aria-label="Zamknij">' + icon('x') + '</button></div><div class="window-body">' + (spec.body || '') + '</div>' +
        (spec.foot !== null ? '<div class="window-foot">' + (spec.foot || '<button class="btn btn-primary" type="button" data-window-close>Gotowe</button>') + '</div>' : '') + '</div>';
      app.insertBefore(bd, layer);
    }
    closeMenu(); hidePeek(); closePop(); hideTip();
    bd.hidden = false;
    var w = { el: bd, transient: transient, restore: doc.activeElement };
    wins.push(w);
    var f = $('[autofocus]', bd) || $('.window-foot .btn-primary', bd) || $('.window-close', bd);
    if (f) f.focus({ preventScroll: true });
    if (spec.onOpen) spec.onOpen(bd);
    return { el: bd, close: function () { closeWindowEl(w); } };
  }
  function closeWindowEl(w) {
    var i = wins.indexOf(w);
    if (i < 0) return;
    wins.splice(i, 1);
    if (w.transient) w.el.remove(); else w.el.hidden = true;
    if (w.restore && w.restore.focus && w.restore.isConnected) w.restore.focus({ preventScroll: true });
  }
  function closeWindow() { if (!wins.length) return false; closeWindowEl(wins[wins.length - 1]); return true; }

  // ----- Peek card ([data-peek], 300 ms) -----
  var peek = { el: null, target: null, show: 0, hide: 0 };
  function hidePeek() { clearTimeout(peek.show); peek.show = 0; if (peek.el) { peek.el.remove(); peek.el = null; peek.target = null; } }
  function peekHtml(ref) {
    var info = entityInfo(ref);
    if (!info) return '';
    var e = info.e, k = info.kind, out = '<div class="pj-peek-kicker">' + icon(info.icon) + '<span>' + esc(info.label) + '</span>' + (info.key ? '<span class="pj-key">' + esc(info.key) + '</span>' : '') + (e.conf ? icon('lock') : '') + '</div>';
    out += '<div class="pj-peek-title">' + esc(info.title) + '</div>';
    if (k === 'item') {
      out += '<div class="pj-peek-text">' + esc(e.summary) + '</div>';
      out += '<div class="pj-peek-meta"><span>' + (STATE_GROUP_TEXT(e)) + '</span><span>' + F.int(e.chunks) + ' fragmentów</span>' + (e.cited ? '<span>cytowany w ' + e.cited + ' ' + plural(e.cited, 'odpowiedzi', 'odpowiedziach', 'odpowiedziach') + '</span>' : '') + '</div>';
      out += '<div class="pj-peek-meta">' + (e.coverage < 100 && e.state !== 'przetwarzanie' ? '<span>streszczenie z ' + e.coverage + '% dokumentu</span>' : '') + e.labels.map(function (l) { return '<span class="pj-label">' + esc(l) + '</span>'; }).join('') + '</div>';
    } else if (k === 'person' && e.kind === 'contact') {
      var roles = D.contracts.filter(function (c) { return c.client === e.company; }).map(function (c) { return (c.service.contacts.filter(function (x) { return x.person === 'person:' + e.id; })[0] || {}).role; }).filter(Boolean);
      out += '<div class="pj-props"><dt>Firma</dt><dd>' + esc(clientName(e.company)) + '</dd><dt>Stanowisko</dt><dd>' + esc(e.title) + '</dd><dt>E-mail</dt><dd>' + esc(e.email) + '</dd>' + (e.phone ? '<dt>Telefon</dt><dd>' + esc(e.phone) + '</dd>' : '') +
        (roles.length ? '<dt>Rola w umowie</dt><dd>' + esc(roles.join(', ')) + '</dd>' : '') + '</div><div class="pj-peek-meta"><span>osoba z Kontaktów; nie ma konta w TentaFlow</span></div>';
    } else if (k === 'company' || k === 'client') {
      var ct = e.contract ? D.contract(e.contract) : null;
      out += '<div class="pj-props"><dt>NIP</dt><dd>' + esc(e.nip) + '</dd>' + (e.group ? '<dt>Grupa</dt><dd>' + esc(e.group) + '</dd>' : '') +
        (ct ? '<dt>Umowa</dt><dd>' + esc(ct.id) + ' · ' + esc(ct.typeLabel) + '</dd><dt>Plan SLA</dt><dd>' + esc(D.plans[ct.plan].name) + '</dd>' : '') +
        '<dt>Kontakty umowy</dt><dd>' + e.contacts.map(function (x) { return esc(x.name) + ' <span class="pj-muted">(' + esc(x.role) + ')</span>'; }).join('<br>') + '</dd></div>';
    } else if (k === 'deal') {
      out += '<div class="pj-props"><dt>Etap</dt><dd>' + esc(e.stage) + '</dd><dt>Wartość</dt><dd>' + F.int(e.value) + ' zł · ważona ' + F.int(e.weighted) + ' zł</dd><dt>Zamknięcie</dt><dd>' + F.date(e.close) + '</dd>' + (e.next ? '<dt>Następny krok</dt><dd>' + esc(e.next.what) + ' · ' + F.date(e.next.due) + '</dd>' : '') + '</div>';
    } else if (k === 'offer') {
      out += '<div class="pj-props"><dt>Przychód</dt><dd>' + F.int(e.revenue) + ' zł</dd><dt>Stan</dt><dd>' + esc(e.state) + '</dd><dt>Data</dt><dd>' + F.date(e.date) + '</dd></div>';
    } else if (k === 'person') {
      out += '<div class="pj-props"><dt>Funkcje</dt><dd>' + esc(e.functions.join(', ')) + '</dd><dt>Obciążenie</dt><dd><span class="pj-progress ' + (e.load > 90 ? 'is-bad' : e.load > 80 ? 'is-warn' : 'is-ok') + '" style="width:80px;--p:' + e.load / 100 + '"><i></i></span>' + e.load + '%</dd>' +
        '<dt>Nieobecność</dt><dd>' + esc(e.absence || 'brak zaplanowanej') + '</dd>' + (e.note ? '<dt>Uwagi</dt><dd>' + esc(e.note) + '</dd>' : '') + '</div>';
    } else if (k === 'agent') {
      out += '<div class="pj-props"><dt>Model</dt><dd>' + esc(e.model) + (e.local ? ' (lokalny)' : '') + '</dd><dt>Funkcja</dt><dd>' + esc(e.fn) + '</dd><dt>Decyzje</dt><dd>zatwierdza człowiek</dd></div>';
    } else if (k === 'task') {
      out += '<div class="pj-peek-meta">' + typeBadge(e.type) + (e.sev ? '<span>' + esc(e.sev) + '</span>' : '') + (e.prio ? prio(e.prio) : '') + who(e.who, { short: true }) + '</div>';
      out += '<div class="pj-peek-text">' + esc(stepLabel(e.proc, e.step)) + (e.stepNote ? ' · ' + esc(e.stepNote) : '') + (e.due ? ' · termin ' + F.date(e.due) : '') + '</div>';
      if (e.resolves) out += '<div class="pj-peek-meta">rozwiązuje ' + e.resolves.join(', ') + '</div>';
    } else if (k === 'ticket') {
      out += '<div class="pj-peek-meta">' + prio(e.p) + '<span>' + esc(D.client(e.client).name) + '</span>' + st(RISK_ST[e.risk][0], RISK_ST[e.risk][1]) + '</div>';
      out += '<div class="pj-peek-text">' + ['reaction', 'workaround', 'resolve'].map(function (c) { return e.clocks[c] && !e.clocks[c].na ? '<div style="margin-top:4px">' + clock(e.clocks[c], { label: true }) + '</div>' : ''; }).join('') + '</div>';
    } else if (k === 'finding') {
      out += '<div class="pj-peek-meta">' + st(SEV_TONE[e.sev], e.sev + (e.cvss ? ' · CVSS ' + String(e.cvss).replace('.', ',') : '')) + (e.exploited ? st('bad', 'aktywnie wykorzystywana') : '') + '<span>' + esc(e.source) + '</span></div><div class="pj-peek-text">' + esc(e.state) + '</div>';
    } else {
      out += '<div class="pj-peek-text">' + esc(info.sub) + '</div>';
    }
    out += '<div class="pj-peek-foot"><button class="pj-link" type="button" data-entity="' + esc(ref) + '">Pokaż w panelu</button><span class="pj-spacer"></span>' +
      (['person', 'agent', 'company', 'client'].indexOf(k) < 0 ? '<button class="pj-link" type="button" data-open-tab="' + esc(ref) + '">Otwórz w karcie ' + icon('external', 'icon-sm') + '</button>' : '') + '</div>';
    return out;
  }
  function STATE_GROUP_TEXT(it) { var s = ITEM_STATE[it.state]; return s ? s[1] + (it.state === 'przetwarzanie' ? ' · ' + it.stage + ' ' + it.progress + '%' : '') : it.state; }
  function showPeek(target) {
    var html = peekHtml(target.getAttribute('data-peek'));
    if (!html) return;
    hidePeek();
    hideTip();
    peek.el = doc.createElement('div');
    peek.el.className = 'pj-peek';
    peek.el.setAttribute('data-transient', '');
    peek.el.innerHTML = html;
    layer.appendChild(peek.el);
    placeIn(peek.el, target.getBoundingClientRect(), { gap: 6 });
    peek.target = target;
  }

  // ----- Project switcher popover -----
  var pop = null;
  function closePop() { if (!pop) return false; pop.el.remove(); if (pop.anchor) pop.anchor.setAttribute('aria-expanded', 'false'); pop = null; return true; }
  var favs = store.get('favs', null) || D.projects.filter(function (p) { return p.fav; }).map(function (p) { return p.id; });
  function popItem(p, q, child) {
    var t = D.types[p.type], c = p.client ? D.client(p.client) : null, name = q || !child ? p.fullName : p.name, title = q ? highlight(name, (fuzzy(q, fold(name)) || {}).pos) : esc(name);
    return '<button class="pj-pop-item' + (p.id === S.project ? ' is-current' : '') + (child ? ' is-child' : '') + '" type="button" data-pick="' + p.id + '"><span class="pj-switch-ico" data-ptype="' + p.type + '">' + icon(t.icon) + '</span>' +
      '<span class="cell-2"><span class="cell-title">' + title + '</span><span class="cell-sub"><span class="pj-tpl-tag">' + esc(t.label) + '</span>' + (c ? esc(c.short) + (p.key ? ' · ' : '') : '') + (p.key ? p.key : '') + '</span></span>' +
      '<span class="pj-pop-star' + (favs.indexOf(p.id) >= 0 ? ' on' : '') + '" role="button" tabindex="-1" data-fav="' + p.id + '" aria-label="Ulubiony" data-tip="' + (favs.indexOf(p.id) >= 0 ? 'Usuń z ulubionych' : 'Dodaj do ulubionych') + '">' + icon('star') + '</span></button>';
  }
  function renderPop() {
    var q = fold(pop.input.value.trim()), html = '', groups = (saved.popGroups || {});
    if (q) {
      var hits = D.projects.map(function (p) { var c = p.client ? D.client(p.client).short : ''; return { p: p, m: fuzzy(q, fold(p.fullName + ' ' + (p.key || '') + ' ' + c + ' ' + D.types[p.type].label)) }; }).filter(function (x) { return x.m; }).sort(function (a, b) { return b.m.score - a.m.score; });
      html = hits.length ? '<div class="pj-pop-sec">Wyniki</div>' + hits.map(function (x) { return popItem(x.p, q); }).join('') : '<div class="pj-pal-empty">Żaden projekt nie pasuje do „' + esc(pop.input.value) + '”.</div>';
    } else {
      if (favs.length) html += '<div class="pj-pop-sec">' + icon('star') + 'Ulubione</div>' + favs.map(D.project).filter(Boolean).map(function (p) { return popItem(p); }).join('');
      html += '<div class="pj-pop-sec">' + icon('clock') + 'Ostatnie</div>' + D.recentProjects.map(D.project).map(function (p) { return popItem(p); }).join('');
      // the tree: main projects by template (the template is a label), subprojects under their parent (e.g. Realizacja and Utrzymanie)
      var tree = D.projectTree();
      Object.keys(D.types).forEach(function (tid) {
        var list = tree.filter(function (n) { return n.project.type === tid; });
        if (!list.length) return;
        var open = groups[tid] !== false, n = list.reduce(function (a, x) { return a + 1 + x.children.length; }, 0);
        html += '<button class="pj-pop-sec" type="button" data-group="' + tid + '" aria-expanded="' + open + '">' + icon('chevron-d') + esc(D.types[tid].label) + '<span class="pj-muted" style="margin-left:auto">' + n + '</span></button>' +
          (open ? list.map(function (x) { return popItem(x.project) + x.children.map(function (c) { return popItem(c, null, true); }).join(''); }).join('') : '');
      });
    }
    pop.list.innerHTML = html;
    pop.sel = -1;
  }
  function openPop(anchor) {
    if (pop) { closePop(); return; }
    closeMenu(); hidePeek(); hideTip();
    var node = doc.createElement('div');
    node.className = 'pj-pop';
    node.setAttribute('role', 'dialog');
    node.setAttribute('aria-label', 'Przełącz projekt');
    node.innerHTML = '<label class="pj-pop-search">' + icon('search') + '<input type="text" placeholder="Szukaj projektu, klucza, klienta…" aria-label="Szukaj projektu" autocomplete="off" spellcheck="false"></label>' +
      '<div class="pj-pop-list"></div><div class="pj-pop-foot"><a class="btn btn-sm" href="p02-projekty.html">' + icon('folder') + 'Wszystkie projekty</a><a class="btn btn-sm" href="p35-nowy-projekt.html">' + icon('plus') + 'Nowy projekt</a></div>';
    layer.appendChild(node);
    pop = { el: node, anchor: anchor, input: $('input', node), list: $('.pj-pop-list', node), sel: -1 };
    anchor.setAttribute('aria-expanded', 'true');
    renderPop();
    placeIn(node, anchor.getBoundingClientRect(), { gap: 4 });
    pop.input.focus({ preventScroll: true });
    pop.input.addEventListener('input', renderPop);
    pop.input.addEventListener('keydown', function (e) {
      var items = $$('.pj-pop-item', node);
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        pop.sel = items.length ? (pop.sel + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length : -1;
        items.forEach(function (b, i) { b.classList.toggle('sel', i === pop.sel); if (i === pop.sel) b.scrollIntoView({ block: 'nearest' }); });
      } else if (e.key === 'Enter') { e.preventDefault(); var b = items[Math.max(0, pop.sel)]; if (b) pickProject(b.getAttribute('data-pick')); }
    });
    node.addEventListener('click', function (e) {
      e.stopPropagation();
      var fav = e.target.closest('[data-fav]'), grp = e.target.closest('[data-group]'), pick = e.target.closest('[data-pick]');
      if (fav) {
        var id = fav.getAttribute('data-fav'), at = favs.indexOf(id);
        if (at >= 0) favs.splice(at, 1); else favs.push(id);
        store.set('favs', favs);
        renderPop();
        toast(at >= 0 ? 'Usunięto z ulubionych: ' + D.project(id).name : 'Dodano do ulubionych: ' + D.project(id).name, { icon: 'star' });
      } else if (grp) {
        var g = saved.popGroups || {}; g[grp.getAttribute('data-group')] = grp.getAttribute('aria-expanded') === 'false'; persist({ popGroups: g }); renderPop();
      } else if (pick) pickProject(pick.getAttribute('data-pick'));
    });
  }
  // Picking another project on a module screen opens that module of the picked project (or its Dane when it has no such module),
  // so a screen never shows one project's data under another project's header. Other screens only switch the panel.
  function pickProject(id) {
    closePop();
    var p = D.project(id), key = root.getAttribute('data-nav') || '', href = null;
    if (!inProject()) { location.href = moduleHref('dane', p); return; }
    if (key === 'kosz') href = 'p28-kosz.html?projekt=' + p.id;
    else if (key === 'ustawienia') href = settingsHref(p);
    else if (key.indexOf('mod:') === 0 && id !== S.project) {
      var mod = key.slice(4), owner = mod === 'sbom' ? 'bezpieczenstwo' : mod;
      if (p.modules.indexOf(owner) >= 0) href = mod === 'sbom' ? (p.id === 'nextapp' ? 'p11-sbom.html' : 'p11-sbom.html?projekt=' + p.id) : moduleHref(mod, p);
      if (!href) href = moduleHref('dane', p);
    }
    if (href && id !== S.project) { location.href = href; return; }
    setProject(id);
  }
  function setProject(id) {
    var p = D.project(id);
    if (!p) return;
    S.project = id;
    var inboxLink = $('[data-nav-key="skrzynka"]', side);
    if (inboxLink) inboxLink.setAttribute('href', 'p27-skrzynka.html?projekt=' + p.id);
    renderProjTree();
    renderTabs();
    markNav();
    bind(side);
    emit('project', p);
  }

  // ----- Tabs -----
  var homeTab = { id: 'home', icon: (tabsEl && tabsEl.getAttribute('data-home-icon')) || 'file', title: (tabsEl && tabsEl.getAttribute('data-home-title')) || 'Widok' };
  var tabPage = null;
  function tabOf(spec) {
    if (spec.ref) {
      var info = entityInfo(spec.ref);
      if (!info) return null;
      return { id: spec.ref, ref: spec.ref, icon: info.icon, title: info.key && info.kind !== 'release' && info.kind !== 'env' ? info.key : (info.kind === 'item' || info.kind === 'release' ? info.title : (info.key || info.title)) };
    }
    return { id: spec.id || spec.href, icon: spec.icon || 'file', title: spec.title || spec.id, href: spec.href || null, render: spec.render || null };
  }
  // tabs with their own content: PJ.openTab({id, icon, title, render(host, tab)}); a screen registers a renderer per id prefix
  // with PJ.tabRenderer('doc:', fn) so a tab restored after a reload draws its content again
  var tabRenderers = [];
  function tabRenderer(prefix, fn) { tabRenderers.push([prefix, fn]); if (S.active && String(S.active).indexOf(prefix) === 0 && S.active !== 'home') showTab(); }
  function rendererOf(t) {
    if (t.render) return t.render;
    var hit = tabRenderers.filter(function (r) { return String(t.id).indexOf(r[0]) === 0; })[0];
    return hit ? hit[1] : null;
  }
  function modTabHtml(t, key) {
    var on = t.key === key, alert = t.count && t.count.cls ? countHtml(t.count) : '';
    var inner = icon(t.icon) + (t.fixed && !on ? '' : '<span class="pj-tab-title">' + esc(t.label) + '</span>') + alert;
    if (on) return '<button class="pj-tab is-home is-mod' + (S.active === 'home' ? ' active' : '') + '" type="button" role="tab" data-tab="home" aria-selected="' + (S.active === 'home') + '">' + inner + '</button>';
    var attrs = ' data-mod-key="' + t.key + '" data-mod-label="' + esc(t.label) + '" data-mod-icon="' + t.icon + '"' + (t.fixed ? ' data-tip="' + esc(t.label) + '" aria-label="' + esc(t.label) + '"' : '');
    return t.href ? '<a class="pj-mtab' + (t.fixed ? ' is-fixed' : '') + '" href="' + t.href + '"' + attrs + '>' + inner + '</a>'
      : '<button class="pj-mtab is-dim" type="button"' + attrs + ' data-mod-hint="' + esc(t.hint) + '" data-toast="' + esc(t.hint) + '" data-toast-tone="info">' + inner + '</button>';
  }
  function renderTabs() {
    if (!tabsEl) return;
    var list = $('.pj-tabs-list', tabsEl), key = root.getAttribute('data-nav') || '', own = '', sw = $('[data-pj-switch]', tabsEl);
    sw.hidden = !inProject();
    if (inProject()) {
      sw.innerHTML = switchHtml(D.project(S.project));
      var tabs = projectTabs(D.project(S.project)), free = tabs.filter(function (t) { return !t.fixed; }), fixed = tabs.filter(function (t) { return t.fixed; });
      own = free.map(function (t) { return modTabHtml(t, key); }).join('') +
        '<button class="pj-mtab pj-tabs-more" type="button" data-menu="mods-more" aria-haspopup="menu" hidden>' + icon('more') + '<span class="pj-tab-title">Więcej</span></button>' +
        fixed.map(function (t) { return modTabHtml(t, key); }).join('');
    } else if (homeTab.sections) own = homeTab.sections.map(function (t) { var on = t.key === homeTab.section; return '<button class="' + (on ? 'pj-tab is-home is-mod' + (S.active === 'home' ? ' active' : '') : 'pj-mtab') + '" type="button" role="tab" data-sect="' + t.key + '" aria-selected="' + on + '">' + icon(t.icon) + '<span class="pj-tab-title">' + esc(t.label) + '</span></button>'; }).join('');
    else own = '<button class="pj-tab is-home' + (S.active === 'home' ? ' active' : '') + '" type="button" role="tab" data-tab="home" aria-selected="' + (S.active === 'home') + '">' + icon(homeTab.icon) + '<span class="pj-tab-title">' + esc(homeTab.title) + '</span></button>';
    list.innerHTML = own +
      S.tabs.map(function (t) {
        return '<div class="pj-tab' + (S.active === t.id ? ' active' : '') + '" role="tab" tabindex="0" data-tab="' + esc(t.id) + '" aria-selected="' + (S.active === t.id) + '" title="' + esc(t.title) + '">' + icon(t.icon) +
          '<span class="pj-tab-title">' + esc(t.title) + '</span><button class="pj-tab-close" type="button" aria-label="Zamknij kartę ' + esc(t.title) + '">' + icon('x') + '</button></div>';
      }).join('');
    fitTabs();
  }
  // Module tabs keep one order on every screen. Those that do not fit move under "Więcej", last first; when the tab of the
  // current module would be one of them it takes the last visible place instead, so the leading tabs never change.
  function fitTabs() {
    var list = tabsEl && $('.pj-tabs-list', tabsEl), more = list && $('.pj-tabs-more', list);
    if (!more) return;
    // a phone gives the modules a row of their own that slides, so none has to hide
    if (isPhone()) { $$('.pj-mtab', list).forEach(function (m) { m.hidden = m === more; }); var on = $('.pj-tab.active', list); if (on) list.scrollLeft = on.offsetLeft - (list.clientWidth - on.offsetWidth) / 2; return; }
    var home = $('.pj-tab.is-mod', list), before = function (x, y) { return !!(x.compareDocumentPosition(y) & 4); };
    if (home && home.__next) list.insertBefore(home, home.__next);
    var mods = $$('.pj-mtab[data-mod-key]:not(.is-fixed)', list), i = mods.length;
    mods.forEach(function (m) { m.hidden = false; });
    more.hidden = true;
    while (i > 0 && list.scrollWidth > list.clientWidth + 1) { more.hidden = false; mods[--i].hidden = true; }
    if (home && i < mods.length && before(mods[i], home) && before(home, more)) { home.__next = home.__next || home.nextSibling; list.insertBefore(home, more); }
  }
  // .pj-tabs[data-new="off"] drops "+ Nowe" (platform screens); [data-side-tip] names the panel button ("Pokaż kategorie usług")
  function buildTabs() {
    if (!tabsEl) return;
    var sideTip = tabsEl.getAttribute('data-side-tip') || 'Pokaż panel projektu';
    tabsEl.innerHTML = '<button class="pj-icon-btn nav-toggle" type="button" aria-label="Menu TentaFlow" data-tip="Menu TentaFlow">' + icon('menu') + '</button>' +
      '<button class="pj-icon-btn" type="button" data-pj-toggle="side" aria-label="' + esc(sideTip) + '" data-tip="' + esc(sideTip) + '" data-kbd="Mod+\\">' + icon('panel-left') + '</button>' +
      '<button class="pj-switch is-bar" type="button" data-pj-switch aria-haspopup="dialog" aria-expanded="false" aria-label="Przełącz projekt" data-tip="Przełącz projekt" hidden></button>' +
      '<div class="pj-tabs-list" role="tablist" aria-label="Moduły projektu i otwarte karty"></div><span class="pj-tabs-spacer"></span>' +
      '<button class="pj-icon-btn" type="button" data-palette-open aria-label="Szukaj i przejdź" data-tip="Projekt, moduł, zadanie po kluczu, klient, komenda" data-kbd="Mod+K">' + icon('search') + '</button>' +
      (tabsEl.getAttribute('data-new') === 'off' ? '' : '<button class="btn btn-ghost btn-sm pj-tabs-new" type="button" data-menu="new" data-menu-align="end" aria-haspopup="menu">' + icon('plus') + '<span class="pj-new-t">Nowe</span></button>') +
      '<button class="pj-icon-btn" type="button" data-pj-toggle="ctx" aria-label="Pokaż panel kontekstu" data-tip="Pokaż panel kontekstu" data-kbd="Mod+Shift+\\">' + icon('panel-right') + '</button>';
    tabPage = doc.createElement('div');
    tabPage.className = 'pj-tabpage';
    tabPage.setAttribute('role', 'tabpanel');
    work.appendChild(tabPage);
    var initial = (tabsEl.getAttribute('data-tabs') || '').split(',').filter(Boolean).map(function (r) { return { ref: r }; });
    S.tabs = (saved.tabs || initial).map(tabOf).filter(Boolean);
    S.active = saved.active && S.tabs.some(function (t) { return t.id === saved.active; }) ? saved.active : 'home';
    renderTabs();
    showTab();
    // the strip is built before the panels get their widths, and a loaded font changes the tab widths
    if (window.ResizeObserver) new ResizeObserver(fitTabs).observe(tabsEl);
    if (doc.fonts && doc.fonts.ready) doc.fonts.ready.then(fitTabs);
  }
  // the title and icon of the screen's own tab, set by a scene (P07 Harmonogram); not stored, the scene sets it on every load
  function setHomeTab(o) {
    if (o.title) homeTab.title = o.title;
    // sections: views of one platform screen, shown like the modules of a project; compact = a phone hides their row (an open editor)
    if (o.sections) {
      homeTab.sections = o.sections; homeTab.section = o.section;
      tabsEl.classList.add('has-sect'); tabsEl.classList.toggle('is-compact', !!o.compact);
      var n = $('.pj-tabs-name', tabsEl);
      if (!n) { n = doc.createElement('b'); n.className = 'pj-tabs-name'; tabsEl.insertBefore(n, $('.pj-tabs-list', tabsEl)); tabsEl.addEventListener('click', function (e) { var b = e.target.closest('[data-sect]'); if (!b) return; e.stopPropagation(); S.active = 'home'; showTab(); homeTab.sections.filter(function (t) { return t.key === b.getAttribute('data-sect'); })[0].run(); }, true); }
      n.textContent = homeTab.title;
    }
    if (o.icon) homeTab.icon = o.icon;
    renderTabs();
  }
  function persistTabs() { persist({ tabs: S.tabs.map(function (t) { return t.ref ? { ref: t.ref } : { id: t.id, icon: t.icon, title: t.title, href: t.href }; }), active: S.active }); }
  function showTab() {
    root.setAttribute('data-tab', S.active === 'home' ? 'home' : 'other');
    if (S.active === 'home') { tabPage.innerHTML = ''; return; }
    var t = S.tabs.filter(function (x) { return x.id === S.active; })[0];
    if (!t) return;
    var own = rendererOf(t);
    if (own) { tabPage.innerHTML = ''; own(tabPage, t); }
    else if (t.ref) renderEntityPage(tabPage, t.ref);
    else tabPage.innerHTML = '<div class="pj-page-inner"><div class="pj-empty">' + icon(t.icon) + '<b>' + esc(t.title) + '</b><span>Ten widok otwiera się jako osobny ekran.</span><div class="pj-actions"><a class="btn btn-primary btn-sm" href="' + esc(t.href) + '">' + icon('external') + 'Przejdź do ekranu</a></div></div></div>';
    tabPage.scrollTop = 0;
  }
  function openTab(spec) {
    var t = tabOf(spec);
    if (!t) { toast('Ten element nie ma widoku w tym zestawie', { tone: 'info' }); return; }
    if (!S.tabs.some(function (x) { return x.id === t.id; })) S.tabs.push(t);
    activateTab(t.id);
  }
  function activateTab(id) {
    S.active = id;
    renderTabs(); showTab(); persistTabs();
    closeMenu(); hidePeek();
    var a = $('.pj-tab.active', tabsEl);
    if (a && a.scrollIntoView) a.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    if (id === 'home') tables.forEach(function (t) { t.fit(); });
    emit('tab', id);
  }
  function closeTab(id) {
    var i = S.tabs.map(function (t) { return t.id; }).indexOf(id);
    if (i < 0) return;
    S.tabs.splice(i, 1);
    if (S.active === id) S.active = S.tabs[i - 1] ? S.tabs[i - 1].id : 'home';
    activateTab(S.active);
  }

  // =============================================================================
  // Entity views: the context panel and tab pages share them (tabs of an element)
  // =============================================================================
  function propsHtml(rows) { return '<dl class="pj-props">' + rows.filter(function (r) { return r && r[1] !== undefined && r[1] !== null && r[1] !== ''; }).map(function (r) { return '<dt>' + esc(r[0]) + '</dt><dd>' + r[1] + '</dd>'; }).join('') + '</dl>'; }
  function secTitle(label, ic, n, right) { return '<div class="pj-sec-title">' + (ic ? icon(ic) : '') + esc(label) + (n !== undefined && n !== null ? '<span class="n">' + n + '</span>' : '') + (right ? '<span class="pj-spacer"></span>' + right : '') + '</div>'; }
  function backportHtml(t) {
    if (!t.backport) return '';
    var ST = { scalone: ['ok', 'scalone'], review: ['info', 'w review'], testy: ['info', 'w testach'], 'w-toku': ['warn', 'w toku'], 'do-zrobienia': ['muted', 'do zrobienia'], wydane: ['ok', 'wydane'] };
    return '<section>' + secTitle('Backport', 'git-branch') + '<table class="pj-matrix"><thead><tr><th>Linia</th><th>Stan</th><th>Wydanie</th></tr></thead><tbody>' +
      Object.keys(t.backport).map(function (l) { var s = ST[t.backport[l]] || ['muted', t.backport[l]], rel = (t.fixIn || []).filter(function (v) { return v.indexOf(l + '.') === 0; })[0]; return '<tr><td class="pj-key">' + l + '</td><td>' + st(s[0], s[1]) + (l === '2.4' && t.mr ? ' <button class="pj-key" type="button" data-open-tab="mr:' + t.mr + '">' + esc(D.mr(t.mr).num) + '</button>' : '') + '</td><td>' + (rel ? '<button class="pj-link" type="button" data-entity="release:' + rel + '">' + rel + '</button>' : '<span class="pj-muted">-</span>') + '</td></tr>'; }).join('') + '</tbody></table></section>';
  }
  function mrHtml(m) {
    if (!m) return '';
    return '<div class="pj-box"><div class="pj-box-title">' + icon('git-pr') + '<button class="pj-link" type="button" data-open-tab="mr:' + m.id + '">' + esc(m.num) + '</button> ' + esc(m.title) + '</div>' +
      '<div class="pj-box-text">' + esc(m.source) + ' → ' + esc(m.target) + ' · ' + m.commits + ' ' + plural(m.commits, 'commit', 'commity', 'commitów') + ' · review: ' + esc(personName(m.review)) + ' (' + esc(m.reviewState) + ')</div>' +
      '<div class="pj-box-acts">' + m.checks.map(function (c) { return st(c[1] === 'ok' ? 'ok' : 'bad', c[0], c[1] === 'ok' ? 'check' : 'x'); }).join('') + '</div></div>';
  }
  var VIEWS = {
    task: function (t) {
      var tabs = [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        var out = procHtml({ proc: t.proc, step: t.step, who: t.who, due: t.due, note: t.stepNote });
        out += propsHtml([['Typ', typeBadge(t.type)], ['Waga', t.sev ? esc(t.sev) : ''], ['Priorytet', t.prio ? prio(t.prio) + (t.resolves ? ' <span class="pj-muted">najwyższy z powiązanych zgłoszeń</span>' : '') : ''],
          ['Kto', who(t.who)], ['Moduł', esc(t.module || '')], ['Sprint', esc(t.sprint || '')], ['Termin', t.due ? F.date(t.due) : ''], ['Trafi do', (t.fixIn || []).map(function (v) { return '<button class="pj-link" type="button" data-entity="release:' + v + '">' + v + '</button>'; }).join(', ')], ['Poufne', t.conf ? confBadge() : '']]);
        if (t.desc) out += '<section>' + secTitle('Opis', 'file-text') + '<div class="pj-prose"><p>' + esc(t.desc) + '</p></div></section>';
        if (t.resolves) out += '<section>' + secTitle('Rozwiązuje zgłoszenia', 'briefcase', t.resolves.length) + t.resolves.map(function (k) { return rowHtml('ticket:' + k); }).join('') + '</section>';
        if (t.closes) out += '<section>' + secTitle('Zamyka znaleziska', 'shield', t.closes.length) + t.closes.map(function (k) { return rowHtml('finding:' + k); }).join('') + '</section>';
        out += backportHtml(t);
        return out;
      } }];
      if (t.mr || t.branch) tabs.push({ id: 'kod', label: 'Kod', render: function () {
        var m = t.mr && D.mr(t.mr), out = propsHtml([['Gałąź', '<span class="pj-key">' + esc(t.branch || '') + '</span>'], ['Repozytorium', '<span class="pj-key">gitlab.solutio.pl/dcim/nextapp</span>'], ['Pipeline', t.pipeline ? st(t.pipeline === 'failed' ? 'bad' : 'ok', t.pipeline === 'failed' ? 'czerwony' : 'zielony') : '']]);
        if (m) out += mrHtml(m);
        if (t.key === 'NA-231') out += mrHtml(D.mr('mr-476'));
        return out;
      } });
      tabs.push({ id: 'historia', label: 'Historia', render: function () { return historyHtml([[t.created + 'T09:00', 'utworzone', 'ak'], [t.created + 'T11:20', 'krok: ' + stepLabel(t.proc, t.step), t.who]]); } });
      return { type: D.typeLabel[t.type], icon: TYPE_ICON[t.type], key: t.key, title: t.title, conf: t.conf, tabs: tabs };
    },
    ticket: function (t) {
      var c = D.client(t.client), plan = D.plans[D.contract(c.contract).plan];
      return { type: 'Zgłoszenie klienta', icon: 'briefcase', key: t.key, title: t.title, sub: prio(t.p) + '<span>' + esc(c.name) + '</span>' + st(RISK_ST[t.risk][0], RISK_ST[t.risk][1]), tabs: [
        { id: 'zegary', label: 'Zegary', render: function () {
          var out = clockCards(t);
          var r = t.clocks.resolve;
          if (r && r.paused) out += '<div class="pj-box"><div class="pj-box-title">' + icon('pause') + 'Pauza od ' + F.dt(r.paused.since) + '</div><div class="pj-box-text">' + esc(r.paused.reason) + ' · strona: ' + esc(r.paused.side) + '. Pauza strony klienta zatrzymuje zegar zgodnie z planem ' + esc(plan.name) + '; termin rozwiązania jest wstrzymany (zostało ' + F.dur(r.paused.left, r.cal) + '), a po wznowieniu liczy się z kalendarza: wznowione teraz dałoby termin ' + F.dt(r.paused.resumeDue) + '.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-toast="Przypomnienie wysłane e-mailem do Tomasza Grabowskiego">' + icon('mail') + 'Przypomnij klientowi</button><button class="btn btn-sm" type="button" data-toast="Pauza zakończona, zegar rozwiązania liczy dalej" data-toast-undo>' + icon('play') + 'Zakończ pauzę</button></div></div>';
          if (t.recommendation) out += '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Poprawka po terminie</div><div class="pj-box-text">' + esc(t.recommendation) + '.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-window="poprawka">' + icon('rocket') + 'Zaplanuj poprawkę dla klienta</button></div></div>';
          if (t.risk === 'przekroczone') out += '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('x-circle') + 'Termin rozwiązania przekroczony</div><div class="pj-box-text">Eskalacja poszła e-mailem do PM (Anna Kowalska) i do kontaktu eskalacyjnego klienta. Przekroczenie trafi do raportu SLA.</div></div>';
          if (t.resolvedBy) out += '<section>' + secTitle('Rozwiązywane przez', 'link') + rowHtml('task:' + t.resolvedBy) + '</section>';
          out += procHtml({ proc: t.proc, step: t.step, who: t.who, due: r && !r.na && r.due ? r.due.slice(0, 10) : null });
          return out;
        } },
        { id: 'szczegoly', label: 'Szczegóły', render: function () {
          return propsHtml([['Klient', '<button class="pj-link" type="button" data-entity="client:' + c.id + '">' + esc(c.name) + '</button>'], ['Umowa', esc(c.contract) + ' · ' + esc(plan.name)], ['Priorytet', prio(t.p) + (t.pNote ? ' <span class="pj-muted">' + esc(t.pNote) + '</span>' : '')],
            ['Kanał', esc({ email: 'e-mail', telefon: 'telefon', monitoring: 'monitoring' }[t.channel] || t.channel)], ['Zgłoszone', F.dt(t.reported)], ['Koordynator', who(t.coordinator)], ['Prowadzi', who(t.who)], ['Krok', esc(stepLabel(t.proc, t.step))],
            ['Obejście', t.workaroundText ? esc(t.workaroundText) : ''], ['Kalendarz', esc(D.calendars[(t.clocks.resolve || {}).cal || '24/7'].label)]]) +
            '<div class="pj-actions"><button class="btn btn-sm" type="button" data-toast="E-mail z aktualizacją wysłany do klienta (kontakt techniczny)">' + icon('mail') + 'Wyślij aktualizację e-mailem</button></div>';
        } },
        { id: 'historia', label: 'Historia', render: function () {
          var ev = [[t.reported, 'zgłoszenie przyjęte (' + ({ email: 'e-mail', telefon: 'telefon', monitoring: 'monitoring' }[t.channel] || '') + ')', t.coordinator]];
          ['reaction', 'workaround'].forEach(function (k) { var x = t.clocks[k]; if (x && x.met) ev.push([x.met.at, x.label.toLowerCase() + ' dotrzymana', x.met.by]); });
          if (t.clocks.resolve && t.clocks.resolve.paused) ev.push([t.clocks.resolve.paused.since, 'pauza: ' + t.clocks.resolve.paused.reason, t.coordinator]);
          return historyHtml(ev);
        } }
      ] };
    },
    finding: function (f) {
      var canDecide = D.me === 'jm';
      return { type: 'Znalezisko', icon: 'shield', key: f.key, title: f.title, conf: f.conf, sub: st(SEV_TONE[f.sev], f.sev + (f.cvss ? ' · CVSS ' + String(f.cvss).replace('.', ',') : '')) + (f.exploited ? st('bad', 'aktywnie wykorzystywana') : ''), tabs: [
        { id: 'szczegoly', label: 'Szczegóły', render: function () {
          var out = propsHtml([['Źródło', esc(f.source)], ['Komponent', esc(f.component)], ['CVE', f.cve ? esc(f.cve + ' (' + f.cveNote + ')') : ''], ['EPSS', f.epss || ''], ['KEV', f.kev === false ? 'nie' : f.exploited ? 'aktywnie wykorzystywana' : ''],
            ['Linie', (f.lines || []).join(', ')], ['Termin naprawy', f.due ? F.date(f.due) : ''], ['Stan', esc(f.state)]]);
          if (f.vex && f.vex.by) out += '<div class="pj-box is-agent"><div class="pj-box-title">' + icon('bot') + 'Propozycja VEX: ' + esc(f.vex.status) + '</div><div class="pj-box-text">' + esc(f.vex.justification) + ' · zaproponował ' + esc(personName(f.vex.by)) + ' (model lokalny). Decyzja należy do funkcji Security.</div>' +
            '<div class="pj-box-acts"><button class="btn btn-sm btn-primary" type="button"' + (canDecide ? ' data-toast="VEX przyjęty, bramka bezpieczeństwa przeliczona" data-toast-undo' : ' aria-disabled="true" data-tip="Wymaga funkcji Security"') + '>' + icon('check') + 'Przyjmij</button><button class="btn btn-sm" type="button"' + (canDecide ? ' data-toast="Propozycja odrzucona, znalezisko wraca do triage" data-toast-undo' : ' aria-disabled="true" data-tip="Wymaga funkcji Security"') + '>Odrzuć</button></div></div>';
          if (f.blocksGate) out += '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Blokuje bramkę bezpieczeństwa ' + esc(f.blocksGate) + '</div><div class="pj-box-text">Bramka czeka: 1 High bez decyzji.</div></div>';
          if (f.fix) out += '<section>' + secTitle('Poprawka', 'link') + rowHtml('task:' + f.fix) + '</section>';
          return out;
        } }
      ] };
    },
    psirt: function (p) {
      return { type: 'Sprawa PSIRT', icon: 'shield-alert', key: p.key, title: p.title, conf: true, sub: confBadge() + (p.exploited ? st('bad', 'aktywnie wykorzystywana') : ''), tabs: [
        { id: 'zegar', label: 'Zegar CRA', render: function () {
          var out = '<div class="pj-clocks">' + Object.keys(p.clocks).map(function (k) { var d = p.clocks[k]; return '<div class="pj-clock-card"><span class="pj-clock-l">' + esc(d.label) + '</span>' + clock(d) + '<span class="due">' + (d.receipt ? esc(d.receipt) : 'termin ' + F.dt(d.due)) + '</span></div>'; }).join('') + '</div>';
          if (p.proc) out += procHtml({ proc: p.proc, step: p.step, who: p.lead, due: p.clocks.report ? p.clocks.report.due.slice(0, 10) : null });
          return out;
        } },
        { id: 'szczegoly', label: 'Szczegóły', render: function () {
          return propsHtml([['Prowadzi', who(p.lead)], ['CVE', esc(p.cve || '')], ['Powzięcie wiedzy', p.awareness ? F.dt(p.awareness) : 'ocena w toku'], ['Koordynator', esc(p.coordinator || '')],
            ['Linie', p.lines ? Object.keys(p.lines).map(function (l) { return l + ': ' + esc(p.lines[l]); }).join('<br>') : ''], ['Inne produkty', esc(p.otherProducts || '')], ['Zadanie', p.task ? '<button class="pj-link" type="button" data-open-tab="task:' + p.task + '">' + p.task + '</button>' : '']]);
        } },
        { id: 'klienci', label: 'Klienci', render: function () {
          return p.notify ? '<table class="pj-matrix"><thead><tr><th>Klient</th><th>Wersja</th><th>Powiadomienie</th></tr></thead><tbody>' + p.notify.map(function (n) { return '<tr><td>' + esc(clientName(n.client)) + '</td><td class="pj-key">' + n.version + '</td><td>' + st(/wysłane/.test(n.state) ? 'ok' : 'warn', n.state) + '</td></tr>'; }).join('') + '</tbody></table>' : '<div class="pj-empty">' + icon('users') + '<b>Brak klientów do powiadomienia</b><span>Sprawa jest na etapie oceny.</span></div>';
        } }
      ] };
    },
    release: function (r) {
      var tasks = D.tasks.filter(function (t) { return (t.fixIn || []).indexOf(r.v) >= 0; });
      return { type: 'Wydanie ' + r.type, icon: 'rocket', key: r.v, title: (r.product === 'tentaflow' ? 'TentaFlow ' : 'NextApp ') + r.v, sub: st(r.state === 'wydane' ? 'ok' : 'info', r.state) + (r.planned ? '<span>planowane ' + F.date(r.planned) + '</span>' : ''), tabs: [
        { id: 'bramki', label: 'Bramki', n: r.gates ? r.gates.length : null, render: function () {
          if (!r.gates) return propsHtml([['Wydane', r.released ? F.date(r.released) : ''], ['Linia', r.line], ['Kanał', r.channel || 'stabilny'], ['Uwagi', esc(r.note || '')]]);
          return '<div>' + r.gates.map(function (g) { var s = GATE_ST[g.state]; return '<div class="pj-row" style="cursor:default">' + '<span class="cell-ico">' + icon(g.state === 'ok' ? 'check-circle' : g.state === 'czeka' ? 'hourglass' : 'circle-dot') + '</span><span class="cell-2"><span class="cell-title">' + esc(g.label) + '</span><span class="cell-sub">' + esc(g.note) + '</span></span><span class="pj-row-meta">' + st(s[0], s[1]) + '</span></div>'; }).join('') + '</div>' +
            '<div class="pj-actions"><button class="btn btn-primary btn-sm" type="button"' + (D.me === 'kd' && r.v !== '2.5.0' ? ' data-toast="Wydanie zatwierdzone"' : ' aria-disabled="true" data-tip="' + (D.me === 'kd' ? 'Bramki muszą być spełnione' : 'Wymaga funkcji Release Manager') + '"') + '>' + icon('check') + 'Zatwierdź wydanie</button><a class="btn btn-sm" href="p08-wydania.html">' + icon('rocket') + 'Wydania</a></div>';
        } },
        { id: 'zawartosc', label: 'Zawartość', n: tasks.length, render: function () { return tasks.length ? tasks.map(function (t) { return rowHtml('task:' + t.key); }).join('') : '<div class="pj-empty">' + icon('board') + '<b>Brak zadań</b></div>'; } },
        { id: 'instalacje', label: 'Instalacje', render: function () {
          var line = r.line, list = D.installs.filter(function (i) { return i.version.indexOf(line + '.') === 0; });
          return list.length ? list.map(function (i) { return rowHtml('install:' + i.id); }).join('') : '<div class="pj-empty">' + icon('server') + '<b>Nikt nie ma jeszcze tej linii</b></div>';
        } }
      ] };
    },
    mr: function (m) {
      return { type: m.provider === 'github' ? 'Pull request (GitHub)' : 'Merge request (GitLab)', icon: 'git-pr', key: m.num, title: m.title, tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        return mrHtml(m) + propsHtml([['Autor', who(m.author)], ['Review', who(m.review) + ' <span class="pj-muted">' + esc(m.reviewState) + '</span>'], ['Stan', st(m.state === 'scalone' ? 'ok' : 'info', m.state)], ['Zadanie', m.task ? '<button class="pj-link" type="button" data-open-tab="task:' + m.task + '">' + m.task + '</button>' : '']]) +
          '<div class="pj-actions"><button class="btn btn-sm" type="button" data-toast="Otwieranie ' + esc(m.num) + ' w ' + (m.provider === 'github' ? 'GitHub' : 'GitLab') + ' (poza mockupem)" data-toast-tone="info">' + icon('external') + 'Otwórz w ' + (m.provider === 'github' ? 'GitHub' : 'GitLab') + '</button></div>';
      } }] };
    },
    item: function (it, o) { return itemView(it, o); }
  };
  function genericView(info) {
    var e = info.e, rows = [];
    if (info.kind === 'person' || info.kind === 'agent') return { type: info.label, icon: info.icon, title: info.title, tabs: [{ id: 'profil', label: 'Profil', render: function () {
      var mine = D.tasks.filter(function (t) { return t.who === e.id && ['gotowe', 'wydanie'].indexOf(t.step) < 0 && t.type !== 'epic'; });
      return '<div class="pj-who">' + avatar(e.id, { size: 'lg' }) + '<span><b>' + esc(e.name) + '</b><br><span class="pj-muted">' + esc(e.kind === 'agent' ? e.model + ' (lokalny)' : e.functions.join(', ')) + '</span></span></div>' +
        propsHtml(e.kind === 'agent' ? [['Funkcja', esc(e.fn)], ['Decyzje', 'zawsze zatwierdza człowiek']] : [['Obciążenie', e.load + '%'], ['Nieobecność', esc(e.absence || 'brak')], ['E-mail', esc(e.email)], ['Uwagi', esc(e.note || '')]]) +
        '<section>' + secTitle('Zadania w toku', 'board', mine.length) + (mine.map(function (t) { return rowHtml('task:' + t.key); }).join('') || '<div class="pj-muted">Brak zadań w toku.</div>') + '</section>';
    } }] };
    if (info.kind === 'client') rows = [['Umowa', esc(e.contract)], ['Plan SLA', esc(D.plans[D.contract(e.contract).plan].name)], ['SLA ostatnio', esc(e.slaLast.month + ': ' + e.slaLast.value)]].concat(e.contacts.map(function (c) { return ['Kontakt ' + c.role, esc(c.name)]; }));
    else if (info.kind === 'env') rows = [['Adres', '<span class="pj-key">' + esc(e.url) + '</span>'], ['Wersja', esc(e.version)]].concat(e.accounts.map(function (a) { return ['Konto ' + a[0], '<span class="pj-key">' + esc(a[1]) + '</span> <button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(a[1]) + '" aria-label="Kopiuj login" data-tip="Kopiuj login">' + icon('copy') + '</button>']; }));
    else if (info.kind === 'round') rows = [['Wydanie', esc(e.release)], ['Środowisko', esc(e.env)], ['Prowadzi', who(e.lead)], ['Zdane', e.passed + ' z ' + e.total], ['Niezdane', String(e.failed)], ['Zablokowane', String(e.blocked)], ['Do retestu', String(e.retest)], ['Kryteria wyjścia', esc(e.exit)]];
    else if (info.kind === 'commitment') rows = [['Klient', esc(D.client(e.client).name)], ['Termin', e.due ? F.date(e.due) : 'stałe'], ['Stan', esc(e.state)], ['Zadanie', e.task ? '<button class="pj-link" type="button" data-open-tab="task:' + e.task + '">' + e.task + '</button>' : ''], ['Uwagi', esc(e.note || '')]];
    else if (info.kind === 'incident') rows = [['Stan', st('ok', e.state + ' ' + F.date(e.closed))], ['Prowadzi', who(e.lead)], ['Wykrycie', F.dt(e.detected)], ['Powzięcie wiedzy', F.dt(e.awareness.at)]].concat(Object.keys(e.clocks).map(function (k) { var c = e.clocks[k]; return [c.label, clock(c) + ' <span class="pj-key">' + esc(c.receipt) + '</span>']; }));
    else if (info.kind === 'risk') rows = [['Poziom', e.level === 'high' ? 'wysokie' : 'średnie'], ['Właściciel', who(e.owner)], ['Dotyczy', e.ref ? '<button class="pj-link" type="button" data-entity="' + e.ref + '">' + esc((entityInfo(e.ref) || {}).title || e.ref) + '</button>' : '']];
    else if (info.kind === 'project') rows = [['Szablon', esc(D.types[e.template].label)], ['Klucz', esc(e.key || '-')], ['Klient', e.client ? esc(D.client(e.client).name) : ''], ['Repozytorium', e.repo ? '<span class="pj-key">' + esc(e.repo.url) + '</span>' : ''], ['Następne', esc(e.next || '')], ['Moduły', e.modules.length + ' włączonych']];
    else rows = [['Opis', esc(info.sub)]];
    return { type: info.label, icon: info.icon, key: info.key, title: info.title, tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () { return propsHtml(rows) + (info.screen ? '<div class="pj-actions"><a class="btn btn-sm" href="' + info.screen + '">' + icon('arrow-r') + 'Przejdź do ekranu</a></div>' : ''); } }] };
  }
  function historyHtml(ev) {
    return '<div>' + ev.map(function (x) { return '<div class="pj-row" style="cursor:default;min-height:36px">' + avatar(x[2], { size: 'sm' }) + '<span class="cell-2"><span class="cell-title" style="font-weight:500;font-size:12px">' + esc(x[1]) + '</span><span class="cell-sub">' + F.dt(x[0]) + ' · ' + esc(personName(x[2])) + '</span></span></div>'; }).join('') + '</div>';
  }

  // ----- Data element: Streszczenie / Podgląd / Fragmenty / Graf / Historia / Użycie -----
  var REPO_TREE = [
    ['.gitlab-ci.yml', 0], ['README.md', 0], ['docs/', 1, 41], ['deploy/', 1, 12], ['src/', 1, 2914, [
      ['NextApp.Api/', 1, 486, [['Controllers/', 1, 38], ['Reports/', 1, 26, [['ReportExportController.cs', 0], ['ReportScopeFilter.cs', 0]]], ['Program.cs', 0]]],
      ['NextApp.Import.Opc/', 1, 74, [['OpcImportJob.cs', 0, 0, null, 'NA-231'], ['BatchWriter.cs', 0, 0, null, 'NA-231'], ['OpcFieldMap.cs', 0]]],
      ['NextApp.Rack/', 1, 312], ['NextApp.Emi/', 1, 188], ['NextApp.Web/', 1, 1854, [['wwwroot/', 1, 1712], ['package.json', 0]]]]],
    ['tests/', 1, 431], ['openapi.yaml', 0]
  ];
  function treeHtml(nodes, depth) {
    return nodes.map(function (n) {
      var pad = 'padding-left:' + (8 + depth * 16) + 'px', isDir = n[1] === 1, kids = n[3];
      return '<div class="pj-row" style="min-height:28px;' + pad + '" ' + (isDir ? 'data-toast="Katalog ' + esc(n[0]) + ': ' + (n[2] || 0) + ' plików w indeksie" data-toast-tone="info"' : 'data-toast="Plik ' + esc(n[0]) + ' w podglądzie repozytorium (poza mockupem)" data-toast-tone="info"') + ' role="button" tabindex="0">' +
        icon(isDir ? (kids ? 'folder-open' : 'folder') : 'file-code') + '<span class="cell-title" style="font-weight:500;font-size:12px;flex:1">' + esc(n[0]) + '</span>' + (n[4] ? '<button class="pj-key" type="button" data-open-tab="task:' + n[4] + '">' + n[4] + '</button>' : '') + (isDir ? '<span class="pj-muted pj-num" style="font-size:11px">' + F.int(n[2] || 0) + '</span>' : '') + '</div>' + (kids ? treeHtml(kids, depth + 1) : '');
    }).join('');
  }
  function sentences(text) { return String(text || '').split(/(?<=[.!?])\s+(?=[A-ZĄĆĘŁŃÓŚŹŻ0-9])/).filter(Boolean); }
  function fragmentsOf(it) {
    var out = [], sents = sentences(it.summary), ch = it.chapters || [];
    if (it.id === 'd-spec') {
      return [
        ['str. 41 · 5. Import OPC', 'Import przyjmuje arkusze XLSX i CSV z eksportu serwerów OPC UA. Wiersze są dzielone na paczki po 50 000 i zapisywane w jednej transakcji na paczkę; postęp zapisuje się po każdej paczce.'],
        ['str. 43 · 5.2 Limity', 'Import do 200 000 wierszy musi zakończyć się w mniej niż 6 minut na serwerze referencyjnym. Przekroczenie limitu pamięci kończy zadanie z komunikatem i numerem ostatniej zapisanej paczki.'],
        ['str. 18 · 3.4 Nakładka Góra szafy', 'Kafelki mocy pokazują bieżącą moc czynną i pozorną szafy (kW, kVA) z odczytów EMI, odświeżane co 30 sekund.'],
        ['str. 27 · 4.1 Role', 'Rola Audytor ma dostęp tylko do odczytu do wszystkich modułów poza ustawieniami systemowymi. Eksport raportów wymaga zakresu reports.export.'],
        ['str. 64 · 6.3 Zatwierdzanie', 'Procedura zmiany wymaga dwóch zatwierdzeń: kierownika serwerowni i właściciela systemu. Data końca nie może być wcześniejsza niż data początku.'],
        ['str. 88 · 7.1 Wydajność', 'Odświeżenie widoku szafy z 42 urządzeniami poniżej 2 sekund przy 50 jednoczesnych użytkownikach.'],
        ['str. 102 · 8. API raportów v3', 'Endpointy /api/v3/reports zwracają raport w JSON, CSV lub PDF. Eksport zbiorczy sprawdza zakres dla każdego raportu osobno.'],
        ['str. 171 · Załącznik B', 'Pole OPC NodeId mapuje się na identyfikator punktu pomiarowego; BrowseName na nazwę wyświetlaną urządzenia.']
      ];
    }
    sents.forEach(function (s, i) { out.push([(it.pages ? 'str. ' + (3 + i * 7) : it.minutes ? (i * 9) + ':' + ('0' + (i * 17 % 60)).slice(-2) : it.type === 'repo' ? ['README.md', 'src/NextApp.Import.Opc/OpcImportJob.cs', 'docs/architektura.md', 'deploy/Dockerfile'][i % 4] : 'fragment ' + (i + 1)) + (ch[i] ? ' · ' + ch[i] : ''), s]); });
    return out;
  }
  function itemPreview(it) {
    var ty = it.type;
    if (ty === 'repo') {
      return '<div class="pj-box"><div class="pj-box-title">' + icon('git-branch') + 'Gałąź <span class="pj-key">' + esc(it.branch) + '</span> @ <span class="pj-key">' + esc(it.commit) + '</span></div><div class="pj-box-text">' + esc(it.changed ? it.changed.text + ' · ' + it.changed.schedule : '') + '</div>' +
        '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-menu="branch" data-ref="item:' + it.id + '">' + icon('git-branch') + 'Zmień gałąź</button><button class="btn btn-sm" type="button" data-toast="Synchronizacja ' + esc(it.name) + ' rozpoczęta: 3 nowe commity od 10:05">' + icon('refresh') + 'Synchronizuj teraz</button></div></div>' +
        '<section>' + secTitle('Pliki', 'folder', F.int(it.files)) + '<div class="pj-box" style="padding:4px">' + (it.id === 'd-repo' ? treeHtml(REPO_TREE, 0) : treeHtml([['README.md', 0], ['docs/', 1, it.files - 3], ['mkdocs.yml', 0]], 0)) + '</div></section>';
    }
    if (ty === 'pdf' || ty === 'docx' || ty === 'scan' || ty === 'pptx') {
      var pages = it.id === 'd-spec'
        ? [['NextApp 2.5', 'Specyfikacja funkcjonalna', 'Solutio sp. z o.o. · wersja 1.4 · 20.11.2026'], ['Spis treści', (it.chapters || []).join('\n'), ''], ['5. Import OPC', 'Import przyjmuje arkusze XLSX i CSV z eksportu serwerów OPC UA. Wiersze są dzielone na paczki po 50 000 i zapisywane w jednej transakcji na paczkę.\n5.1 Mapowanie pól: NodeId, BrowseName, wartość, znacznik czasu.\n5.2 Limity: do 200 000 wierszy w mniej niż 6 minut.', 'str. 41 z 184']]
        : [[it.name.replace(/\.\w+$/, ''), sentences(it.summary)[0] || '', ''], ['', sentences(it.summary).slice(1).join('\n'), 'str. 2']];
      return '<div style="display:flex;flex-direction:column;gap:12px">' + pages.map(function (pg, i) {
        return '<div style="background:var(--text);color:var(--bg);border-radius:4px;padding:' + (i === 0 ? '34px 26px' : '22px 24px') + ';box-shadow:var(--shadow);min-height:' + (i === 0 ? 220 : 180) + 'px;font-size:11px;line-height:1.6">' +
          (pg[0] ? '<div style="font-size:' + (i === 0 ? 20 : 14) + 'px;font-weight:800;margin-bottom:8px">' + esc(pg[0]) + '</div>' : '') + esc(pg[1]).replace(/\n/g, '<br>') + (pg[2] ? '<div style="margin-top:16px;color:var(--text-3)">' + esc(pg[2]) + '</div>' : '') + '</div>';
      }).join('') + '<div class="pj-muted" style="font-size:11px;text-align:center">' + (it.pages ? 'Podgląd ' + pages.length + ' z ' + it.pages + ' stron' : '') + (ty === 'scan' && it.error ? ' · strona 7 uszkodzona' : '') + '</div></div>';
    }
    if (ty === 'xlsx') return '<table class="pj-matrix"><thead><tr><th>ID</th><th>Wymaganie</th><th>Stan</th></tr></thead><tbody>' + ['V1.2.1', 'V2.1.1', 'V3.4.2', 'V4.1.3', 'V5.3.4', 'V8.3.1'].map(function (k, i) { return '<tr><td class="pj-key">' + k + '</td><td>' + ['Uwierzytelnianie komponentów', 'Hasła co najmniej 12 znaków', 'Ciasteczka z atrybutem Secure', 'Kontrola dostępu po stronie serwera', 'Kodowanie wyjścia HTML', 'Dane wrażliwe poza logami'][i] + '</td><td>' + st(i === 3 ? 'warn' : 'ok', i === 3 ? 'częściowo' : 'spełnione') + '</td></tr>'; }).join('') + '</tbody></table><div class="pj-muted" style="font-size:11px">Pierwsze wiersze arkusza</div>';
    if (ty === 'audio') return '<div class="pj-box"><div class="pj-box-title">' + icon('audio') + esc(it.minutes + ' min') + ' · transkrypcja lokalna</div><div style="display:flex;align-items:end;gap:2px;height:40px;margin:10px 0">' + Array.apply(null, Array(60)).map(function (_, i) { return '<i style="flex:1;background:var(--accent-1);opacity:.7;height:' + (20 + ((i * 37) % 80)) + '%;border-radius:1px"></i>'; }).join('') + '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-toast="Odtwarzanie nagrania (poza mockupem)" data-toast-tone="info">' + icon('play') + 'Odtwórz</button></div></div>' +
      '<div class="pj-prose">' + sentences(it.summary).map(function (s, i) { return '<p><span class="pj-key">' + (i * 9) + ':' + ('0' + (i * 17 % 60)).slice(-2) + '</span> ' + esc(s) + '</p>'; }).join('') + '</div>';
    if (ty === 'web') return '<div>' + ['Start', 'Widok szafy', 'Import OPC', 'Raporty', 'Procedury zmiany', 'Administracja', 'API'].map(function (pgn, i) { return '<div class="pj-row" style="min-height:32px;cursor:default">' + icon('globe') + '<span class="cell-title" style="font-weight:500;font-size:12px;flex:1">' + pgn + '</span>' + st(it.state === 'blad' ? 'bad' : i < 4 ? 'ok' : 'info', it.state === 'blad' ? '401' : i < 4 ? 'gotowa' : 'wektory') + '</div>'; }).join('') + '</div><div class="pj-muted" style="font-size:11px">' + esc((it.sitePages || 7) + ' stron w serwisie') + '</div>';
    if (ty === 'api') return '<div>' + ['GET /api/v3/racks', 'GET /api/v3/racks/{id}/power', 'POST /api/v3/import/opc', 'GET /api/v3/import/opc/{job}', 'GET /api/v3/reports', 'POST /api/v3/reports/export', 'GET /api/v3/changes'].map(function (ep) { var p = ep.split(' '); return '<div class="pj-row" style="min-height:30px;cursor:default"><span class="pj-label" style="min-width:42px;justify-content:center">' + p[0] + '</span><span class="pj-key" style="flex:1">' + esc(p[1]) + '</span></div>'; }).join('') + '</div><div class="pj-muted" style="font-size:11px">' + (it.endpoints || 0) + ' endpointów</div>';
    if (ty === 'archive') { var kids = D.items.filter(function (x) { return x.archive === it.id; }); return secTitle('Rozpakowane elementy', 'archive', kids.length) + kids.map(function (k) { return rowHtml('item:' + k.id); }).join(''); }
    if (ty === 'image') return '<div style="aspect-ratio:16/10;border-radius:var(--radius);background:linear-gradient(135deg,var(--bg-card-hover),var(--bg-3));display:grid;place-items:center;color:var(--text-3)">' + icon('image', 'icon-xl') + '</div>';
    if (ty === 'note') return '<div class="pj-prose">' + sentences(it.summary).map(function (s) { return '<p>' + esc(s) + '</p>'; }).join('') + '</div>';
    return '<div class="pj-empty">' + icon('eye') + '<b>Brak podglądu</b><span>' + esc(it.skipReason || 'Ten format nie ma podglądu.') + '</span></div>';
  }
  function itemView(it, o) {
    o = o || {};
    var ty = itemTypeOf(it), s = ITEM_STATE[it.state] || ['muted', it.state];
    var stateHtml = st(s[0] + (it.state === 'przetwarzanie' ? ' busy' : ''), s[1]) + (it.state === 'przetwarzanie' ? '<span class="pj-muted">' + esc(it.stage) + ' · ' + it.progress + '%</span>' : '');
    var tabs = [
      { id: 'streszczenie', label: 'Streszczenie', render: function () {
        var out = '';
        if (it.error) out += '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('x-circle') + 'Błąd przetwarzania</div><div class="pj-box-text">' + esc(it.error.text) + '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-item-fix="' + it.id + '">' + icon(it.error.icon) + esc(it.error.action) + '</button><button class="btn btn-sm" type="button" data-item-retry="' + it.id + '">' + icon('refresh') + 'Przetwórz ponownie</button></div></div>';
        if (it.state === 'przetwarzanie' || it.state === 'czeka') out += '<div class="pj-box"><div class="pj-box-title">' + icon('hourglass') + (it.state === 'czeka' ? 'Czeka w kolejce' : 'Przetwarzanie: ' + esc(it.stage)) + '</div><div style="margin-top:8px" class="pj-progress"><i style="--p:' + ((it.progress || 0) / 100) + '"></i></div><div class="pj-box-text">Etapy: odczyt, fragmenty, wektory, graf.</div></div>';
        if (it.state === 'nieaktualne') out += '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('refresh') + 'Źródło się zmieniło</div><div class="pj-box-text">Element czeka na odświeżenie; do tego czasu Chat cytuje poprzednią wersję.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-item-retry="' + it.id + '">' + icon('refresh') + 'Odśwież teraz</button></div></div>';
        out += '<section>' + secTitle('Streszczenie', 'sparkles', null, '<button class="pj-link" type="button" data-copy="' + esc(it.summary) + '" data-copy-label="Streszczenie skopiowane">' + icon('copy', 'icon-sm') + ' Kopiuj</button>') + '<div class="pj-prose">' + sentences(it.summary).map(function (x) { return '<p>' + esc(x) + '</p>'; }).join('') + '</div>' +
          (it.coverage < 100 && it.state === 'gotowe' ? '<div class="pj-muted" style="font-size:11px;margin-top:6px">Streszczenie z ' + it.coverage + '% dokumentu</div>' : '') + '</section>';
        out += propsHtml([['Typ', icon(ty.icon, 'icon-sm') + ' ' + esc(ty.label + (it.ext ? ' ' + it.ext : ''))], ['Stan', stateHtml], ['Skąd', '<span class="pj-key">' + esc(it.from) + '</span>'], ['Dodano', F.date(it.added.at) + ' · ' + (it.added.by === 'auto' ? 'automat' : who(it.added.by, { size: 'sm' }))],
          ['Zmieniono', it.changed ? esc(it.changed.text) + '<span class="pj-muted">' + esc(it.changed.schedule) + '</span>' : ''], ['Rozmiar', sizeText(it)], ['Fragmenty', it.chunks ? F.int(it.chunks) : '-'],
          ['Etykiety', it.labels.map(function (l) { return '<span class="pj-label">' + esc(l) + '</span>'; }).join('') + '<button class="pj-icon-btn is-sm" type="button" data-menu="labels" data-ref="item:' + it.id + '" aria-label="Etykiety" data-tip="Zmień etykiety">' + icon('plus') + '</button>'],
          ['Poufne', it.conf ? confBadge() + '<span class="pj-muted">tylko model lokalny</span>' : '<span class="pj-muted">nie</span>'], ['Chat', it.inChat === false ? 'wykluczony z Chatu' : 'w zakresie Chatu'], ['Cytowany', it.cited ? it.cited + ' ' + plural(it.cited, 'raz', 'razy', 'razy') : '']]);
        return out;
      } },
      { id: 'podglad', label: 'Podgląd', render: function () { return itemPreview(it); } },
      { id: 'fragmenty', label: 'Fragmenty', n: it.chunks ? F.int(it.chunks) : null, render: function (host) {
        var frs = fragmentsOf(it), hl = o.highlight;
        host.innerHTML = '<label class="search-box pj-search" style="width:100%">' + icon('search') + '<input type="text" placeholder="Szukaj we fragmentach" aria-label="Szukaj we fragmentach" data-frag-filter></label>' +
          '<div data-frag-list>' + frs.map(function (f, i) { return '<div class="pj-box" data-frag="' + i + '" style="' + (hl === i ? 'border-color:var(--accent-1);box-shadow:0 0 0 1px var(--accent-1)' : '') + '"><div class="pj-sec-title" style="margin-bottom:4px">' + esc(f[0]) + '</div><div class="pj-box-text" style="margin:0">' + esc(f[1]) + '</div></div>'; }).join('') + '</div>' +
          '<div class="pj-muted" style="font-size:11px">Pokazano ' + frs.length + ' z ' + F.int(it.chunks || frs.length) + ' fragmentów</div>';
        var inp = $('[data-frag-filter]', host);
        inp.addEventListener('input', function () { var q = fold(inp.value.trim()); $$('[data-frag]', host).forEach(function (b) { b.hidden = !!q && fold(b.textContent).indexOf(q) < 0; }); });
        if (hl !== undefined) { var t = $('[data-frag="' + hl + '"]', host); if (t) setTimeout(function () { t.scrollIntoView({ block: 'center' }); }, 0); }
      } },
      { id: 'graf', label: 'Graf', render: function () {
        var ents = it.labels.concat(it.id === 'd-spec' ? ['Import OPC', 'Rola Audytor', 'API raportów v3', 'Góra szafy', 'Procedura zmiany'] : ['NextApp']).slice(0, 8);
        var facts = it.id === 'd-spec' ? [['Import OPC', 'dzieli na paczki', '50 000 wierszy'], ['Rola Audytor', 'ma dostęp', 'tylko do odczytu'], ['Eksport raportów', 'wymaga zakresu', 'reports.export'], ['Widok szafy', 'odświeża się w', '< 2 s'], ['Procedura zmiany', 'wymaga', 'dwóch zatwierdzeń']]
          : sentences(it.summary).slice(0, 3).map(function (s) { var w = s.split(' '); return [w.slice(0, 2).join(' '), w.slice(2, 4).join(' '), w.slice(4, 8).join(' ').replace(/[.,]$/, '')]; });
        return it.state === 'bez-grafu' || it.state === 'pominiete' || it.state === 'blad' ? '<div class="pj-empty">' + icon('graph') + '<b>Brak grafu</b><span>' + (it.state === 'bez-grafu' ? 'Element zaindeksowany bez ekstrakcji grafu (ustawienie projektu).' : 'Element nie został przetworzony.') + '</span></div>'
          : '<section>' + secTitle('Encje', 'graph', ents.length) + '<div class="pj-actions">' + ents.map(function (e) { return '<span class="pj-label">' + esc(e) + '</span>'; }).join('') + '</div></section>' +
            '<section>' + secTitle('Fakty', 'link', facts.length) + '<table class="pj-matrix"><tbody>' + facts.map(function (f) { return '<tr><td><b>' + esc(f[0]) + '</b></td><td class="pj-muted">' + esc(f[1]) + '</td><td>' + esc(f[2]) + '</td></tr>'; }).join('') + '</tbody></table></section>' +
            '<div class="pj-muted" style="font-size:11px">Źródło: TentaGraf projektu NextApp</div>';
      } },
      { id: 'historia', label: 'Historia', render: function () {
        var ev = [[it.added.at + 'T09:00', 'dodano (' + it.from + ')', it.added.by === 'auto' ? null : it.added.by]];
        if (it.state !== 'czeka') ev.push([it.added.at + 'T09:04', it.state === 'blad' ? 'przetwarzanie przerwane: ' + (it.error ? it.error.text : '') : it.state === 'pominiete' ? 'pominięte: ' + it.skipReason : 'przetworzono: ' + F.int(it.chunks) + ' fragmentów', null]);
        if (it.changed) ev.push([it.changed.at, it.changed.text, null]);
        return historyHtml(ev);
      } },
      { id: 'uzycie', label: 'Użycie', n: it.cited || null, render: function () {
        if (!it.cited) return '<div class="pj-empty">' + icon('message') + '<b>Jeszcze nie cytowany</b><span>Odpowiedzi Chatu i zadania, które go cytują, pojawią się tutaj.</span></div>';
        var qs = ['Jak działa import OPC przy dużych arkuszach?', 'Jakie role ma NextApp 2.5?', 'Co blokuje wydanie 2.5.0?', 'Jakie są wymagania wydajnościowe widoku szafy?', 'Jak eksportować raporty przez API?'];
        return secTitle('Odpowiedzi Chatu', 'message', it.cited) + qs.slice(0, Math.min(4, it.cited)).map(function (q, i) { return '<a class="pj-row" href="p18-chat.html"><span class="cell-ico">' + icon('message') + '</span><span class="cell-2"><span class="cell-title">' + esc(q) + '</span><span class="cell-sub">' + ['02.12', '01.12', '28.11', '27.11'][i] + ' · ' + esc(personName(['ak', 'pz', 'kd', 'mn'][i])) + '</span></span></a>'; }).join('') +
          (it.id === 'd-spec' ? '<section>' + secTitle('Zadania', 'board', 2) + rowHtml('task:NA-231') + rowHtml('task:NA-228') + '</section>' : '');
      } }
    ];
    return { type: 'Element danych · ' + ty.label + (it.ext ? ' ' + it.ext : ''), icon: ty.icon, title: it.name, conf: it.conf, sub: stateHtml + (it.conf ? confBadge() : ''), tabs: tabs };
  }
  function sizeText(it) {
    var parts = [];
    if (it.files) parts.push(F.int(it.files) + ' plików');
    if (it.pages) parts.push(it.pages + ' str.');
    if (it.sitePages) parts.push(it.sitePages + ' stron');
    if (it.minutes) parts.push(it.minutes + ' min');
    if (it.endpoints) parts.push(it.endpoints + ' endpointów');
    if (it.bytes) parts.push(F.bytes(it.bytes));
    return parts.join(' · ') || '-';
  }
  // ----- shared views of Kontakty and Sprzedaż (company, contact person, deal, offer, activity): one panel on every screen -----
  var ACT_KIND = { email: ['mail', 'e-mail'], meeting: ['users', 'spotkanie'], call: ['phone', 'telefon'], note: ['note', 'notatka'], task: ['check-square', 'zaplanowany krok'] };
  function contractsOfCompany(co) { return D.contracts.filter(function (c) { return (c.company || 'company:' + c.client) === 'company:' + co.id; }); }
  function roleRows(personId) {
    var rows = [];
    D.contracts.forEach(function (c) { (c.service ? c.service.contacts : []).forEach(function (x) { if (x.person === 'person:' + personId) rows.push(['contract:' + c.id, 'umowa ' + c.id, x.role]); }); });
    D.deals.forEach(function (d) { d.people.forEach(function (k) { if (k[0] === 'person:' + personId) rows.push(['deal:' + d.id, d.title, k[1]]); }); });
    return rows;
  }
  function companyView(co) {
    var ks = contractsOfCompany(co), persons = (co.persons || []).map(D.person).filter(Boolean), deals = D.deals.filter(function (d) { return d.company === 'company:' + co.id; });
    var projs = D.projects.filter(function (p) { return p.clientId === co.id; }), tickets = D.tickets.filter(function (t) { return t.client === co.id; });
    return { type: 'Firma (Kontakty)', icon: 'building', key: 'NIP ' + co.nip, title: co.name, sub: ks.length ? st('ok', 'klient: aktywna umowa') : st('muted', 'bez umowy'),
      menu: [{ label: 'Otwórz kartę firmy w Kontaktach', icon: 'external', href: 'p34-firma.html?firma=' + co.id }],
      tabs: [{ id: 'firma', label: 'Firma', render: function () {
        return propsHtml([['NIP', esc(co.nip)], ['Kraj, strefa', esc(co.country + ' · ' + co.tz)], ['Grupa', co.group ? esc(co.group) : ''],
          ['Projekty', projs.map(function (p) { return '<button class="pj-link" type="button" data-entity="project:' + p.id + '">' + esc(p.fullName) + '</button>'; }).join(', ')],
          ['Zgłoszenia SLA', tickets.length ? tickets.length + ' otwartych' : 'brak otwartych']]) +
          '<section>' + secTitle('Umowy', 'contract', ks.length) + (ks.map(function (c) { return rowHtml('contract:' + c.id, { why: c.typeLabel + ' · ' + D.plans[c.plan].name }); }).join('') || '<div class="pj-muted">Brak umów.</div>') + '</section>' +
          (canApp('sprzedaz') && deals.length ? '<section>' + secTitle('Szanse (Sprzedaż)', 'trending-up', deals.length) + deals.map(function (d) { return rowHtml('deal:' + d.id); }).join('') + '</section>' : '') +
          '<div class="pj-actions"><a class="btn btn-sm" href="p34-firma.html?firma=' + co.id + '">' + icon('building') + 'Otwórz kartę firmy</a></div>';
      } }, { id: 'osoby', label: 'Osoby', n: persons.length, render: function () {
        return persons.map(function (x) { var r = roleRows(x.id).filter(function (q) { return q[0].indexOf('contract:') === 0; }); return rowHtml('person:' + x.id, { why: x.title + (r.length ? ' · rola: ' + r.map(function (q) { return q[2]; }).join(', ') : '') }); }).join('') || '<div class="pj-muted">Brak osób.</div>';
      } }] };
  }
  function contactView(p) {
    var co = D.company(p.company), roles = roleRows(p.id).filter(function (r) { return r[0].indexOf('deal:') < 0 || canApp('sprzedaz'); });
    var acts = D.activities.filter(function (a) { return a.who === 'person:' + p.id; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; });
    var reported = D.tickets.filter(function (t) { return t.reporter === 'person:' + p.id; });
    return { type: 'Osoba (Kontakty) · ' + (co ? co.short : ''), icon: 'user', title: p.name, sub: esc(p.title),
      menu: [{ label: 'Otwórz w Kontaktach', icon: 'external', href: 'p34-firma.html?osoba=' + p.id }, { label: 'Kopiuj e-mail', icon: 'copy', run: function () { copy(p.email, 'Adres skopiowany'); } }],
      tabs: [{ id: 'osoba', label: 'Osoba', render: function () {
        return propsHtml([['Firma', co ? '<button class="pj-link" type="button" data-entity="company:' + co.id + '" data-peek="company:' + co.id + '">' + esc(co.name) + '</button>' : ''], ['Stanowisko', esc(p.title)],
          ['E-mail', '<span class="pj-key">' + esc(p.email) + '</span>'], ['Telefon', p.phone ? esc(p.phone) : ''], ['Konto', 'osoba z Kontaktów, bez konta w TentaFlow']]) +
          '<section>' + secTitle('Role', 'contract', roles.length) + (roles.map(function (r) { return rowHtml(r[0], { why: 'rola: ' + r[2] }); }).join('') || '<div class="pj-muted">Brak ról w umowach i szansach.</div>') + '</section>' +
          (reported.length ? '<section>' + secTitle('Zgłoszenia', 'briefcase', reported.length) + reported.map(function (t) { return rowHtml('ticket:' + t.key); }).join('') + '</section>' : '') +
          (acts.length ? '<section>' + secTitle('Aktywności', 'activity', acts.length) + acts.slice(0, 5).map(function (a) { return rowHtml('activity:' + a.id); }).join('') + '</section>' : '');
      } }] };
  }
  function dealView(d) {
    var co = D.company(d.company), p = D.project(d.project), offs = d.offers.map(D.offer).filter(Boolean);
    return { type: 'Szansa (Sprzedaż)', icon: 'trending-up', key: d.stage, title: d.title, sub: st('info', d.stage) + '<span>' + F.int(d.value) + ' zł · ' + d.probability + '%</span>',
      menu: [{ label: 'Otwórz kartę szansy', icon: 'maximize', href: 'p37-szansa.html?szansa=' + d.id }, { label: 'Pokaż na tablicy szans', icon: 'board', href: 'p30-szanse.html?szansa=' + d.id }],
      tabs: [{ id: 'szansa', label: 'Szansa', render: function () {
        return '<div class="pj-actions"><a data-same-tab class="btn btn-sm btn-primary" href="p37-szansa.html?szansa=' + d.id + '">' + icon('maximize') + 'Otwórz kartę szansy</a></div>' + propsHtml([['Firma', co ? '<button class="pj-link" type="button" data-entity="company:' + co.id + '" data-peek="company:' + co.id + '">' + esc(co.name) + '</button>' : ''], ['Projekt', p ? esc(p.fullName) : ''],
          ['Wartość', F.int(d.value) + ' zł' + (d.valueNote ? ' · ' + esc(d.valueNote) : '')], ['Ważona', F.int(d.weighted) + ' zł (' + d.probability + '%)'], ['Zamknięcie', F.date(d.close)], ['Właściciel', who(d.owner, { size: 'sm' })],
          ['Następny krok', d.next ? esc(d.next.what) + ' · ' + F.date(d.next.due) : ''], ['Sygnał', d.signal ? esc(d.signal) : '']]) +
          '<section>' + secTitle('Zespół szansy', 'users', d.team.length) + d.team.map(function (t) { return '<div class="pj-who">' + avatar(t[0], { size: 'sm' }) + '<span>' + esc(personName(t[0])) + ' <span class="pj-muted">' + esc(t[1]) + '</span></span></div>'; }).join('') + '</section>' +
          '<section>' + secTitle('Osoby klienta', 'user', d.people.length) + d.people.map(function (k) { return rowHtml(k[0], { why: k[1] }); }).join('') + '</section>' +
          (offs.length ? '<section>' + secTitle('Oferty', 'file-text', offs.length) + offs.map(function (o) { return rowHtml('offer:' + o.id); }).join('') + '</section>' : '');
      } }] };
  }
  // margin and cost are visible only to functions with access to finances (D.financeFunctions)
  function canFinance() { var me = D.person(D.me); return !!me && (me.functions || []).some(function (f) { return (D.financeFunctions || []).indexOf(f) >= 0; }); }
  function offerView(o) {
    var d = D.deal(o.deal), fin = canFinance();
    return { type: 'Oferta ' + o.version + ' (Sprzedaż)', icon: 'file-text', key: o.version, title: d.title + ' · oferta ' + o.version, sub: st({ 'czeka na zgodę': 'warn', 'zgoda na wysłanie': 'ok', 'przyjęta': 'ok', 'wysłana': 'info', 'odrzucona': 'bad' }[o.state] || 'muted', o.state),
      menu: [{ label: 'Otwórz kartę oferty', icon: 'maximize', href: 'p31-oferty.html?oferta=' + o.id }],
      tabs: [{ id: 'oferta', label: 'Oferta', render: function () {
        return '<div class="pj-actions"><a data-same-tab class="btn btn-sm btn-primary" href="p31-oferty.html?oferta=' + o.id + '">' + icon('maximize') + 'Otwórz kartę oferty</a></div>' + propsHtml([['Szansa', '<button class="pj-link" type="button" data-entity="deal:' + d.id + '">' + esc(d.title) + '</button>'], ['Data', F.date(o.date)], ['Przychód', F.int(o.revenue) + ' zł'],
          ['Koszt', fin ? F.int(o.cost) + ' zł' : ''], ['Marża', fin ? String(o.margin).replace('.', ',') + '%' : ''], ['Zgoda', o.approval ? esc({ czeka: 'czeka', zgoda: 'jest', zwrot: 'do poprawy' }[o.approval.state] || o.approval.state) : ''], ['Zmiany', o.changes ? esc(o.changes) : '']]) +
          '<table class="pj-matrix"><thead><tr><th>Pozycja</th><th>Ilość</th><th>Cena</th></tr></thead><tbody>' + o.lines.map(function (l) { return '<tr><td>' + esc(l.what) + '</td><td>' + l.qty + ' ' + esc(l.unit) + '</td><td>' + F.int(l.price) + ' zł</td></tr>'; }).join('') + '</tbody></table>' +
          (fin ? '' : '<div class="pj-muted">Marżę i koszty widzą funkcje z dostępem do finansów.</div>');
      } }] };
  }
  function activityView(a) {
    var k = ACT_KIND[a.type] || ['activity', a.type], w = a.who ? D.entity(a.who) : null, proj = D.project(a.project);
    return { type: 'Aktywność · ' + k[1], icon: k[0], title: a.title, sub: a.state === 'zaplanowana' ? st('info', 'zaplanowana') : a.state === 'pominieta' ? st('muted', 'pominięta') : st('ok', 'wykonana'),
      menu: proj ? [{ label: 'Otwórz w module Aktywności', icon: 'external', href: 'p32-aktywnosci.html?projekt=' + a.project }] : undefined,
      tabs: [{ id: 'aktywnosc', label: 'Aktywność', render: function () {
        return propsHtml([['Kiedy', F.dt(a.at)], ['Z kim', w ? '<button class="pj-link" type="button" data-entity="' + esc(a.who) + '" data-peek="' + esc(a.who) + '">' + esc(w.name) + '</button>' : ''], ['Kto', a.by ? who(a.by, { size: 'sm' }) : ''],
          ['Kierunek', a.dir ? (a.dir === 'in' ? 'przychodzący' : 'wychodzący') : ''], ['Projekt', proj ? esc(proj.fullName) : ''], ['Notatka', a.note ? esc(a.note) : '']]) +
          (a.ref && entityInfo(a.ref) ? '<section>' + secTitle('Dotyczy', 'link') + rowHtml(a.ref) + '</section>' : '') +
          '<div class="pj-muted">Aktywności są usługą core: ta sama pozycja jest w module Aktywności, w Sprzedaży i w Kalendarzu.</div>';
      } }] };
  }
  var itemTabProviders = [];
  function registerItemTabs(fn) { itemTabProviders.push(fn); }
  function viewOf(ref, o) {
    var info = entityInfo(ref);
    if (!info) return null;
    var shared = info.kind === 'company' || info.kind === 'client' ? companyView(info.e) : info.kind === 'person' && info.e.kind === 'contact' ? contactView(info.e)
      : info.kind === 'deal' ? dealView(info.e) : info.kind === 'offer' ? offerView(info.e) : info.kind === 'activity' ? activityView(info.e) : null;
    var v = shared || (VIEWS[info.kind] ? VIEWS[info.kind](info.e, o) : genericView(info));
    // a screen may add tabs to the view of a data element (P03: Endpointy, Pliki, Historia with the log); the panel and the tab
    // page ("Otwórz w karcie") then show the same tabs
    if (info.kind === 'item') itemTabProviders.forEach(function (fn) { v = fn(v, info.e) || v; });
    v.ref = ref; v.screen = info.screen;
    return v;
  }

  // ----- Context panel -----
  var ctxState = { view: null, tab: null, forced: false };
  function buildCtx() {
    if (!ctxEl) return;
    ctxEl.innerHTML = '<div class="pj-resize" data-resize="ctx"></div>' +
      '<div class="pj-ctx-emptybar"><button class="pj-icon-btn" type="button" data-pj-toggle="ctx" aria-label="Zwiń panel kontekstu" data-tip="Zwiń panel kontekstu" data-kbd="Mod+Shift+\\">' + icon('panel-right') + '</button></div>' +
      '<div class="pj-ctx-empty">' + icon('panel-right') + '<b>Nic nie jest zaznaczone</b><span>Zaznacz wiersz, żeby zobaczyć szczegóły.</span></div>' +
      '<header class="pj-ctx-head"><button class="pj-ctx-grip" type="button" aria-label="Większy albo mniejszy panel"></button><div class="pj-ctx-bar"><span class="pj-ctx-type" data-ctx="type"></span><span class="pj-ctx-key" data-ctx="key"></span><span class="pj-spacer"></span>' +
      '<button class="pj-icon-btn" type="button" data-ctx-open-tab aria-label="Otwórz w karcie" data-tip="Otwórz w karcie">' + icon('external') + '</button>' +
      '<button class="pj-icon-btn" type="button" data-ctx-menu aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button>' +
      '<button class="pj-icon-btn" type="button" data-pj-toggle="ctx" aria-label="Zwiń panel kontekstu" data-tip="Zwiń panel kontekstu" data-kbd="Mod+Shift+\\">' + icon('panel-right') + '</button></div>' +
      '<div class="pj-ctx-title" data-ctx="title"></div><div class="pj-ctx-sub" data-ctx="sub"></div><nav class="pj-ctx-tabs" role="tablist" data-ctx="tabs"></nav></header>' +
      '<div class="pj-ctx-body" data-ctx="body"></div>';
    ctxEl.setAttribute('data-state', 'empty');
  }
  function renderTabBody(host, tab) {
    host.innerHTML = '';
    if (typeof tab.render === 'function') { var r = tab.render(host); if (typeof r === 'string') host.innerHTML = r; else if (r && r.nodeType) host.appendChild(r); }
    else if (tab.html) host.innerHTML = tab.html;
    hydrate(host);
  }
  // until the user's first click, an out-of-scope screen does not open its own selection in the context panel
  var scopeQuiet = true;
  doc.addEventListener('pointerdown', function () { scopeQuiet = false; }, true);
  function setCtx(content, o) {
    // out of the scope of the mockup data: the screen's own selections stay hidden behind the empty state
    if (content && scopeQuiet && root.hasAttribute('data-out-of-scope')) return;
    if (!ctxEl) return;
    o = o || {};
    if (content === null) {
      ctxState.view = null; ctxState.forced = false; ctxEl.setAttribute('data-state', 'empty');
      // nothing to show: the panel gives its space back unless the user opened it on purpose
      if (root.getAttribute('data-ctx') === 'open' && (pref.ctx !== 'open' || S.bp !== 'wide')) setCtxOpen(false, false);
      emit('ctx', null);
      return;
    }
    var view;
    if (typeof content === 'string' || (content && content.nodeType)) view = { title: o.title || '', type: o.type || '', icon: o.icon, key: o.key, sub: o.sub, ref: o.ref, tabs: [{ id: 'main', label: '', render: function (h) { if (typeof content === 'string') return content; h.appendChild(content); } }], menu: o.menu, openTab: o.openTab };
    else view = content;
    ctxState.view = view;
    ctxEl.setAttribute('data-state', 'full');
    $('[data-ctx="type"]', ctxEl).innerHTML = (view.icon ? icon(view.icon) : '') + '<span>' + esc(view.type || '') + '</span>' + (view.conf ? icon('lock') : '');
    $('[data-ctx="key"]', ctxEl).textContent = view.key || '';
    $('[data-ctx="title"]', ctxEl).textContent = view.title || '';
    var sub = $('[data-ctx="sub"]', ctxEl);
    sub.innerHTML = view.sub || '';
    sub.hidden = !view.sub;
    $('[data-ctx-open-tab]', ctxEl).hidden = !view.ref && !view.openTab;
    var tabs = view.tabs || [], want = o.tab || view.tab || (saved.ctxTab && tabs.some(function (t) { return t.id === saved.ctxTab; }) ? saved.ctxTab : tabs[0] && tabs[0].id);
    var tabsHost = $('[data-ctx="tabs"]', ctxEl);
    tabsHost.hidden = tabs.length < 2;
    tabsHost.innerHTML = tabs.map(function (t) { return '<button class="pj-ctx-tab' + (t.id === want ? ' active' : '') + '" type="button" role="tab" data-ctx-tab="' + t.id + '" aria-selected="' + (t.id === want) + '">' + esc(t.label) + (t.n ? '<span class="n">' + t.n + '</span>' : '') + '</button>'; }).join('');
    ctxState.tab = want;
    var body = $('[data-ctx="body"]', ctxEl);
    renderTabBody(body, tabs.filter(function (t) { return t.id === want; })[0] || tabs[0]);
    body.scrollTop = 0;
    if (root.getAttribute('data-ctx') !== 'open' && o.open !== false && mayCover()) { ctxState.forced = true; setCtxOpen(true, false); }
    emit('ctx', view);
  }
  function setCtxTab(id) {
    var v = ctxState.view;
    if (!v) return;
    var t = (v.tabs || []).filter(function (x) { return x.id === id; })[0];
    if (!t) return;
    ctxState.tab = id;
    persist({ ctxTab: id });
    $$('[data-ctx-tab]', ctxEl).forEach(function (b) { var on = b.getAttribute('data-ctx-tab') === id; b.classList.toggle('active', on); b.setAttribute('aria-selected', on ? 'true' : 'false'); });
    renderTabBody($('[data-ctx="body"]', ctxEl), t);
  }
  function showEntity(ref, o) {
    o = o || {};
    var v = viewOf(ref, o);
    if (!v) { toast('Nie znaleziono: ' + ref, { tone: 'warn' }); return; }
    setCtx(v, o);
  }
  function renderEntityPage(host, ref) {
    var v = viewOf(ref);
    if (!v) { host.innerHTML = '<div class="pj-empty">' + icon('alert') + '<b>Nie znaleziono</b></div>'; return; }
    var tabId = v.tabs[0].id;
    host.innerHTML = '<div class="pj-page-inner"><div class="pj-page-kicker">' + (v.icon ? icon(v.icon) : '') + '<span>' + esc(v.type) + '</span>' + (v.key ? '<span class="pj-key">' + esc(v.key) + '</span>' : '') + (v.conf ? icon('lock') : '') + '</div>' +
      '<div class="pj-page-head"><h1 style="flex:1">' + esc(v.title) + '</h1>' + (v.screen ? '<a class="btn btn-sm" href="' + v.screen + '">' + icon('maximize') + 'Pełny ekran</a>' : '') +
      '<button class="pj-icon-btn" type="button" data-menu="item" data-ref="' + esc(ref) + '" aria-label="Więcej" data-tip="Więcej">' + icon('more') + '</button></div>' +
      (v.sub ? '<div class="pj-ctx-sub" style="padding:0 0 12px;margin:0">' + v.sub + '</div>' : '') +
      '<nav class="pj-ctx-tabs" style="padding:0;border-bottom:1px solid var(--border);margin-bottom:16px" role="tablist">' + v.tabs.map(function (t, i) { return '<button class="pj-ctx-tab' + (i === 0 ? ' active' : '') + '" type="button" data-page-tab="' + t.id + '">' + esc(t.label) + (t.n ? '<span class="n">' + t.n + '</span>' : '') + '</button>'; }).join('') + '</nav>' +
      '<div class="pj-page-body" style="display:flex;flex-direction:column;gap:16px;max-width:760px"></div></div>';
    var body = $('.pj-page-body', host);
    renderTabBody(body, v.tabs[0]);
    host.onclick = function (e) {
      var b = e.target.closest('[data-page-tab]');
      if (!b) return;
      tabId = b.getAttribute('data-page-tab');
      $$('[data-page-tab]', host).forEach(function (x) { x.classList.toggle('active', x === b); });
      renderTabBody(body, v.tabs.filter(function (t) { return t.id === tabId; })[0]);
    };
  }

  // ----- Procedure diagrams: drawing from data (file://), highlight, pan and zoom viewer, deadline legend, window -----
  // Under file:// there is no fetch, so the steps and the timers of PJ_DATA.procedures are drawn with the same data-id values
  // as the BPMN drawings of procesy/ (step.bpmn, terms.items[].ids); over http the real SVG is fetched once and cached.
  function fallbackSvg(p) {
    var w = 168, h = 58, gx = 40, perRow = 4, rowH = h + 92, rows = Math.ceil(p.steps.length / perRow), W = perRow * w + (perRow - 1) * gx + 100, H = rows * rowH + 60;
    var out = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ' + W + ' ' + H + '" width="' + W + '" height="' + H + '" font-family="Manrope, sans-serif">', pos = {};
    out += '<circle cx="24" cy="' + (40 + h / 2) + '" r="11" fill="none" stroke="var(--success)" stroke-width="2"/>';
    p.steps.forEach(function (s, i) {
      var r = Math.floor(i / perRow), c = i % perRow, x = 52 + c * (w + gx), y = 40 + r * rowH;
      pos[s.id] = { x: x, y: y };
      if (i > 0) {
        var q = pos[p.steps[i - 1].id];
        out += q.y === y ? '<line x1="' + (q.x + w) + '" y1="' + (y + h / 2) + '" x2="' + x + '" y2="' + (y + h / 2) + '" stroke="var(--border-hover)" stroke-width="2"/>'
          : '<path d="M' + (q.x + w / 2) + ' ' + (q.y + h) + ' V' + (q.y + h + 46) + ' H' + (x + w / 2) + ' V' + y + '" fill="none" stroke="var(--border-hover)" stroke-width="2"/>';
      } else out += '<line x1="35" y1="' + (y + h / 2) + '" x2="' + x + '" y2="' + (y + h / 2) + '" stroke="var(--border-hover)" stroke-width="2"/>';
      out += '<g data-id="' + esc(s.bpmn || s.id) + '"><rect x="' + x + '" y="' + y + '" width="' + w + '" height="' + h + '" rx="10" fill="var(--bg-card)" stroke="var(--border-hover)" stroke-width="1.5"/>' +
        '<text x="' + (x + w / 2) + '" y="' + (y + h / 2 + 4) + '" text-anchor="middle" font-size="12" font-weight="700" fill="var(--text)">' + esc(s.label) + '</text></g>';
    });
    // timers hang under the step they guard
    var perStep = {};
    (p.terms ? p.terms.items : []).forEach(function (it) {
      it.ids.forEach(function (id) {
        var at = pos[it.step];
        if (!at) return;
        var n = perStep[it.step] = (perStep[it.step] || 0) + 1, cx = at.x + 18 + (n - 1) * 24, cy = at.y + h, col = it.kind === 'sla' ? 'var(--info)' : 'var(--warning)';
        out += '<g data-id="' + esc(id) + '" data-event="' + (it.kind === 'sla' ? 'message' : 'timer') + '"><circle cx="' + cx + '" cy="' + cy + '" r="9" fill="var(--bg)" stroke="' + col + '" stroke-width="1.6"' + (/Warn|Remind|Recalc/.test(id) ? ' stroke-dasharray="3 2"' : '') + '/>' +
          '<path d="M' + cx + ' ' + (cy - 4) + ' V' + cy + ' H' + (cx + 3) + '" fill="none" stroke="' + col + '" stroke-width="1.4"/></g>';
      });
    });
    return out + '</svg>';
  }
  // stepId is a data-id of the drawing (BPMN id); with opts.proc a step id of PJ_DATA.procedures is translated to it.
  // The classes is-active / is-done are the ones the drawings of procesy/ style themselves.
  function bpmnOf(procId, id) { var p = procId && D.proc(procId), st2 = p && p.steps.filter(function (x) { return x.id === id; })[0]; return st2 && st2.bpmn ? st2.bpmn : id; }
  function procHighlight(svgRoot, stepId, o) {
    o = o || {};
    if (!svgRoot) return null;
    function find(id) { var q = '[data-id="' + String(id).replace(/"/g, '') + '"]'; return svgRoot.querySelector(q) || svgRoot.querySelector('[data-id="' + String(bpmnOf(o.proc, id)).replace(/"/g, '') + '"]'); }
    $$('.pj-proc-current, .pj-proc-done', svgRoot).forEach(function (n) { n.classList.remove('pj-proc-current', 'pj-proc-done', 'is-active', 'is-done'); });
    $$('.pj-proc-deadline', svgRoot).forEach(function (n) { n.remove(); });
    (o.done || []).forEach(function (id) { var d = find(id); if (d) d.classList.add('pj-proc-done', 'is-done'); });
    var node = find(stepId);
    if (!node) return null;
    node.classList.add('pj-proc-current', 'is-active');
    if (o.deadline && node.getBBox) {
      var b = node.getBBox(), ns = 'http://www.w3.org/2000/svg', g = doc.createElementNS(ns, 'g'), r = doc.createElementNS(ns, 'rect'), t = doc.createElementNS(ns, 'text');
      g.setAttribute('class', 'pj-proc-deadline');
      t.textContent = o.deadline;
      t.setAttribute('x', b.x + 8); t.setAttribute('y', b.y - 9);
      r.setAttribute('x', b.x); r.setAttribute('y', b.y - 24); r.setAttribute('rx', 5); r.setAttribute('height', 20); r.setAttribute('width', Math.max(60, o.deadline.length * 6.6 + 16));
      g.appendChild(r); g.appendChild(t);
      (node.ownerSVGElement || svgRoot).appendChild(g);
    }
    // a drawing inside the viewer moves by transform: the viewer centres the step itself and its viewport never scrolls
    var vp = svgRoot.closest ? svgRoot.closest('.pj-dv-vp') : null;
    if (vp) { vp.scrollLeft = 0; vp.scrollTop = 0; return node; }
    var host = svgRoot.closest ? svgRoot.closest('.pj-diagram') : null;
    if (host && node.getBoundingClientRect) {
      var hb = host.getBoundingClientRect(), nb = node.getBoundingClientRect();
      host.scrollLeft += nb.left - hb.left - hb.width / 2 + nb.width / 2;
      host.scrollTop += nb.top - hb.top - hb.height / 2 + nb.height / 2;
    }
    return node;
  }
  function termTips(p) {
    var m = {};
    (p.terms ? p.terms.items : []).forEach(function (it) { it.ids.forEach(function (id) { m[id] = it.label + ' · ' + it.value + ': ' + it.tip; }); });
    return m;
  }
  function doneBefore(p, stepId, all) {
    var at = p.steps.map(function (s) { return s.id; }).indexOf(stepId);
    return p.steps.slice(0, all ? p.steps.length : Math.max(0, at)).map(function (s) { return s.bpmn || s.id; });
  }
  // Pan and zoom viewer of a procedure drawing. host: an empty element sized by its parent.
  // o: {step, deadline, allDone, onReady(viewer)}. Returns {el, highlight(step, {deadline, allDone, focus, anim}), fit(), focusId(id),
  // markTerms(ids, on), find(id), setProc(id, {step, deadline}), proc()}. Wheel zooms around the cursor, drag pans,
  // + / - / 0 and the arrows work on the focused drawing, "Dopasuj" fits, "Bieżący krok" returns to the highlighted step.
  var svgCache = {};
  function diagramView(host, procId, o) {
    o = o || {};
    host.classList.add('pj-dv');
    host.innerHTML = '<div class="pj-dv-vp" tabindex="0" role="img" aria-label="Diagram procedury: przeciągnij, aby przesunąć, kółko myszy przybliża"><div class="pj-dv-stage"></div><div class="pj-dv-load">' + icon('workflow') + 'Ładowanie rysunku…</div></div>' +
      '<div class="pj-dv-tools pj-float"><button class="pj-icon-btn is-sm" type="button" data-dv="out" aria-label="Oddal" data-tip="Oddal" data-kbd="-">' + icon('zoom-out') + '</button>' +
      '<span class="pj-dv-zoom" data-dv="pct">100%</span><button class="pj-icon-btn is-sm" type="button" data-dv="in" aria-label="Przybliż" data-tip="Przybliż" data-kbd="+">' + icon('zoom-in') + '</button>' +
      '<span class="pj-dv-sep"></span><button class="btn btn-ghost btn-sm" type="button" data-dv="fit" data-tip="Cały rysunek w oknie" data-kbd="0">' + icon('maximize') + 'Dopasuj</button>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-dv="step" data-tip="Wróć do bieżącego kroku">' + icon('target') + 'Bieżący krok</button></div>' +
      '<div class="pj-dv-note" data-dv="note"></div>';
    var vp = $('.pj-dv-vp', host), stage = $('.pj-dv-stage', host), pctEl = $('[data-dv="pct"]', host), noteEl = $('[data-dv="note"]', host);
    var V = { s: 1, x: 0, y: 0, W: 1000, H: 600, svg: null, current: null, proc: D.proc(procId) };
    var ctl = { el: host };
    function apply(anim) {
      if (anim && !reduce) { stage.classList.add('is-anim'); clearTimeout(V.animT); V.animT = setTimeout(function () { stage.classList.remove('is-anim'); }, 260); }
      vp.scrollLeft = 0; vp.scrollTop = 0;
      stage.style.transform = 'translate(' + Math.round(V.x) + 'px,' + Math.round(V.y) + 'px) scale(' + V.s.toFixed(4) + ')';
      pctEl.textContent = Math.round(V.s * 100) + '%';
    }
    function clampS(v) { return Math.max(0.08, Math.min(2.5, v)); }
    function zoomAt(ns, mx, my, anim) { ns = clampS(ns); var k = ns / V.s; V.x = mx - (mx - V.x) * k; V.y = my - (my - V.y) * k; V.s = ns; apply(anim); }
    function fit(anim) {
      var w = vp.clientWidth, h = vp.clientHeight;
      if (!w || !h) return;
      V.s = clampS(Math.min((w - 32) / V.W, (h - 32) / V.H));
      V.x = (w - V.W * V.s) / 2; V.y = (h - V.H * V.s) / 2;
      apply(anim);
    }
    function focus(node, anim) {
      var b = node && node.getBBox ? node.getBBox() : null, w = vp.clientWidth, h = vp.clientHeight;
      if (!b || !(b.width || b.height) || !w) { fit(anim); return; }
      V.s = clampS(Math.max(0.62, Math.min(1, w / 900)));
      V.x = w / 2 - (b.x + b.width / 2) * V.s; V.y = h / 2 - (b.y + b.height / 2) * V.s;
      apply(anim);
    }
    function find(id) { return V.svg ? V.svg.querySelector('[data-id="' + String(id).replace(/"/g, '') + '"]') : null; }
    function highlight(stepId, ho) {
      ho = ho || {};
      if (!V.svg) { V.pending = [stepId, ho]; return null; }
      var node = procHighlight(V.svg, bpmnOf(V.proc.id, stepId), { deadline: ho.deadline, done: doneBefore(V.proc, stepId, ho.allDone) });
      V.current = node;
      if (ho.focus !== false) focus(node, ho.anim !== false);
      return node;
    }
    function markTerms(ids, on) {
      if (!V.svg) return;
      $$('.pj-term-hot', V.svg).forEach(function (n) { n.classList.remove('pj-term-hot'); });
      if (on) ids.forEach(function (id) { var n = find(id); if (n) n.classList.add('pj-term-hot'); });
    }
    function use(markup, real) {
      var file = 'procesy/' + V.proc.file + '.svg';
      stage.innerHTML = markup;
      var svg = $('svg', stage);
      if (!svg) return;
      V.svg = svg;
      V.W = parseFloat(svg.getAttribute('width')) || (svg.viewBox && svg.viewBox.baseVal.width) || 1000;
      V.H = parseFloat(svg.getAttribute('height')) || (svg.viewBox && svg.viewBox.baseVal.height) || 600;
      svg.setAttribute('width', V.W); svg.setAttribute('height', V.H);
      svg.style.maxWidth = 'none';
      var tips = termTips(V.proc);
      Object.keys(tips).forEach(function (id) {
        var n = find(id);
        if (!n) return;
        var t = $(':scope > title', n);
        if (t) t.remove();
        n.setAttribute('data-tip', tips[id]); n.setAttribute('data-tip-wide', ''); n.classList.add('pj-term');
      });
      var ld = $('.pj-dv-load', host);
      if (ld) ld.remove();
      noteEl.innerHTML = (real ? 'Rysunek z pliku <a class="pj-link" href="' + file + '" target="_blank" rel="noopener">' + file + '</a>' : 'Kroki i terminy procedury; pełny rysunek BPMN: <a class="pj-link" href="' + file + '" target="_blank" rel="noopener">' + file + '</a>') + (isPhone() ? '' : ' · kółko myszy przybliża, przeciąganie przesuwa');
      fit(false);
      if (V.pending) { var pd = V.pending; V.pending = null; highlight(pd[0], Object.assign({}, pd[1], { anim: false })); }
      if (o.onReady) o.onReady(ctl);
    }
    function load() {
      var p = V.proc, file = 'procesy/' + p.file + '.svg';
      V.svg = null;
      if (svgCache[file]) { use(svgCache[file], true); return; }
      if (location.protocol === 'file:' || !window.fetch) { use(fallbackSvg(p), false); return; }
      fetch(file).then(function (r) { if (!r.ok) throw new Error(String(r.status)); return r.text(); })
        .then(function (t) { if (/<svg[\s>]/.test(t)) { svgCache[file] = t; use(t, true); } else use(fallbackSvg(p), false); })
        .catch(function () { use(fallbackSvg(p), false); });
    }
    vp.addEventListener('wheel', function (e) {
      e.preventDefault();
      var r = vp.getBoundingClientRect(), dl = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
      zoomAt(V.s * Math.exp(-dl * 0.0016), e.clientX - r.left, e.clientY - r.top, false);
    }, { passive: false });
    var drag = null;
    touch(vp, { begin: function () { drag = null; hideTip(); }, pinch: function (f, x, y, dx, dy) { V.x += dx; V.y += dy; zoomAt(V.s * f, x, y, false); } });
    vp.addEventListener('pointerdown', function (e) {
      if (e.button !== 0 || !e.isPrimary) return;
      drag = { id: e.pointerId, x: e.clientX, y: e.clientY, sx: V.x, sy: V.y, moved: false };
      vp.setPointerCapture(e.pointerId);
    });
    vp.addEventListener('pointermove', function (e) {
      if (!drag || drag.id !== e.pointerId) return;
      var dx = e.clientX - drag.x, dy = e.clientY - drag.y;
      if (!drag.moved && Math.abs(dx) + Math.abs(dy) < 3) return;
      if (!drag.moved) { drag.moved = true; vp.classList.add('is-drag'); hideTip(); }
      V.x = drag.sx + dx; V.y = drag.sy + dy;
      apply(false);
    });
    function endDrag(e) { if (drag && drag.id === e.pointerId) { drag = null; vp.classList.remove('is-drag'); } }
    vp.addEventListener('pointerup', endDrag);
    vp.addEventListener('pointercancel', endDrag);
    vp.addEventListener('dblclick', function (e) { var r = vp.getBoundingClientRect(); zoomAt(V.s * 1.6, e.clientX - r.left, e.clientY - r.top, true); });
    vp.addEventListener('keydown', function (e) {
      var cw = vp.clientWidth / 2, ch = vp.clientHeight / 2, step = 60;
      if (e.key === '+' || e.key === '=') zoomAt(V.s * 1.25, cw, ch, true);
      else if (e.key === '-' || e.key === '_') zoomAt(V.s / 1.25, cw, ch, true);
      else if (e.key === '0') fit(true);
      else if (e.key === 'ArrowLeft') { V.x += step; apply(true); }
      else if (e.key === 'ArrowRight') { V.x -= step; apply(true); }
      else if (e.key === 'ArrowUp') { V.y += step; apply(true); }
      else if (e.key === 'ArrowDown') { V.y -= step; apply(true); }
      else return;
      e.preventDefault();
    });
    // a short marker so the user sees the view settle even when it was already there
    function flash() { vp.classList.remove('is-flash'); void vp.offsetWidth; vp.classList.add('is-flash'); setTimeout(function () { vp.classList.remove('is-flash'); }, 420); }
    $('.pj-dv-tools', host).addEventListener('click', function (e) {
      var b = e.target.closest('[data-dv]');
      if (!b) return;
      var act = b.getAttribute('data-dv'), cw = vp.clientWidth / 2, ch = vp.clientHeight / 2;
      if (act === 'in') zoomAt(V.s * 1.3, cw, ch, true);
      else if (act === 'out') zoomAt(V.s / 1.3, cw, ch, true);
      else if (act === 'fit') { fit(true); flash(); }
      else if (act === 'step') { if (V.current) focus(V.current, true); else fit(true); flash(); }
    });
    if (window.ResizeObserver) { var lastW = 0; new ResizeObserver(function () { var cw = vp.clientWidth; if (Math.abs(cw - lastW) > 40 && V.svg) { lastW = cw; if (V.current) focus(V.current, false); else fit(false); } else lastW = cw; }).observe(vp); }
    ctl.highlight = highlight;
    ctl.fit = function () { fit(true); };
    ctl.focusId = function (id) { var n = find(id); if (n) { focus(n, true); n.classList.add('pj-term-hot'); setTimeout(function () { n.classList.remove('pj-term-hot'); }, 1600); } return n; };
    ctl.markTerms = markTerms;
    ctl.find = find;
    ctl.clear = function () { if (V.svg) { $$('.pj-proc-current, .pj-proc-done', V.svg).forEach(function (n) { n.classList.remove('pj-proc-current', 'pj-proc-done', 'is-active', 'is-done'); }); $$('.pj-proc-deadline', V.svg).forEach(function (n) { n.remove(); }); } V.current = null; fit(true); };
    ctl.setProc = function (id, so) { V.proc = D.proc(id); V.current = null; V.pending = so && so.step ? [so.step, so] : null; stage.innerHTML = ''; load(); };
    ctl.proc = function () { return V.proc; };
    if (o.step) V.pending = [o.step, { deadline: o.deadline, allDone: o.allDone }];
    load();
    return ctl;
  }
  // Legend of the deadlines of a procedure: entries light their events on hover and bring them into view on click
  function procLegendHtml(procId) {
    var p = D.proc(procId), t = p && p.terms;
    if (!t) return '';
    return '<div class="pj-legend"><span class="pj-legend-title" data-tip="' + esc(t.note) + '" data-tip-wide tabindex="0">' + icon('timer') + 'Terminy' + icon('info') + '</span>' +
      (t.items.length ? t.items.map(function (it, i) {
        return '<button class="pj-term-chip" type="button" data-term="' + i + '" data-tip="' + esc(it.tip) + '" data-tip-wide><span class="pj-term-ico is-' + (it.kind === 'sla' ? 'msg' : 'timer') + '">' + icon(it.kind === 'sla' ? 'mail' : 'timer') + '</span><b>' + esc(it.label) + '</b><span>' + esc(it.value) + '</span></button>';
      }).join('') : '<span class="pj-legend-note">' + esc(t.note) + '</span>') + '</div>';
  }
  function bindProcLegend(host, procId, viewer) {
    var t = D.proc(procId).terms;
    $$('[data-term]', host).forEach(function (b) {
      var it = t.items[+b.getAttribute('data-term')];
      b.addEventListener('mouseenter', function () { viewer.markTerms(it.ids, true); });
      b.addEventListener('mouseleave', function () { viewer.markTerms(it.ids, false); });
      b.addEventListener('click', function () {
        $$('.pj-term-chip.is-on', host).forEach(function (x) { x.classList.remove('is-on'); });
        b.classList.add('is-on');
        if (!viewer.focusId(it.ids[it.ids.length - 1])) toast('Ten termin nie ma znacznika na rysunku', { tone: 'info' });
      });
    });
  }
  // The diagram window: the viewer with the step highlighted, the legend of deadlines under it. Returns {el, close, viewer}.
  function procDiagram(procId, stepId, o) {
    o = o || {};
    var p = D.proc(procId);
    if (!p) return null;
    var deadline = o.deadline || (stepLabel(procId, stepId) + (o.due ? ' · termin ' + F.date(o.due) : ''));
    var w = openWindow({ title: 'Procedura: ' + p.name + ' ' + p.version, icon: 'workflow', size: 'lg', body: '<div class="pj-dv-box" data-diagram></div><div data-diagram-legend></div>',
      foot: '<a class="btn btn-ghost" href="p13-procedury.html' + ({ 'rozwoj-funkcji': '?scene=rozwoj', 'obsluga-bledu': '?scene=blad', 'zgloszenie-sla': '?scene=sla', podatnosc: '?scene=podatnosc', incydent: '?scene=incydent', wydanie: '?scene=wydanie' }[procId] || '') + '">' + icon('workflow') + 'Procedury</a><button class="btn btn-primary" type="button" data-window-close>Gotowe</button>' });
    w.viewer = diagramView($('[data-diagram]', w.el), procId, { step: stepId, deadline: deadline, allDone: o.allDone });
    var lg = $('[data-diagram-legend]', w.el);
    lg.innerHTML = procLegendHtml(procId);
    bindProcLegend(lg, procId, w.viewer);
    return w;
  }

  // ----- "Zaplanuj poprawkę dla klienta": the window the shared ticket view opens with data-window="poprawka" (every screen) -----
  function ensureFixWindow() {
    if ($('.window-backdrop[data-window-host="poprawka"]', app)) return;
    var bd = doc.createElement('div');
    bd.className = 'window-backdrop';
    bd.setAttribute('data-window-host', 'poprawka');
    bd.hidden = true;
    bd.innerHTML = '<div class="window" role="dialog" aria-modal="true" aria-label="Poprawka dla klienta"><div class="window-head"><div class="window-title">' + icon('rocket') + 'Poprawka dla Energetyki przed terminem 08.12</div><button class="window-close" type="button" aria-label="Zamknij">' + icon('x') + '</button></div>' +
      '<div class="window-body"><p>EC-118 rozwiązuje NA-231, a poprawka trafi do 2.4.4 planowanego na 10.12, czyli po terminie rozwiązania 08.12 08:50. Pauza nie przysługuje: opóźnienie jest po naszej stronie.</p>' +
      '<div class="pj-options" role="radiogroup" aria-label="Wariant">' +
      [['hotfix', 'Wydanie poprawki 2.4.3-hotfix.1 tylko dla Energetyki', 'Backport NA-231 jest w review (MR !481). Wydanie 07.12, wdrożenie u klienta 08.12 rano. Prowadzi Karolina Dąbrowska.', true],
        ['earlier', 'Przyspieszenie 2.4.4 na 07.12', 'Runda testów 2.4.4 startuje 07.12; wymaga skrócenia regresji i zgody Release Managera.'],
        ['agree', 'Nowy termin uzgodniony z klientem', 'E-mail do Agnieszki Pawlak (kontakt eskalacyjny); przekroczenie i tak trafi do raportu SLA za grudzień.']].map(function (x) {
        return '<label class="pj-option"><input type="radio" name="fix" value="' + x[0] + '"' + (x[3] ? ' checked' : '') + '><span><b>' + esc(x[1]) + '</b><span>' + esc(x[2]) + '</span></span></label>';
      }).join('') + '</div></div>' +
      '<div class="window-foot"><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-fix-plan>' + icon('check') + 'Zaplanuj</button></div></div>';
    app.insertBefore(bd, layer);
    $('[data-fix-plan]', bd).addEventListener('click', function () {
      var v = ($('input[name="fix"]:checked', bd) || {}).value;
      closeWindow();
      toast(v === 'hotfix' ? 'Zaplanowano 2.4.3-hotfix.1 dla Energetyki na 07.12; zadanie wydania dla KD' : v === 'earlier' ? 'Prośba o przyspieszenie 2.4.4 wysłana do Release Managera' : 'Szkic e-maila do Agnieszki Pawlak z propozycją nowego terminu', { undo: function () {} });
    });
  }

  // =============================================================================
  // Palette (Ctrl+K): projects, modules, tasks by key, clients, commands
  // =============================================================================
  var COMMANDS = [], commandById = {};
  function command(id, def) { def.id = id; if (!commandById[id]) COMMANDS.push(def); else COMMANDS[COMMANDS.indexOf(commandById[id])] = def; commandById[id] = def; }
  function runCommand(id, arg, ev) { var c = commandById[id]; if (!c) return false; if (c.href) location.href = c.href; else c.run(arg, ev); return true; }
  var pal = { el: null, input: null, list: null, items: [], sel: 0, open: false };
  function buildPalette() {
    var bd = doc.createElement('div');
    bd.className = 'pj-pal-backdrop';
    bd.hidden = true;
    bd.innerHTML = '<div class="pj-palette" role="dialog" aria-modal="true" aria-label="Paleta"><div class="pj-pal-input">' + icon('search') +
      '<input type="text" placeholder="Projekt, moduł, zadanie po kluczu (NA-231), klient, komenda…" aria-label="Szukaj" autocomplete="off" spellcheck="false"><kbd>Esc</kbd></div>' +
      '<div class="pj-pal-list" role="listbox"></div><div class="pj-pal-foot"><span><kbd>↑</kbd><kbd>↓</kbd> wybierz</span><span><kbd>Enter</kbd> otwórz</span><span><kbd>&gt;</kbd> komendy</span></div></div>';
    app.insertBefore(bd, layer);
    pal.el = bd; pal.input = $('input', bd); pal.list = $('.pj-pal-list', bd);
    pal.input.addEventListener('input', renderPalette);
    pal.input.addEventListener('keydown', function (e) {
      var d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
      if (d) { e.preventDefault(); selectPal(pal.items.length ? (pal.sel + d + pal.items.length) % pal.items.length : 0, true); }
      else if (e.key === 'Enter') { e.preventDefault(); runPal(pal.items[pal.sel], e); }
    });
    pal.list.addEventListener('mousemove', function (e) { var it = e.target.closest('.pj-pal-item'); if (it && +it.getAttribute('data-i') !== pal.sel) selectPal(+it.getAttribute('data-i')); });
    pal.list.addEventListener('click', function (e) { var it = e.target.closest('.pj-pal-item'); if (it) runPal(pal.items[+it.getAttribute('data-i')], e); });
    bd.addEventListener('mousedown', function (e) { if (e.target === bd) closePalette(); });
  }
  function selectPal(i, reveal) {
    pal.sel = i;
    $$('.pj-pal-item', pal.list).forEach(function (n) { var on = +n.getAttribute('data-i') === i; n.classList.toggle('sel', on); n.setAttribute('aria-selected', on ? 'true' : 'false'); if (on && reveal) n.scrollIntoView({ block: 'nearest' }); });
  }
  function renderPalette() {
    var raw = pal.input.value.trim(), cmdOnly = raw[0] === '>', q = fold(cmdOnly ? raw.slice(1).trim() : raw), items = [], html = '';
    function sec(t) { html += '<div class="pj-pal-sec">' + t + '</div>'; }
    function add(obj, ic, title, meta) { html += '<div class="pj-pal-item" role="option" data-i="' + (items.push(obj) - 1) + '">' + icon(ic) + '<span class="t">' + title + '</span>' + (meta ? '<span class="m">' + meta + '</span>' : '') + '</div>'; }
    function scored(list, text) { return list.map(function (x) { return { x: x, m: q ? fuzzy(q, fold(text(x))) : { score: 0, pos: [] } }; }).filter(function (r) { return r.m; }).sort(function (a, b) { return b.m.score - a.m.score; }); }
    if (!cmdOnly) {
      var projs = scored(D.projects, function (p) { return p.name + ' ' + (p.key || ''); }).slice(0, q ? 5 : 4);
      if (projs.length) { sec('Projekty'); projs.forEach(function (r) { add({ type: 'project', id: r.x.id }, D.types[r.x.type].icon, highlight(r.x.name, q ? (fuzzy(q, fold(r.x.name)) || {}).pos : null), esc(D.types[r.x.type].label)); }); }
      var p = D.project(S.project), mods = D.modules.filter(function (m) { return p.modules.indexOf(m.id) >= 0; });
      var mhits = scored(mods, function (m) { return m.label; }).slice(0, q ? 5 : 0);
      if (mhits.length) { sec('Moduły · ' + esc(p.name)); mhits.forEach(function (r) { add({ type: 'module', id: r.x.id }, r.x.icon, highlight(r.x.label, (fuzzy(q, fold(r.x.label)) || {}).pos), r.x.screen ? '' : 'bez ekranu'); }); }
      if (q) {
        var keyed = D.tasks.map(function (t) { return { ref: 'task:' + t.key, key: t.key, title: t.title }; }).concat(D.tickets.map(function (t) { return { ref: 'ticket:' + t.key, key: t.key, title: t.title }; }),
          D.findings.filter(function (f) { return f.key.indexOf('F-') === 0; }).map(function (f) { return { ref: 'finding:' + f.key, key: f.key, title: f.title }; }), D.psirt.map(function (s) { return { ref: 'psirt:' + s.key, key: s.key, title: s.title }; }),
          D.mrs.map(function (m) { return { ref: 'mr:' + m.id, key: m.num, title: m.title }; }));
        // a hit on the key itself (NA-231) ranks above a hit in another element's title
        var khits = scored(keyed, function (k) { return k.key + ' ' + k.title; }).map(function (r) { var km = fuzzy(q, fold(r.x.key)); if (km) r.m.score += 300 + km.score; return r; })
          .sort(function (a, b) { return b.m.score - a.m.score; }).slice(0, 6);
        if (khits.length) { sec('Zadania, zgłoszenia, sprawy'); khits.forEach(function (r) { var info = entityInfo(r.x.ref); add({ type: 'entity', ref: r.x.ref }, info.icon, '<span class="pj-key">' + esc(r.x.key) + '</span> ' + esc(r.x.title), esc(info.label)); }); }
        var chits = scored(D.clients, function (c) { return c.name + ' ' + c.contract; }).slice(0, 3);
        if (chits.length) { sec('Klienci'); chits.forEach(function (r) { add({ type: 'entity', ref: 'client:' + r.x.id }, 'building', highlight(r.x.name, (fuzzy(q, fold(r.x.name)) || {}).pos), esc(r.x.contract)); }); }
      } else {
        sec('Ostatnie'); ['task:NA-231', 'ticket:EC-118', 'psirt:SEC-2026-014'].forEach(function (ref) { var info = entityInfo(ref); add({ type: 'entity', ref: ref }, info.icon, '<span class="pj-key">' + esc(info.key) + '</span> ' + esc(info.title), esc(info.label)); });
      }
    }
    var cmds = COMMANDS.filter(function (c) { return c.palette !== false; });
    var chits2 = scored(cmds, function (c) { return c.title; }).slice(0, cmdOnly ? 30 : q ? 4 : 5);
    if (chits2.length) { sec('Komendy'); chits2.forEach(function (r) { add({ type: 'cmd', id: r.x.id }, r.x.icon || 'zap', q ? highlight(r.x.title, (fuzzy(q, fold(r.x.title)) || {}).pos) : esc(r.x.title), r.x.kbd ? '<kbd>' + esc(kbd(r.x.kbd)) + '</kbd>' : ''); }); }
    if (q && !cmdOnly) { sec('Szukaj w danych'); add({ type: 'search', q: raw }, 'search-text', 'Szukaj „' + esc(raw) + '” w danych projektu', 'Chat'); }
    pal.items = items;
    pal.list.innerHTML = items.length ? html : '<div class="pj-pal-empty">Nic nie pasuje do „' + esc(raw) + '”.</div>';
    pal.list.scrollTop = 0;
    selectPal(0);
  }
  function runPal(it, e) {
    if (!it) return;
    closePalette(true);
    if (it.type === 'project') setProject(it.id);
    else if (it.type === 'module') { var href = moduleHref(it.id, D.project(S.project)); if (href) location.href = href; else toast('Moduł nie ma ekranu w tym zestawie mockupów', { tone: 'info' }); }
    else if (it.type === 'entity') { if (e && (e.ctrlKey || e.metaKey)) openTab({ ref: it.ref }); else showEntity(it.ref); }
    else if (it.type === 'cmd') runCommand(it.id, undefined, e);
    else if (it.type === 'search') location.href = 'p18-chat.html?q=' + encodeURIComponent(it.q);
  }
  function openPalette(text) {
    if (!pal.el) buildPalette();
    closeMenu(); hidePeek(); hideTip(); closePop();
    pal.restore = doc.activeElement;
    pal.open = true;
    pal.el.hidden = false;
    pal.input.value = text || '';
    renderPalette();
    pal.input.focus({ preventScroll: true });
    emit('palette', true);
  }
  function closePalette(skipFocus) {
    if (!pal.open) return false;
    pal.open = false;
    pal.el.hidden = true;
    if (!skipFocus && pal.restore && pal.restore.focus) pal.restore.focus({ preventScroll: true });
    emit('palette', false);
    return true;
  }

  // =============================================================================
  // New item windows ("+ Nowe")
  // =============================================================================
  function selectHtml(name, opts, val) { return '<select class="select" name="' + name + '">' + opts.map(function (o) { var v = Array.isArray(o) ? o[0] : o, l = Array.isArray(o) ? o[1] : o; return '<option value="' + esc(v) + '"' + (v === val ? ' selected' : '') + '>' + esc(l) + '</option>'; }).join('') + '</select>'; }
  function newItem(kind, preset) {
    preset = preset || {};
    // a client ticket is registered on P15 (scene "nowe": draft from the e-mail, qualification from the contract matrix),
    // a PSIRT case on P12 (scene "nowa"); both have their own full screens
    // the ticket goes to the contract of the project of the panel (WM → UM-2024-012, key WM-44); elsewhere the scene's e-mail
    if (kind === 'ticket') { var cp = D.project(S.project); location.href = 'p15-sla.html?scene=nowe' + (cp && cp.client ? '&projekt=' + cp.id : ''); return null; }
    if (kind === 'psirt') { location.href = 'p12-psirt.html?scene=nowa'; return null; }
    if (kind === 'finding') { location.href = 'p10-podatnosci.html?scene=reczne'; return null; }
    // the one full task window lives in newtask.js (type -> procedure, project, assignee, sprint, ticket, attachments)
    if (kind === 'task') return PJ.newTask(preset);
    if (kind !== 'item') return null;
    var title = 'Dodaj element danych', ic = 'database';
    var body = '<div class="pj-form"><label>Rodzaj</label>' + selectHtml('kind', ['Pliki', 'Folder', 'Repozytorium', 'Strona WWW', 'Specyfikacja API', 'Z Notatek', 'Nagranie'], preset.kind || 'Pliki') + '<label>Adres lub plik</label><input class="input" name="title" autofocus placeholder="https://… albo przeciągnij pliki na tabelę Dane"><label>Etykiety</label><input class="input" name="labels" placeholder="np. specyfikacja, 2.5"><label>Poufne</label><span class="toggle-row"><span class="toggle" role="switch" aria-checked="false" tabindex="0" data-switch></span>tylko model lokalny</span></div>';
    var w = openWindow({ title: title, icon: ic, body: body, foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-create>' + icon('check') + (kind === 'item' ? 'Dodaj' : 'Utwórz') + '</button>',
      onOpen: function (bd) {
        $$('[data-switch]', bd).forEach(function (s) { s.addEventListener('click', function () { var on = !s.classList.contains('on'); s.classList.toggle('on', on); s.setAttribute('aria-checked', String(on)); }); });
        $('[data-create]', bd).addEventListener('click', function () {
          var t = ($('[name="title"]', bd).value || '').trim();
          if (!t) { $('[name="title"]', bd).focus(); toast('Wpisz tytuł', { tone: 'warn' }); return; }
          w.close();
          var kindSel = $('[name="kind"]', bd), conf = $('[data-switch].on', bd);
          // a screen that shows the new object answers with its own toast and undo (d.handled); otherwise undo reverts through the event
          var d = { kind: kind, title: t, sub: kindSel ? kindSel.value : null, conf: !!conf, project: S.project };
          emit('created', d);
          if (!d.handled) toast('Dodano element „' + t + '”: czeka na przetworzenie', { undo: function () { emit('created-undo', d); toast('Cofnięto: ' + t, { tone: 'info' }); } });
        });
      } });
  }

  // =============================================================================
  // Table
  // opts: {name, columns: [{key, label, width (px) | flex: minPx (+ ideal: comfortable px), priority 1..5 (1 = never hidden; old name pri), sort: fn(row) | false, align: 'end'|'center',
  //        render(row, t) -> html, hideable}], rows, id(row), selectable, onOpen(row, ev), onEnter(row), bulk: [{id, label, icon, danger,
  //        run(rows, t)}], foot(visible, all) -> html, empty(t) -> html, rowClass(row), search(row) -> text, menu(row) -> items, rowHeight}
  // controller: setRows(rows), addRows(rows, {top, flash}), update(id), refresh(), setFilter(fn), setSearch(q), select(ids), clearSelection(),
  //             selected(), activate(id, {open, scroll}), active(), visible(), all(), row(id), fit(), columnsMenu(anchor), el
  // =============================================================================
  var tables = [];
  var VIRTUAL_AT = 200;
  function table(host, o) {
    var t = { o: o, rows: (o.rows || []).slice(), view: [], sel: {}, activeId: null, cursor: -1, filter: null, query: '', sortKey: null, sortDir: 0, shown: [], rendered: {} };
    var idOf = o.id || function (r) { return r.id; }, rowH = o.rowHeight || 44, name = o.name || 'main';
    var sortSaved = (saved.sort || {})[name];
    if (sortSaved) { t.sortKey = sortSaved.key; t.sortDir = sortSaved.dir; }
    var hiddenCols = ((saved.cols || {})[name]) || [];
    var cols = (o.selectable ? [{ key: '__sel', width: 36, pri: 1, sort: false, label: '' }] : []).concat(o.columns);
    var wrap = el('<div class="pj-table" data-table="' + esc(name) + '"><div class="pj-tscroll" tabindex="0" role="grid" aria-label="' + esc(o.label || 'Tabela') + '"><div class="pj-thead" role="row"></div><div class="pj-tbody" role="rowgroup"></div></div><div class="pj-table-foot"></div></div>');
    host.appendChild(wrap);
    var scroller = $('.pj-tscroll', wrap), head = $('.pj-thead', wrap), body = $('.pj-tbody', wrap), foot = $('.pj-table-foot', wrap), bulkEl = null, emptyEl = null;
    t.el = wrap;
    // On a phone a row is a card: the name on its own line, the other columns under it. Rows then differ in height, so every
    // place is counted from tops. A column without a label (row menu) stays at the end of the first line.
    var card = false, tops = [0], UNDER = 28;
    function hOf(r) { return !card ? rowH : r.__group ? 44 : Math.max(rowH, 48) + (t.under && t.under.length ? UNDER : 0); }
    function place() { tops = [0]; t.view.forEach(function (r, i) { tops.push(tops[i] + hOf(r)); }); body.style.height = tops[t.view.length] + 'px'; }
    function headH() { return head.offsetHeight || 32; }
    function rowAt(y) { var a = 0, b = t.view.length; while (a < b) { var m = (a + b) >> 1; if (tops[m + 1] <= y) a = m + 1; else b = m; } return a; }
    // which columns a card has room for under the name; the least important ones go first, like in the wide table
    function cardCols(list, avail) {
      // the name of a card is the first column that stretches: a time or a number standing before it goes under it
      var real = list.filter(function (c) { return c.key !== '__sel'; }), name1 = real.filter(function (c) { return !c.width; })[0] || real[0], room = avail - (o.selectable ? 44 : 0) - 24;
      var small = function (c) { return !c.label && (c.width || 99) <= 60; }, w = function (c) { return Math.min(c.width || c.flex || 120, 170) + 8; };
      var rest = list.filter(function (c) { return c !== name1 && c.key !== '__sel' && !small(c); });
      while (rest.length > 1 && rest.reduce(function (s, c) { return s + w(c); }, 0) > room) {
        var low = rest[0];
        rest.forEach(function (c) { if (prioOf(c) >= prioOf(low)) low = c; });
        rest.splice(rest.indexOf(low), 1);
      }
      t.under = rest;
      t.ends = list.filter(function (c) { return c !== name1 && c.key !== '__sel' && small(c); });
      t.name1 = name1;
      return list.filter(function (c) { return c.key === '__sel' || c === name1 || rest.indexOf(c) >= 0 || t.ends.indexOf(c) >= 0; });
    }
    // priority 1..5: 1 is never hidden; when room runs out the highest number goes first (the later column on a tie). pri is the old name.
    function prioOf(c) { return c.priority || c.pri || 1; }
    function colVisible(c) { return c.key === '__sel' || hiddenCols.indexOf(c.key) < 0; }
    function fit() {
      var avail = scroller.clientWidth || host.clientWidth;
      if (!avail) return;
      // a flexible column asks for its comfortable width (ideal) while optional columns (pri >= 3) are still shown
      var list = cols.filter(colVisible), was = card;
      card = isPhone() && avail < 720;
      wrap.classList.toggle('is-cards', card);
      if (card) list = cardCols(list, avail);
      function need(l) { var optional = l.some(function (c) { return prioOf(c) >= 3; }); return l.reduce(function (s, c) { return s + (c.width || (optional && c.ideal ? c.ideal : c.flex || 120)); }, 0); }
      while (!card && need(list) > avail) {
        var worst = null;
        list.forEach(function (c) { if (prioOf(c) > 1 && (!worst || prioOf(c) >= prioOf(worst))) worst = c; });
        if (!worst) break;
        list.splice(list.indexOf(worst), 1);
      }
      var keys = list.map(function (c) { return c.key; }).join(',');
      if (keys === t.shownKeys && was === card) return;
      t.shownKeys = keys;
      t.shown = list;
      wrap.style.setProperty('--cols', list.map(function (c) { return c.width ? c.width + 'px' : 'minmax(' + (c.flex || 120) + 'px, ' + (c.grow || 1) + 'fr)'; }).join(' '));
      renderHead();
      place();
      redraw();
    }
    function renderHead() {
      head.innerHTML = t.shown.map(function (c) {
        if (c.key === '__sel') return '<div class="pj-th is-center" role="columnheader"><span class="pj-check" role="checkbox" tabindex="0" data-sel-all aria-label="Zaznacz wszystkie" aria-checked="false">' + icon('check') + '</span></div>';
        var sortable = c.sort !== false, dir = t.sortKey === c.key ? (t.sortDir > 0 ? 'ascending' : 'descending') : 'none';
        return '<div class="pj-th' + (sortable ? ' is-sortable' : '') + (c.align ? ' is-' + c.align : '') + '" role="columnheader"' + (sortable ? ' data-sort="' + c.key + '" aria-sort="' + dir + '" tabindex="0"' : '') + (c.title ? ' data-tip="' + esc(c.title) + '"' : '') + '><span>' + esc(c.label) + '</span>' + (sortable ? icon(dir === 'descending' ? 'arrow-down' : 'arrow-up') : '') + '</div>';
      }).join('');
      syncSelAll();
    }
    function sortVal(c, r) { return typeof c.sort === 'function' ? c.sort(r) : r[c.key]; }
    function compute(keepScroll) {
      var q = fold(t.query.trim());
      t.view = t.rows.filter(function (r) { return (!t.filter || t.filter(r)) && (!q || fold(o.search ? o.search(r) : JSON.stringify(r)).indexOf(q) >= 0); });
      if (t.sortKey && t.sortDir) {
        var c = cols.filter(function (x) { return x.key === t.sortKey; })[0];
        if (c) t.view.sort(function (a, b) { var x = sortVal(c, a), y = sortVal(c, b); x = typeof x === 'string' ? fold(x) : x; y = typeof y === 'string' ? fold(y) : y; return (x < y ? -1 : x > y ? 1 : 0) * t.sortDir; });
      }
      t.cursor = t.view.map(idOf).indexOf(t.activeId);
      place();
      if (!keepScroll) scroller.scrollTop = 0;
      redraw();
      renderFoot();
      syncSelAll();
      renderBulk();
      if (!emptyEl) { emptyEl = doc.createElement('div'); emptyEl.className = 'pj-table-empty'; scroller.appendChild(emptyEl); }
      emptyEl.hidden = t.view.length > 0;
      emptyEl.innerHTML = t.view.length ? '' : (o.empty ? o.empty(t) : '<div class="pj-empty">' + icon('search') + '<b>Nic nie pasuje</b><span>Zmień filtry albo wyszukiwanie.</span></div>');
    }
    function rowHtmlOf(r, i) {
      var id = idOf(r), cls = 'pj-tr' + (t.sel[id] ? ' is-selected' : '') + (id === t.activeId ? ' is-active' : '') + (i === t.cursor && id !== t.activeId ? ' is-cursor' : '') + (o.rowClass ? ' ' + (o.rowClass(r) || '') : '');
      return '<div class="' + cls + '" role="row" data-id="' + esc(id) + '" data-i="' + i + '" style="top:' + tops[i] + 'px;height:' + hOf(r) + 'px" aria-selected="' + !!t.sel[id] + '">' + (card ? cardOf(r, id) : t.shown.map(function (c, ci) { return cellOf(r, id, c, ci === (o.selectable ? 1 : 0)); }).join('')) + '</div>';
    }
    function cardOf(r, id) {
      var at = function (l) { return l.map(function (c) { return cellOf(r, id, c, false, l === t.under && c.align === 'end' ? c.label : ''); }).join(''); };
      return (o.selectable ? cellOf(r, id, t.shown[0]) : '') + cellOf(r, id, t.name1, true) + '<div class="pj-tr-end">' + at(t.ends) + '</div>' + (r.__group || !t.under.length ? '' : '<div class="pj-tr-under">' + at(t.under) + '</div>');
    }
    function cellOf(r, id, c, first, label) {
      if (c.key === '__sel') return '<div class="pj-td is-center" role="gridcell"><span class="pj-check" role="checkbox" tabindex="-1" data-sel aria-label="Zaznacz" aria-checked="' + !!t.sel[id] + '">' + icon('check') + '</span></div>';
      return '<div class="pj-td' + (c.align ? ' is-' + c.align : '') + (first ? ' is-first' : '') + '" role="gridcell">' + (label ? '<small class="pj-td-l">' + esc(label) + '</small>' : '') + (c.render ? c.render(r, t) : esc(r[c.key] === undefined ? '' : r[c.key])) + '</div>';
    }
    function redraw() {
      if (!t.shown.length) return;
      var n = t.view.length, first = 0, last = n - 1;
      if (n > VIRTUAL_AT) {
        var top = scroller.scrollTop - headH(), h = scroller.clientHeight || 600;
        first = Math.max(0, rowAt(top) - 8); last = Math.min(n - 1, rowAt(top + h) + 8);
      }
      var html = '';
      for (var i = first; i <= last; i++) html += rowHtmlOf(t.view[i], i);
      body.innerHTML = html;
      t.range = [first, last];
    }
    function renderFoot() { foot.innerHTML = o.foot ? o.foot(t.view, t.rows, t) : '<span><b>' + F.int(t.view.length) + '</b> z ' + F.int(t.rows.length) + '</span>'; hydrate(foot); }
    function selectedRows() { return t.rows.filter(function (r) { return t.sel[idOf(r)]; }); }
    function syncSelAll() {
      var b = $('[data-sel-all]', head);
      if (!b) return;
      var n = t.view.filter(function (r) { return t.sel[idOf(r)]; }).length;
      b.setAttribute('aria-checked', n === 0 ? 'false' : n === t.view.length ? 'true' : 'mixed');
    }
    function renderBulk() {
      var rows = selectedRows();
      if (!rows.length || !o.bulk) { if (bulkEl) { bulkEl.remove(); bulkEl = null; } return; }
      if (!bulkEl) { bulkEl = doc.createElement('div'); bulkEl.className = 'pj-bulk'; bulkEl.setAttribute('role', 'toolbar'); bulkEl.setAttribute('aria-label', 'Akcje zbiorcze'); wrap.appendChild(bulkEl); bulkEl.addEventListener('click', onBulk); }
      bulkEl.innerHTML = '<span class="pj-bulk-count">' + rows.length + ' ' + plural(rows.length, 'zaznaczony', 'zaznaczone', 'zaznaczonych') + '</span>' +
        o.bulk.map(function (b, i) { return '<button class="btn btn-sm' + (b.danger ? ' btn-danger' : ' btn-ghost') + '" type="button" data-bulk="' + i + '"' + (b.menu ? ' aria-haspopup="menu"' : '') + '>' + (b.icon ? icon(b.icon) : '') + esc(b.label) + '</button>'; }).join('') +
        '<span class="pj-bulk-sep"></span><button class="pj-icon-btn" type="button" data-bulk-clear aria-label="Wyczyść zaznaczenie" data-tip="Wyczyść zaznaczenie · Esc">' + icon('x') + '</button>';
    }
    function onBulk(e) {
      e.stopPropagation();
      if (e.target.closest('[data-bulk-clear]')) { clearSelection(); return; }
      var b = e.target.closest('[data-bulk]');
      if (!b) return;
      var def = o.bulk[+b.getAttribute('data-bulk')], rows = selectedRows();
      if (def.menu) openMenu(b, def.menu(rows, t), { align: 'center', side: 'top' });
      else def.run(rows, t);
    }
    function setSel(id, on) { if (on) t.sel[id] = true; else delete t.sel[id]; }
    function clearSelection() { t.sel = {}; redraw(); syncSelAll(); renderBulk(); }
    function activate(id, ao) {
      ao = ao || {};
      t.activeId = id;
      t.cursor = t.view.map(idOf).indexOf(id);
      if (ao.scroll !== false && t.cursor >= 0) {
        var top = tops[t.cursor], end = tops[t.cursor + 1] + headH();
        if (top < scroller.scrollTop) scroller.scrollTop = top; else if (end > scroller.scrollTop + scroller.clientHeight) scroller.scrollTop = tops[Math.min(t.view.length, rowAt(end - scroller.clientHeight - 1) + 1)];
      }
      redraw();
      var r = t.view[t.cursor] || t.rows.filter(function (x) { return idOf(x) === id; })[0];
      if (r && ao.open !== false && o.onOpen) o.onOpen(r, ao.event);
    }
    var lastClicked = null;
    wrap.addEventListener('click', function (e) {
      var th = e.target.closest('[data-sort]');
      if (th) {
        var k = th.getAttribute('data-sort');
        if (t.sortKey !== k) { t.sortKey = k; t.sortDir = 1; } else if (t.sortDir === 1) t.sortDir = -1; else { t.sortKey = null; t.sortDir = 0; }
        var s = saved.sort || {}; s[name] = { key: t.sortKey, dir: t.sortDir }; persist({ sort: s });
        renderHead(); compute(true); return;
      }
      if (e.target.closest('[data-sel-all]')) {
        var all = t.view.length && t.view.every(function (r) { return t.sel[idOf(r)]; });
        t.view.forEach(function (r) { setSel(idOf(r), !all); });
        redraw(); syncSelAll(); renderBulk(); return;
      }
      var tr = e.target.closest('.pj-tr');
      if (!tr) return;
      var id = tr.getAttribute('data-id');
      // The second click of a double click opens the row fully, like Enter. The first click redraws the row, so the browser
      // sends no dblclick event; the click count is the only signal.
      if (e.detail === 2 && o.onEnter && !e.target.closest('button, a, input, [data-sel]')) {
        var hit = t.view.filter(function (x) { return String(idOf(x)) === id; })[0];
        if (hit && !hit.__group) { o.onEnter(hit); return; }
      }
      if (e.target.closest('[data-sel]') || e.shiftKey && lastClicked !== null) {
        if (e.shiftKey && lastClicked !== null) {
          var ids = t.view.map(idOf), a = ids.indexOf(lastClicked), b = ids.indexOf(id);
          if (a >= 0 && b >= 0) ids.slice(Math.min(a, b), Math.max(a, b) + 1).forEach(function (x) { setSel(x, true); });
        } else setSel(id, !t.sel[id]);
        lastClicked = id;
        redraw(); syncSelAll(); renderBulk();
        e.stopPropagation();
        return;
      }
      if (e.target.closest('[data-open-tab], [data-menu], [data-toast], [data-window], [data-entity], [data-copy], a[href], button:not(.pj-tr)')) return;
      lastClicked = id;
      activate(id, { event: e, scroll: false });
    });
    scroller.addEventListener('scroll', function () { if (t.view.length > VIRTUAL_AT) { var r = t.range || [0, 0], y = scroller.scrollTop - headH(); if (rowAt(y) < r[0] + 2 || rowAt(y + scroller.clientHeight) > r[1] - 2) redraw(); } hidePeek(); }, { passive: true });
    scroller.addEventListener('keydown', function (e) {
      if (e.target !== scroller) return;
      var n = t.view.length;
      if (!n) return;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        var i = clamp((t.cursor < 0 ? (e.key === 'ArrowDown' ? -1 : n) : t.cursor) + (e.key === 'ArrowDown' ? 1 : -1), 0, n - 1);
        activate(idOf(t.view[i]), { open: true });
      } else if (e.key === 'Enter' && t.cursor >= 0) { e.preventDefault(); if (o.onEnter) o.onEnter(t.view[t.cursor]); else if (o.onOpen) o.onOpen(t.view[t.cursor], e); }
      else if (e.key === ' ' && t.cursor >= 0) { e.preventDefault(); var cid = idOf(t.view[t.cursor]); setSel(cid, !t.sel[cid]); redraw(); syncSelAll(); renderBulk(); }
      else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') { e.preventDefault(); t.view.forEach(function (r) { setSel(idOf(r), true); }); redraw(); syncSelAll(); renderBulk(); }
    });
    if (window.ResizeObserver) new ResizeObserver(function () { fit(); if (t.view.length > VIRTUAL_AT) redraw(); }).observe(scroller);
    t.setRows = function (rows) { t.rows = rows.slice(); var ids = {}; rows.forEach(function (r) { ids[idOf(r)] = 1; }); Object.keys(t.sel).forEach(function (k) { if (!ids[k]) delete t.sel[k]; }); compute(true); };
    t.addRows = function (rows, ao) {
      ao = ao || {};
      t.rows = ao.top ? rows.concat(t.rows) : t.rows.concat(rows);
      compute(true);
      if (ao.flash) rows.forEach(function (r) { var n = $('.pj-tr[data-id="' + idOf(r) + '"]', body); if (n) n.classList.add('is-new'); });
    };
    t.update = function (id) {
      var i = t.view.map(idOf).indexOf(id);
      if (i < 0) return;
      var node = $('.pj-tr[data-id="' + id + '"]', body);
      if (node) { var fresh = el(rowHtmlOf(t.view[i], i)); if (node.classList.contains('is-new')) fresh.classList.add('is-new'); node.replaceWith(fresh); }
      renderFoot();
    };
    t.refresh = function () { compute(true); };
    t.setFilter = function (fn) { t.filter = fn; compute(); };
    t.setSearch = function (q) { t.query = q || ''; compute(); };
    t.select = function (ids) { ids.forEach(function (id) { setSel(id, true); }); redraw(); syncSelAll(); renderBulk(); };
    t.clearSelection = clearSelection;
    t.selected = selectedRows;
    t.activate = activate;
    t.active = function () { return t.activeId; };
    t.visible = function () { return t.view; };
    t.all = function () { return t.rows; };
    t.row = function (id) { return t.rows.filter(function (r) { return idOf(r) === id; })[0] || null; };
    t.fit = function () { t.shownKeys = null; fit(); };
    t.focus = function () { scroller.focus({ preventScroll: true }); };
    t.columnsMenu = function (anchor) {
      openMenu(anchor, [{ header: 'Kolumny' }].concat(o.columns.filter(function (c) { return prioOf(c) !== 1; }).map(function (c) {
        return { label: c.label || c.title, checked: hiddenCols.indexOf(c.key) < 0, keepOpen: true, run: function () {
          var at = hiddenCols.indexOf(c.key);
          if (at >= 0) hiddenCols.splice(at, 1); else hiddenCols.push(c.key);
          var all = saved.cols || {}; all[name] = hiddenCols; persist({ cols: all });
          t.fit();
        } };
      })).concat([{ sep: true }, { note: 'Kolumny o niskim priorytecie chowają się same, gdy brakuje miejsca.' }]), { align: 'end' });
    };
    t.hasSelection = function () { return Object.keys(t.sel).length > 0; };
    tables.push(t);
    t.shownKeys = null;
    t.shown = cols.filter(colVisible);
    renderHead();
    compute();
    requestAnimationFrame(function () { t.fit(); });
    return t;
  }
  function tableByName(name) { return tables.filter(function (t) { return (t.o.name || 'main') === name; })[0]; }

  // =============================================================================
  // Filter chips: pinned filters are always shown ("Typ ▾"), active ones carry a cross, "+ Filtr" lists the others
  // opts: {name, defs: [{key, label, icon, pinned, options: [{v, label}]}], value: {key: v}, onChange(values)}
  // =============================================================================
  function filterChips(host, o) {
    var name = o.name || 'main', stored = (saved.filters || {})[name];
    var values = stored || o.value || {};
    var c = { values: function () { return values; } };
    function labelOf(def, v) { var opt = def.options.filter(function (x) { return x.v === v; })[0]; return opt ? opt.label : v; }
    function render() {
      var html = '';
      o.defs.forEach(function (d) {
        var v = values[d.key];
        if (v !== undefined && v !== null) html += '<button class="pj-fchip is-on" type="button" data-fchip="' + d.key + '" aria-haspopup="menu">' + (d.icon ? icon(d.icon) : '') + esc(d.label) + ': <b>' + esc(labelOf(d, v)) + '</b><span class="pj-fchip-x" role="button" aria-label="Usuń filtr ' + esc(d.label) + '" data-fchip-x="' + d.key + '">' + icon('x') + '</span></button>';
        else if (d.pinned) html += '<button class="pj-fchip" type="button" data-fchip="' + d.key + '" aria-haspopup="menu">' + (d.icon ? icon(d.icon) : '') + esc(d.label) + icon('chevron-d') + '</button>';
      });
      var rest = o.defs.filter(function (d) { return !d.pinned && values[d.key] === undefined; });
      if (rest.length) html += '<button class="pj-fchip is-add" type="button" data-fchip-add aria-haspopup="menu">' + icon('plus') + 'Filtr</button>';
      host.innerHTML = html;
    }
    function set(key, v) {
      if (v === undefined || v === null) delete values[key]; else values[key] = v;
      var all = saved.filters || {}; all[name] = values; persist({ filters: all });
      render();
      if (o.onChange) o.onChange(values);
      emit('filters', { name: name, values: values });
    }
    function optionsMenu(d, anchor) {
      openMenu(anchor, [{ header: d.label }].concat(d.options.map(function (op) { return { label: op.label, checked: values[d.key] === op.v, end: op.count !== undefined ? String(op.count) : undefined, run: function () { set(d.key, values[d.key] === op.v ? undefined : op.v); } }; }))
        .concat(values[d.key] !== undefined ? [{ sep: true }, { label: 'Usuń filtr', icon: 'x', run: function () { set(d.key, undefined); } }] : []), { replace: true });
    }
    host.addEventListener('click', function (e) {
      e.stopPropagation();
      var x = e.target.closest('[data-fchip-x]');
      if (x) { set(x.getAttribute('data-fchip-x'), undefined); return; }
      var chip = e.target.closest('[data-fchip]');
      if (chip) { var d = o.defs.filter(function (z) { return z.key === chip.getAttribute('data-fchip'); })[0]; if (menu && menu.anchor === chip) closeMenu(); else optionsMenu(d, chip); return; }
      var add = e.target.closest('[data-fchip-add]');
      if (add) {
        if (menu && menu.anchor === add) { closeMenu(); return; }
        openMenu(add, [{ header: 'Dodaj filtr' }].concat(o.defs.filter(function (d2) { return !d2.pinned && values[d2.key] === undefined; }).map(function (d2) { return { label: d2.label, icon: d2.icon, items: d2.options.map(function (op) { return { label: op.label, end: op.count !== undefined ? String(op.count) : undefined, run: function () { set(d2.key, op.v); } }; }) }; })));
      }
    });
    c.set = set;
    c.clear = function () { values = {}; set('__none', undefined); };
    render();
    return c;
  }

  // =============================================================================
  // data-bind, data-count, data-clock
  // =============================================================================
  function bind(scope) {
    $$('[data-bind]', scope || app).forEach(function (n) {
      var v = getPath(D.facts, n.getAttribute('data-bind'));
      if (v !== undefined) n.textContent = fmtValue(v);
    });
  }
  function countUp(scope) {
    if (reduce) return;
    $$('[data-count]', scope || app).forEach(function (n) {
      if (n.__counted) return;
      n.__counted = true;
      var text = n.textContent.trim(), m = /^(\d[\d  ]*)(.*)$/.exec(text);
      if (!m) return;
      var end = parseInt(m[1].replace(/[  ]/g, ''), 10), suffix = m[2], t0 = performance.now(), dur = 600;
      if (!end) return;
      (function step(now) {
        var k = Math.min(1, (now - t0) / dur), v = Math.round(end * (1 - Math.pow(1 - k, 3)));
        n.textContent = F.int(v) + suffix;
        if (k < 1) requestAnimationFrame(step); else n.textContent = text;
      })(t0);
    });
  }
  function hydrate(scope) {
    scope = scope || app;
    bind(scope);
    $$('[data-clock]', scope).forEach(function (n) { n.outerHTML = clock(n.getAttribute('data-clock'), { size: n.getAttribute('data-clock-size'), label: n.hasAttribute('data-clock-label') }); });
    $$('kbd[data-kbd]', scope).forEach(function (k) { k.textContent = kbd(k.getAttribute('data-kbd')); });
    countUp(scope);
  }
  // On a phone a plain table shows each row as a card, so every cell carries the name of its column (phone.css prints it).
  function nameCells() {
    $$('table.pj-matrix', app).forEach(function (t) {
      var heads = $$('thead tr:last-child th', t).map(function (h) { return h.textContent.trim(); });
      $$('tbody tr, tfoot tr', t).forEach(function (r) { var at = 0; [].forEach.call(r.cells, function (c) { if (at && heads[at] && !c.hasAttribute('data-l')) c.setAttribute('data-l', heads[at]); at += c.colSpan; }); });
    });
  }
  if (isPhone()) { nameCells(); new MutationObserver(nameCells).observe(app, { childList: true, subtree: true }); }

  // =============================================================================
  // Scenes
  // =============================================================================
  function scene() {
    var first = $('.pj-scenes a[data-scene-set]');
    var s = query.get('scene') || doc.body.getAttribute('data-scene-default') || (first && first.getAttribute('data-scene-set')) || 'domyslna';
    var firstR = $('.pj-scenes a[data-rola-set]');
    var r = query.get('rola') || doc.body.getAttribute('data-rola-default') || (firstR && firstR.getAttribute('data-rola-set')) || 'pm';
    return { scene: s, rola: r, param: function (k) { return query.get(k); } };
  }
  function markScenes() {
    var sc = scene();
    doc.body.setAttribute('data-scene', sc.scene);
    // an address that opens one record (?sprawa=, ?projekt=) shows no scene, so none is marked
    var plain = query.get('scene') || !Array.from(query.keys()).some(function (k) { return ['jako', 'rola', 'reset'].indexOf(k) < 0; });
    $$('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', !!plain && a.getAttribute('data-scene-set') === sc.scene); });
    $$('.pj-scenes a[data-rola-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-rola-set') === sc.rola); });
    // a scene showing a future state (after approval or a win) says so in the screen header: data-scenario on its scene link
    var cur = $('.pj-scenes a.active[data-scenario]'), desc = $('.screen-header .desc');
    if (cur && desc && !$('.pj-scenario', desc.parentNode)) desc.insertAdjacentHTML('beforebegin', '<span class="pj-scenario">' + icon('alert', 'icon-sm') + 'Scenariusz: ' + esc(cur.getAttribute('data-scenario')) + '</span>');
  }

  // =============================================================================
  // Built-in menus and commands
  // =============================================================================
  registerMenu('new', function () {
    return [{ header: 'Nowe' }, { label: 'Zadanie', icon: 'board', run: function () { newItem('task'); } }, { label: 'Zgłoszenie klienta', icon: 'briefcase', run: function () { newItem('ticket'); } },
      { label: 'Element danych', icon: 'database', run: function () { newItem('item'); } }, { label: 'Sprawa PSIRT', icon: 'shield-alert', run: function () { newItem('psirt'); } },
      { label: 'Znalezisko (pentest, zgłoszenie)', icon: 'shield', run: function () { newItem('finding'); } },
      { sep: true }, { label: 'Projekt', icon: 'folder', href: 'p35-nowy-projekt.html' }];
  });
  registerMenu('side', function () {
    return [{ label: 'Skróty klawiaturowe', icon: 'zap', run: shortcuts }, { sep: true },
      { label: 'Przywróć układ', icon: 'refresh', run: resetLayout }];
  });
  registerMenu('mods-more', function (anchor) {
    return $$('.pj-mtab[data-mod-key][hidden]', anchor.parentNode).map(function (m) {
      var hint = m.getAttribute('data-mod-hint');
      return { label: m.getAttribute('data-mod-label'), icon: m.getAttribute('data-mod-icon'), href: hint ? null : m.getAttribute('href'), disabled: hint || null };
    });
  });
  registerMenu('inbox', function () {
    return [{ header: 'Skrzynka' }].concat(D.inbox.map(function (n) {
      return { label: n.text, icon: n.icon, end: F.timeOrDt(n.at), labelHtml: (n.unread ? '<b>' : '') + esc(n.text) + (n.unread ? '</b>' : ''), run: function () { showEntity(n.ref); } };
    })).concat([{ sep: true }, { label: 'Oznacz wszystkie jako przeczytane', icon: 'check', run: function () {
      var c = $('[data-nav-key="skrzynka"] .pj-nav-count', side); if (c) c.hidden = true; toast('Wszystkie powiadomienia przeczytane', { undo: function () { if (c) c.hidden = false; } });
    } }]);
  });
  registerMenu('item', function (anchor, ref) { return itemMenu(ref); });
  registerMenu('branch', function (anchor, ref) {
    return [{ header: 'Gałąź do indeksowania' }].concat(['main', 'release/2.4', 'release/2.3', 'NA-231-opc-import-batch'].map(function (b) { return { label: b, icon: 'git-branch', checked: b === 'main', run: function () { toast('Indeksowana gałąź: ' + b + '; synchronizacja rozpoczęta', { undo: function () {} }); } }; }));
  });
  registerMenu('labels', function (anchor, ref) {
    var e = D.entity(ref), all = ['specyfikacja', '2.5', 'kod', 'api', 'bezpieczeństwo', 'cra', 'testy', 'dokumentacja', 'umowa', 'spotkanie'];
    return [{ header: 'Etykiety' }].concat(all.map(function (l) { return { label: l, icon: 'tag', checked: !!e && e.labels.indexOf(l) >= 0, keepOpen: true, run: function () {
      if (!e) return; var at = e.labels.indexOf(l); if (at >= 0) e.labels.splice(at, 1); else e.labels.push(l); emit('action', { action: 'labels', ref: ref });
    } }; }));
  });
  // Evidence (finding, PSIRT case, client ticket, contract) is never deleted, moved or archived: it is closed with a reason and can
  // be reopened; "Edytuj" opens the fields of that object
  var EVIDENCE = {
    finding: { why: 'Znaleziska nie usuwa się: jest dowodem obsługi podatności. Zamknij je: naprawione, VEX albo wyjątek.', reasons: ['Naprawione (poprawka w wydaniu)', 'VEX: not_affected z uzasadnieniem', 'Wyjątek zatwierdzony'] },
    psirt: { why: 'Sprawy PSIRT nie usuwa się: jest dowodem CRA (art. 14). Zamyka ją przegląd po fakcie.', reasons: ['Przegląd po fakcie zakończony', 'Zgłoszenie odrzucone po ocenie (bez podatności)'] },
    ticket: { why: 'Zgłoszenia klienta nie da się usunąć: jest dowodem SLA. Zamknij je z powodem.', reasons: ['Rozwiązane', 'Rozwiązane obejściem', 'Duplikat', 'Wycofane przez klienta'] },
    contract: { why: 'Umowy nie usuwa się: jest podstawą SLA, faktur i dowodów. Zakończ ją w Umowach i SLA.', reasons: [] },
    incident: { why: 'Incydentu nie usuwa się: jest dowodem CRA (art. 14 ust. 3).', reasons: [] }
  };
  function evidenceMenu(ref, info) {
    var ev = EVIDENCE[info.kind], e = info.e, title = info.title, closed = !!e.closed;
    var people = D.people.filter(function (p) { return p.id !== 'mk'; }).map(function (p) { return { label: p.name, html: avatar(p.id, { size: 'sm' }), end: p.fn, run: function () { emit('action', { action: 'assign', ref: ref, value: p.id }); toast('Przypisano: ' + p.name, { undo: function () {} }); } }; });
    var items = [{ label: 'Otwórz w karcie', icon: 'external', run: function () { openTab({ ref: ref }); } }, { sep: true },
      { label: 'Edytuj…', icon: 'edit', run: function () { evidenceEditWindow(ref, info); } },
      info.kind === 'contract' ? null : { label: 'Przypisz', icon: 'user-plus', items: [{ header: 'Przypisz do' }].concat(people) },
      { label: 'Przekaż z komentarzem…', icon: 'forward', run: function () { forwardWindow(ref, title); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { copy('https://tentaflow.solutio.pl/projekty/' + S.project + '/' + encodeURIComponent(ref), 'Link skopiowany'); } }, { sep: true }].filter(Boolean);
    if (info.kind === 'contract') items.push({ label: 'Zakończ umowę…', icon: 'contract', href: 'p14-umowy.html?scene=zakoncz&umowa=' + e.id });
    // a ticket and a PSIRT case close in their own flow (P15: reason and the client's confirmation; P12: review after the fact)
    else if (info.kind === 'ticket' && !document.querySelector('[data-p15]')) items.push({ label: 'Zamknij zgłoszenie…', icon: 'check-circle', href: 'p15-sla.html?scene=zamknij&klucz=' + encodeURIComponent(e.key) });
    else if (info.kind === 'psirt' && !document.querySelector('[data-p12]')) items.push({ label: 'Zamknij sprawę (przegląd po fakcie)…', icon: 'check-circle', href: 'p12-psirt.html?scene=zamknij&klucz=' + encodeURIComponent(e.key) });
    else if (ev.reasons.length) items.push(closed ? { label: 'Otwórz ponownie…', icon: 'restore', run: function () { closeWindow2(ref, info, true); } } : { label: 'Zamknij…', icon: 'check-circle', run: function () { closeWindow2(ref, info, false); } });
    items.push({ label: 'Usuń', icon: 'trash', disabled: ev.why });
    return items;
  }
  // close with a reason (or reopen with one): the object's state changes, screens update their lists and counters (action event)
  function closeWindow2(ref, info, reopen) {
    var ev = EVIDENCE[info.kind], e = info.e;
    var body = '<div class="pj-form"><label>' + (reopen ? 'Powód ponownego otwarcia' : 'Powód zamknięcia') + '</label>' +
      (reopen ? '' : '<div class="pj-options">' + ev.reasons.map(function (r, i) { return '<label class="pj-option"><input type="radio" name="why" value="' + esc(r) + '"' + (i ? '' : ' checked') + '><span><b>' + esc(r) + '</b></span></label>'; }).join('') + '</div>') +
      '<label>Uzasadnienie</label><textarea class="textarea" name="note" rows="3" placeholder="' + (reopen ? 'Co się zmieniło?' : 'Dowód: wydanie, decyzja VEX, numer wyjątku') + '"></textarea></div>';
    var w = openWindow({ title: (reopen ? 'Otwórz ponownie: ' : 'Zamknij: ') + (info.key || info.title), icon: reopen ? 'restore' : 'check-circle', size: 'sm', body: body,
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-close-go>' + icon(reopen ? 'restore' : 'check') + (reopen ? 'Otwórz ponownie' : 'Zamknij') + '</button>',
      onOpen: function (bd) {
        $('[data-close-go]', bd).addEventListener('click', function () {
          var note = $('[name="note"]', bd).value.trim(), pick = $('[name="why"]:checked', bd);
          if (!note) { $('[name="note"]', bd).classList.add('is-invalid'); toast('Wpisz uzasadnienie: trafi do historii obiektu', { tone: 'warn' }); return; }
          var before = e.closed || null;
          closeWindow();
          if (reopen) { delete e.closed; e.reopened = { at: D.NOW, by: D.me, note: note }; } else e.closed = { reason: pick ? pick.value : '', note: note, at: D.NOW, by: D.me };
          emit('action', { action: reopen ? 'reopen' : 'close', ref: ref });
          toast((reopen ? 'Otwarto ponownie: ' : 'Zamknięto: ') + (info.key || info.title) + (reopen ? '' : ' · ' + e.closed.reason), { undo: function () { if (before) e.closed = before; else delete e.closed; emit('action', { action: before ? 'close' : 'reopen', ref: ref }); } });
        });
      } });
    return w;
  }
  // the fields of the object, not only its name
  function evidenceEditWindow(ref, info) {
    var e = info.e, k = info.kind, f = [];
    if (k === 'finding' || k === 'psirt') f = [['Tytuł', 'title', e.title], ['Ważność', 'sev', e.sev, ['Critical', 'High', 'Medium', 'Low']], ['CVSS', 'cvss', String(e.cvss || '')], ['Komponent', 'component', e.component || (e.products || []).join(', ')], ['Linie', 'lines', Array.isArray(e.lines) ? e.lines.join(', ') : Object.keys(e.lines || {}).join(', ')]];
    else if (k === 'ticket') f = [['Tytuł', 'title', e.title], ['Priorytet', 'p', e.p, ['P1', 'P2', 'P3', 'P4']], ['Kanał', 'channel', e.channel, ['email', 'telefon', 'monitoring']]];
    else if (k === 'contract') { location.href = 'p14-umowy.html?scene=aneks&umowa=' + e.id; return; }
    else f = [['Tytuł', 'title', e.title]];
    var body = '<div class="pj-form">' + f.map(function (x) { return '<label>' + esc(x[0]) + '</label>' + (x[3] ? selectHtml(x[1], x[3], x[2]) : '<input class="input" name="' + x[1] + '" value="' + esc(x[2] || '') + '">'); }).join('') +
      (k === 'ticket' ? '<span class="pj-form-hint">Zmiana priorytetu przelicza terminy z planu SLA umowy i trafia do historii zgłoszenia.</span>' : k === 'finding' ? '<span class="pj-form-hint">Zmiana ważności przelicza termin naprawy według polityki.</span>' : '') + '</div>';
    var w = openWindow({ title: 'Edytuj: ' + (info.key || info.title), icon: 'edit', size: 'sm', body: body,
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-edit-go>Zapisz</button>',
      onOpen: function (bd) {
        $('[data-edit-go]', bd).addEventListener('click', function () {
          var before = {};
          f.forEach(function (x) { before[x[1]] = e[x[1]]; var v = $('[name="' + x[1] + '"]', bd).value; if (x[1] === 'cvss') e.cvss = parseFloat(v.replace(',', '.')) || e.cvss; else if (x[1] !== 'lines' && x[1] !== 'component') e[x[1]] = v; else if (x[1] === 'component' && k === 'finding') e.component = v; else if (x[1] === 'lines' && k === 'finding') e.lines = v.split(',').map(function (l) { return l.trim(); }).filter(Boolean); });
          closeWindow();
          emit('action', { action: 'edit', ref: ref });
          toast('Zapisano zmiany: ' + (info.key || info.title), { undo: function () { for (var kk in before) e[kk] = before[kk]; emit('action', { action: 'edit', ref: ref }); } });
        });
      } });
    return w;
  }
  function itemMenu(ref) {
    var info = ref ? entityInfo(ref) : null, title = info ? info.title : 'element';
    if (info && EVIDENCE[info.kind]) return evidenceMenu(ref, info);
    var people = D.people.filter(function (p) { return p.id !== 'mk'; }).map(function (p) { return { label: p.name, html: avatar(p.id, { size: 'sm' }), end: p.fn, run: function () { emit('action', { action: 'assign', ref: ref, value: p.id }); toast('Przypisano: ' + p.name, { undo: function () {} }); } }; });
    if (info && info.kind === 'task') people = people.concat([{ sep: true }], D.agents.map(function (a) { return { label: a.name, html: avatar(a.id, { size: 'sm' }), end: a.model, run: function () { toast('Przypisano: ' + a.name + ' (model lokalny)', { undo: function () {} }); } }; }));
    var items = [];
    if (ref) items.push({ label: 'Otwórz w karcie', icon: 'external', run: function () { openTab({ ref: ref }); } }, { sep: true });
    items.push({ label: 'Edytuj…', icon: 'edit', run: function () { editWindow(ref, title); } },
      { label: 'Przypisz', icon: 'user-plus', items: [{ header: 'Przypisz do' }].concat(people) },
      { label: 'Przekaż z komentarzem…', icon: 'forward', run: function () { forwardWindow(ref, title); } },
      { label: 'Przenieś do projektu', icon: 'move', items: [{ header: 'Przenieś do' }].concat(D.projects.filter(function (p) { return p.id !== S.project; }).map(function (p) { return { label: p.name, icon: D.types[p.type].icon, run: function () { emit('action', { action: 'move', ref: ref, value: p.id }); toast('Przeniesiono do: ' + p.name, { undo: function () { emit('action', { action: 'move-undo', ref: ref }); } }); } }; })) },
      { label: 'Kopiuj link', icon: 'link', run: function () { copy('https://tentaflow.solutio.pl/projekty/' + S.project + '/' + encodeURIComponent(ref || ''), 'Link skopiowany'); } },
      { sep: true },
      { label: 'Archiwizuj', icon: 'archive', run: function () { emit('action', { action: 'archive', ref: ref }); toast('Zarchiwizowano: ' + title, { undo: function () { emit('action', { action: 'archive-undo', ref: ref }); } }); } },
      info && info.kind === 'ticket' ? { label: 'Usuń', icon: 'trash', disabled: 'Zgłoszenia klienta nie da się usunąć: jest dowodem SLA. Zamknij je z powodem (P15).' } : { label: 'Usuń', icon: 'trash', danger: true, run: function () {
        if (info && info.kind === 'item') { deleteItemWindow(info.e); return; }
        emit('action', { action: 'delete', ref: ref }); toast('Usunięto: ' + title, { undo: function () { emit('action', { action: 'delete-undo', ref: ref }); } });
      } });
    return items;
  }

  // =============================================================================
  // The ONE deletion window of the set (SPEC-fala2 9): what disappears (numbers from the data), what stays, whether and until
  // when it can be undone, legal locks with the reason; an irreversible deletion asks for the name.
  // o: {title, icon, target: {icon, name, sub}, intro, blocks: [{icon, title, text, act}], gone: [[icon, html, sub]], stays, extra,
  //     undo: {ok, title, text}, noLocks, confirmName, foot (with [data-del="go"]), onConfirm(bd), onOpen(bd, w)}
  // =============================================================================
  function delLine(r) { return '<div class="pj-del-line">' + icon(r[0]) + '<span class="cell-2"><span class="cell-title">' + r[1] + '</span>' + (r[2] ? '<span class="cell-sub">' + r[2] + '</span>' : '') + '</span></div>'; }
  function delSection(title, ic, tone, rows) { return rows.length ? '<section class="pj-del-sec is-' + tone + '"><div class="pj-sec-title">' + icon(ic) + esc(title) + '</div>' + rows.map(delLine).join('') + '</section>' : ''; }
  function effectsWindow(o) {
    var body = '<div class="pj-del">' +
      '<div class="pj-del-target"><span class="pj-del-target-ico">' + icon(o.target.icon) + '</span><span class="cell-2"><span class="cell-title">' + esc(o.target.name) + '</span><span class="cell-sub">' + o.target.sub + '</span></span></div>' +
      (o.intro ? '<p class="pj-del-intro">' + o.intro + '</p>' : '') +
      (o.blocks && o.blocks.length ? '<section class="pj-del-sec is-bad"><div class="pj-sec-title">' + icon('lock') + (o.blocksTitle || 'Blokady') + '</div>' + o.blocks.map(function (b) {
        return '<div class="pj-box is-bad pj-del-block"><div class="pj-box-title">' + icon(b.icon) + esc(b.title) + '</div><div class="pj-box-text">' + b.text + '</div>' + (b.act ? '<div class="pj-box-acts">' + b.act + '</div>' : '') + '</div>';
      }).join('') + '</section>' : '') +
      delSection(o.goneTitle || (o.blocks && o.blocks.length ? 'Co by zniknęło' : 'Zniknie'), o.goneIcon || 'trash', 'bad', o.gone || []) +
      delSection('Zostaje', 'check-circle', 'ok', o.stays || []) +
      (o.extra || '') +
      (o.undo ? '<div class="pj-box pj-del-undo' + (o.undo.ok ? '' : ' is-warn') + '"><div class="pj-box-title">' + icon(o.undo.ok ? 'restore' : 'alert') + esc(o.undo.title) + '</div><div class="pj-box-text">' + o.undo.text + '</div></div>' : '') +
      (o.noLocks ? '<div class="pj-del-nolock">' + icon('shield-check', 'icon-sm') + '<span>' + o.noLocks + '</span></div>' : '') +
      (o.confirmName ? '<label class="pj-del-confirm"><span>Aby potwierdzić, wpisz nazwę: <b>' + esc(o.confirmName) + '</b></span><input class="input" type="text" data-del="name" autocomplete="off" spellcheck="false" aria-label="Wpisz nazwę, aby potwierdzić" placeholder="' + esc(o.confirmName) + '" autofocus>' +
        '<span class="pj-del-confirm-hint" data-del="hint">Nazwa musi się zgadzać co do znaku.</span></label>' : '') +
      '</div>';
    // the controller exists before onOpen runs: openWindow calls onOpen synchronously, before it returns
    var w = { close: function () { closeWindow(); } };
    var opened = openWindow({ title: o.title, icon: o.icon || 'trash', body: body, foot: o.foot, onOpen: function (bd) {
      w.el = bd;
      $('.window', bd).classList.add('pj-del-window');
      var inp = $('[data-del="name"]', bd), go = $('[data-del="go"]', bd);
      if (inp && go) {
        var lock = function () {
          var ok = inp.value.trim() === o.confirmName;
          if (ok) { go.removeAttribute('aria-disabled'); go.removeAttribute('data-tip'); } else { go.setAttribute('aria-disabled', 'true'); go.setAttribute('data-tip', 'Wpisz dokładnie: ' + o.confirmName); }
          inp.classList.toggle('is-ok', ok);
          $('[data-del="hint"]', bd).textContent = ok ? 'Nazwa się zgadza.' : inp.value ? 'Nazwa się nie zgadza.' : 'Nazwa musi się zgadzać co do znaku.';
        };
        inp.addEventListener('input', lock);
        lock();
      }
      // validate(bd) -> message: a required field (reason) is checked before the window closes
      if (go) go.addEventListener('click', function () {
        if (go.getAttribute('aria-disabled') === 'true' || !o.onConfirm) return;
        var msg = o.validate ? o.validate(bd) : null;
        if (msg) { toast(msg, { tone: 'warn' }); return; }
        w.close(); o.onConfirm(bd);
      });;
      if (o.onOpen) o.onOpen(bd, w);
    } });
    if (opened && opened.el) w.el = opened.el;
    return w;
  }
  // The same window in the vocabulary of the module screens (P21 documents, P22 repositories, P26 ML links):
  // o: {title, icon, name, kicker, gone, stays, goneTitle, goneIcon, extra, undo (text), blocks (texts), blockTitle, blockTip,
  //     alt: {label, icon, run}, confirm (label), confirmIcon, typeName (the name to type), intro, blocksTitle, confirmTone ('primary' for reversible steps), validate(bd) -> message, onOpen(bd, w), onConfirm(bd)}
  function impactWindow(o) {
    var blocked = !!(o.blocks && o.blocks.length);
    return effectsWindow({
      title: o.title, icon: blocked ? 'lock' : (o.windowIcon || 'trash'), target: { icon: o.icon, name: o.name, sub: o.kicker || '' },
      blocks: blocked ? [{ icon: 'lock', title: o.blocksTitle || o.blockTitle || 'Usunięcie zablokowane', text: o.blocks.map(esc).join('<br>') }] : null, intro: o.intro,
      gone: o.gone, goneTitle: o.goneTitle, goneIcon: o.goneIcon, stays: o.stays, extra: o.extra,
      undo: o.undo ? { ok: !blocked, title: blocked ? 'Zamiast tego' : 'Da się cofnąć', text: o.undo } : null,
      confirmName: blocked ? null : o.typeName,
      foot: '<button class="btn btn-ghost" type="button" data-window-close autofocus>Anuluj</button>' + (o.alt ? '<button class="btn" type="button" data-del="alt">' + icon(o.alt.icon) + esc(o.alt.label) + '</button>' : '') +
        '<button class="btn ' + (o.confirmTone === 'primary' ? 'btn-primary' : 'btn-danger') + '" type="button" data-del="go"' + (blocked ? ' aria-disabled="true" data-tip="' + esc(o.blockTip || 'Usunięcie zablokowane') + '"' : '') + '>' + icon(o.confirmIcon || 'trash') + esc(o.confirm || 'Usuń') + '</button>',
      onConfirm: blocked ? null : o.onConfirm, validate: o.validate,
      onOpen: function (bd, w) { var alt = $('[data-del="alt"]', bd); if (alt) alt.addEventListener('click', function () { w.close(); o.alt.run(); }); if (o.onOpen) o.onOpen(bd, w); }
    });
  }
  // Markdown of descriptions and comments (headings, lists, quotes, code, bold, italic, links in a new tab); o.mentions = person
  // ids whose "@Name" becomes a peek link with o.mentionClass
  function md(src, o) {
    o = o || {};
    function inline(s) {
      var h = esc(s).replace(/`([^`]+)`/g, '<code>$1</code>').replace(/\*\*([^*]+)\*\*/g, '<b>$1</b>').replace(/(^|[^*])\*([^*\s][^*]*)\*/g, '$1<i>$2</i>')
        .replace(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>');
      (o.mentions || []).forEach(function (id) { var n = esc('@' + personName(id)); h = h.split(n).join('<span class="' + (o.mentionClass || 'pj-mention') + '" data-peek="person:' + id + '">' + n + '</span>'); });
      return h;
    }
    var out = [], list = null, para = [];
    function flushPara() { if (para.length) { out.push('<p>' + para.map(inline).join('<br>') + '</p>'); para = []; } }
    function flushList() { if (list) { out.push('<' + list.tag + '>' + list.items.map(function (x) { return '<li>' + inline(x) + '</li>'; }).join('') + '</' + list.tag + '>'); list = null; } }
    String(src || '').split('\n').forEach(function (line) {
      var m;
      if (!line.trim()) { flushPara(); flushList(); return; }
      if ((m = /^(#{1,3})\s+(.*)$/.exec(line))) { flushPara(); flushList(); out.push('<h4>' + inline(m[2]) + '</h4>'); return; }
      if ((m = /^\s*[-*]\s+(.*)$/.exec(line)) || (m = /^\s*\d+\.\s+(.*)$/.exec(line))) {
        var tag = /^\s*\d+\./.test(line) ? 'ol' : 'ul';
        flushPara();
        if (!list || list.tag !== tag) { flushList(); list = { tag: tag, items: [] }; }
        list.items.push(m[1]); return;
      }
      if ((m = /^>\s?(.*)$/.exec(line))) { flushPara(); flushList(); out.push('<blockquote>' + inline(m[1]) + '</blockquote>'); return; }
      flushList(); para.push(line);
    });
    flushPara(); flushList();
    return out.join('');
  }
  function fullDate(iso) { var p = iso.slice(0, 10).split('-'); return p[2] + '.' + p[1] + '.' + p[0]; }
  // moving a data element to the project trash: reversible, so no typing; the toast offers "Cofnij"
  function deleteItemWindow(it, o) {
    o = o || {};
    var facts = it.graphFacts !== undefined ? it.graphFacts : Math.round((it.chunks || 0) * 3), tasks = D.linkedTasks[it.id] || [];
    var until = fullDate(new Date((D.time.toMin(D.NOW.slice(0, 10)) + D.retention.trash * 1440) * 60000).toISOString());
    var ty = (D.itemTypes[it.type] || D.itemTypes.file), sizes = [it.pages ? it.pages + ' str.' : '', it.bytes ? F.bytes(it.bytes) : ''].filter(Boolean).join(' · ');
    return effectsWindow({
      title: 'Przenieść do kosza?', target: { icon: ty.icon, name: it.name, sub: esc(ty.label || '') + (sizes ? ' · ' + sizes : '') + (it.added ? ' · dodano ' + F.date(it.added.at) + ' · ' + esc((D.person(it.added.by) || { name: 'automat' }).name) : '') },
      gone: [['file', 'Plik i streszczenie znikają z Danych', 'nie będzie go w tabeli ani w wynikach wyszukiwania'],
        ['layers', '<b>' + F.int(it.chunks || 0) + '</b> ' + plural(it.chunks || 0, 'fragment', 'fragmenty', 'fragmentów') + ' i ich wektory', 'Chat przestaje z nich korzystać od razu'],
        ['graph', '<b>' + F.int(facts) + '</b> ' + plural(facts, 'fakt', 'fakty', 'faktów') + ' w grafie', 'TentaGraf projektu ' + esc(D.project(S.project).name) + '; encje bez innych źródeł też znikają']],
      stays: [['message', 'Cytowany w <b>' + (it.cited || 0) + '</b> ' + plural(it.cited || 0, 'odpowiedzi', 'odpowiedziach', 'odpowiedziach'), 'przypisy w starych odpowiedziach zostają z dopiskiem „źródło usunięte”'],
        tasks.length ? ['board', '<b>' + tasks.length + '</b> ' + plural(tasks.length, 'zadanie', 'zadania', 'zadań') + ' z odnośnikiem: ' + tasks.map(function (k) { return '<span class="pj-key">' + k + '</span>'; }).join(', '), 'odnośnik pokazuje „element w koszu”'] : null,
        ['audit', 'Wpis w dzienniku audytu', 'kto i kiedy przeniósł element do kosza']].filter(Boolean),
      undo: { ok: true, title: 'Da się cofnąć do ' + until, text: 'Element czeka ' + D.retention.trash + ' dni w koszu projektu (Ustawienia projektu → Retencja). Przywrócenie oddaje fragmenty, wektory i graf bez ponownego przetwarzania.' },
      noLocks: 'Blokady: brak. Element nie jest dowodem wydania, sprawy PSIRT ani zgłoszenia pod SLA.',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-del="go">' + icon('trash') + 'Przenieś do kosza</button>',
      onConfirm: o.onConfirm || function () {
        emit('action', { action: 'delete', ref: 'item:' + it.id });
        toast('Przeniesiono do kosza: ' + it.name + ' · do ' + until, { icon: 'trash', undo: function () { emit('action', { action: 'delete-undo', ref: 'item:' + it.id }); } });
      }
    });
  }
  function editWindow(ref, title) {
    var w = openWindow({ title: 'Edytuj', icon: 'edit', size: 'sm', body: '<div class="pj-form"><label>Nazwa</label><input class="input" name="title" value="' + esc(title) + '" autofocus></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-save>Zapisz</button>',
      onOpen: function (bd) { $('[data-save]', bd).addEventListener('click', function () { var v = $('[name="title"]', bd).value.trim(); w.close(); emit('action', { action: 'edit', ref: ref, value: v }); toast('Zapisano zmianę nazwy', { undo: function () { emit('action', { action: 'edit', ref: ref, value: title }); } }); }); } });
  }
  function forwardWindow(ref, title) {
    var w = openWindow({ title: 'Przekaż z komentarzem', icon: 'forward', size: 'sm', body: '<div class="pj-form"><label>Do</label>' + selectHtml('to', D.people.map(function (p) { return [p.id, p.name + ' · ' + p.fn]; }), 'mn') + '<label>Komentarz</label><textarea class="textarea" name="c" autofocus placeholder="Dlaczego przekazujesz?"></textarea><span class="pj-form-hint">' + esc(title) + '</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-send>' + icon('send') + 'Przekaż</button>',
      onOpen: function (bd) { $('[data-send]', bd).addEventListener('click', function () { var to = D.person($('[name="to"]', bd).value); w.close(); toast('Przekazano do: ' + to.name + ' (powiadomienie i e-mail)', { undo: function () {} }); }); } });
  }
  function shortcuts() {
    openWindow({ title: 'Skróty klawiaturowe', icon: 'zap', size: 'sm', body: '<dl class="pj-props" style="grid-template-columns:1fr auto">' +
      [['Paleta: projekt, moduł, zadanie, klient, komenda', 'Mod+K'], ['Panel projektu', 'Mod+\\'], ['Panel kontekstu', 'Mod+Shift+\\'], ['Tabela: poprzedni / następny wiersz', '↑ ↓'], ['Tabela: zaznacz wiersz', 'Spacja'], ['Zamknij wierzchnią warstwę', 'Esc']].map(function (r) { return '<dt>' + esc(r[0]) + '</dt><dd><kbd>' + esc(/Mod/.test(r[1]) ? kbd(r[1]) : r[1]) + '</kbd></dd>'; }).join('') + '</dl>' });
  }
  function copy(text, label) {
    try { if (navigator.clipboard) navigator.clipboard.writeText(text).catch(function () { /* clipboard denied for this origin */ }); } catch (e) { /* no clipboard */ }
    toast(label || 'Skopiowano', { icon: 'copy' });
  }
  command('panel.side', { title: 'Pokaż lub ukryj panel projektu', icon: 'panel-left', kbd: 'Mod+\\', run: function () { toggleSide(); } });
  command('panel.ctx', { title: 'Pokaż lub ukryj panel kontekstu', icon: 'panel-right', kbd: 'Mod+Shift+\\', run: function () { toggleCtx(); } });
  command('nav.toggle', { title: 'Zwiń lub rozwiń pasek TentaFlow', icon: 'nav-close', run: function () { toggleNav(); } });
  command('new.task', { title: 'Nowe zadanie', icon: 'board', run: function () { newItem('task'); } });
  command('new.ticket', { title: 'Nowe zgłoszenie klienta', icon: 'briefcase', run: function () { newItem('ticket'); } });
  command('new.item', { title: 'Dodaj element danych', icon: 'database', run: function () { newItem('item'); } });
  command('new.psirt', { title: 'Nowa sprawa PSIRT', icon: 'shield-alert', run: function () { newItem('psirt'); } });
  command('go.mywork', { title: 'Przejdź do: Moja praca', icon: 'check-square', href: 'p01-moja-praca.html' });
  command('go.sla', { title: 'Przejdź do: SLA', icon: 'gauge', href: 'p15-sla.html' });
  command('go.psirt', { title: 'Przejdź do: PSIRT', icon: 'shield-alert', href: 'p12-psirt.html' });
  command('shortcuts', { title: 'Skróty klawiaturowe', icon: 'zap', run: shortcuts });
  command('layout.reset', { title: 'Przywróć układ', icon: 'refresh', run: resetLayout });

  // =============================================================================
  // Escape, keys and delegated events
  // =============================================================================
  function escape() {
    if (menu) { closeMenu(); return true; }
    if (peek.el) { hidePeek(); return true; }
    if (pop) { closePop(); return true; }
    if (pal.open) { closePalette(); return true; }
    if (wins.length) { closeWindow(); return true; }
    if (app.classList.contains('nav-open')) { app.classList.remove('nav-open'); return true; }
    var sel = tables.filter(function (t) { return t.hasSelection(); })[0];
    if (sel) { sel.clearSelection(); return true; }
    if (root.getAttribute('data-ctx') === 'open') { toggleCtx(false); return true; }
    if (S.bp === 'narrow' && root.getAttribute('data-side') === 'open') { toggleSide(false); return true; }
    return false;
  }
  doc.addEventListener('keydown', function (e) {
    var mod = e.ctrlKey || e.metaKey;
    if (mod && !e.altKey && e.key.toLowerCase() === 'k') { e.preventDefault(); if (pal.open) closePalette(); else openPalette(); return; }
    if (mod && e.code === 'Backslash') { e.preventDefault(); if (e.shiftKey) toggleCtx(); else toggleSide(); return; }
    if (e.key === 'Escape' && escape()) { e.preventDefault(); return; }
    if ((e.key === 'Enter' || e.key === ' ') && e.target.matches && e.target.matches('[role="button"][tabindex="0"], .pj-tab[tabindex="0"]')) { e.preventDefault(); e.target.click(); }
  });
  doc.addEventListener('mousedown', function (e) {
    if (menu && !menu.el.contains(e.target) && !(menu.anchor.contains && menu.anchor.contains(e.target))) closeMenu();
    if (pop && !pop.el.contains(e.target) && !pop.anchor.contains(e.target)) closePop();
    if (peek.el && !peek.el.contains(e.target)) hidePeek();
  }, true);
  // a text cut with an ellipsis (or clamped to two lines) shows its full text in a tip, wherever it is
  function truncatedOf(el) {
    for (var i = 0; el && el !== app && i < 4; i++, el = el.parentElement) {
      if (el.nodeType !== 1 || el.children.length > 3) continue;
      var cs = getComputedStyle(el);
      if ((cs.textOverflow === 'ellipsis' && el.scrollWidth > el.clientWidth + 1) || (cs.webkitLineClamp && cs.webkitLineClamp !== 'none' && el.scrollHeight > el.clientHeight + 1)) return el;
    }
    return null;
  }
  app.addEventListener('mouseover', function (e) {
    // a tap also sends mouseover: without a pointer that hovers a tip or a peek card would only cover what was tapped
    if (window.matchMedia && window.matchMedia('(hover: none)').matches) return;
    if (!e.target.closest('[data-tip]')) { var tr = truncatedOf(e.target), full = tr && (tr.innerText || '').trim(); if (full) { tr.setAttribute('data-tip', full); tr.setAttribute('data-tip-auto', ''); } }
    var t = e.target.closest('[data-tip]');
    if (t !== tipMuted) tipMuted = null;
    if (t !== tipFor && t !== tipMuted) { if (t && !menu) showTip(t); else hideTip(); }
    var pk = e.target.closest('[data-peek]');
    if (pk && !pk.closest('.pj-peek')) {
      clearTimeout(peek.hide);
      if (peek.target !== pk) { clearTimeout(peek.show); peek.show = setTimeout(function () { if (!menu && !pal.open && !wins.length) showPeek(pk); }, 300); }
    } else if (peek.el && peek.el.contains(e.target)) clearTimeout(peek.hide);
    else if (peek.el || peek.show) { clearTimeout(peek.show); peek.show = 0; clearTimeout(peek.hide); peek.hide = setTimeout(hidePeek, 140); }
  });
  app.addEventListener('mouseleave', function () { hideTip(); });
  app.addEventListener('focusin', function (e) { var t = e.target.closest && e.target.closest('[data-tip]'); if (t && t.matches(':focus-visible')) showTip(t); });
  app.addEventListener('focusout', hideTip);
  app.addEventListener('mousedown', function (e) { tipMuted = e.target.closest('[data-tip]'); hideTip(); }, true);
  // dimmed actions explain themselves instead of acting
  app.addEventListener('click', function (e) {
    var d = e.target.closest && e.target.closest('[aria-disabled="true"]');
    if (d && !d.closest('.tf-menu')) { e.preventDefault(); e.stopPropagation(); toast(d.getAttribute('data-tip') || 'Ta akcja jest teraz niedostępna', { tone: 'info', icon: 'lock' }); }
  }, true);
  app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest) return;
    if (t.closest('.nav-toggle')) { app.classList.toggle('nav-open'); return; }
    if (t.closest('.nav-scrim')) { app.classList.remove('nav-open'); return; }
    if (t.classList.contains('pj-scrim')) { toggleSide(false); return; }
    if ((n = t.closest('.pj-tab'))) { if (t.closest('.pj-tab-close')) closeTab(n.getAttribute('data-tab')); else activateTab(n.getAttribute('data-tab')); return; }
    if ((n = t.closest('[data-pj-toggle]'))) { var w = n.getAttribute('data-pj-toggle'); if (w === 'side') toggleSide(); else if (w === 'ctx') toggleCtx(); else toggleNav(); return; }
    if ((n = t.closest('[data-pj-switch]'))) { openPop(n); return; }
    if ((n = t.closest('[data-tree-toggle]'))) { toggleTree(n.getAttribute('data-tree-toggle')); return; }
    if ((n = t.closest('[data-tree-pick]'))) { pickProject(n.getAttribute('data-tree-pick')); return; }
    if ((n = t.closest('[data-ctx-open-tab]'))) { var v = ctxState.view; if (v && v.ref) openTab({ ref: v.ref }); else if (v && v.openTab) openTab(v.openTab); return; }
    if ((n = t.closest('[data-ctx-menu]'))) { var cv = ctxState.view; openMenu(n, cv && cv.menu ? (typeof cv.menu === 'function' ? cv.menu() : cv.menu) : MENUS.item(n, cv && cv.ref), { align: 'end' }); return; }
    if ((n = t.closest('[data-ctx-tab]'))) { setCtxTab(n.getAttribute('data-ctx-tab')); return; }
    if ((n = t.closest('[data-menu]'))) {
      e.preventDefault();
      var mname = n.getAttribute('data-menu');
      if (menu && menu.anchor === n) { closeMenu(); return; }
      if (MENUS[mname]) openMenu(n, MENUS[mname](n, n.getAttribute('data-ref')), { align: n.getAttribute('data-menu-align') });
      else toast('Menu „' + mname + '” nie jest zarejestrowane', { tone: 'warn' });
      return;
    }
    if ((n = t.closest('[data-window-close]')) || t.closest('.window-close') || t.classList.contains('window-backdrop')) { closeWindow(); return; }
    if ((n = t.closest('[data-window]'))) { if (!openWindow(n.getAttribute('data-window'))) toast('Okno „' + n.getAttribute('data-window') + '” nie istnieje na tym ekranie', { tone: 'warn' }); return; }
    if ((n = t.closest('[data-toast]'))) { e.preventDefault(); toast(n.getAttribute('data-toast'), { tone: n.getAttribute('data-toast-tone') || undefined, undo: n.hasAttribute('data-toast-undo') ? function () { /* the mockup restores nothing */ } : null }); return; }
    if ((n = t.closest('[data-open-tab]'))) { e.preventDefault(); hidePeek(); openTab({ ref: n.getAttribute('data-open-tab') }); return; }
    if ((n = t.closest('[data-entity]'))) { hidePeek(); $$('.pj-row.is-active', work).forEach(function (r) { r.classList.remove('is-active'); }); if (n.classList.contains('pj-row') && work.contains(n)) n.classList.add('is-active'); showEntity(n.getAttribute('data-entity')); return; }
    if ((n = t.closest('[data-proc-open]'))) { var pp = n.getAttribute('data-proc-open').split(':'); procDiagram(pp[0], pp[1], { due: n.getAttribute('data-proc-due') }); return; }
    if ((n = t.closest('[data-copy]'))) { copy(n.getAttribute('data-copy'), n.getAttribute('data-copy-label') || 'Skopiowano do schowka'); return; }
    if ((n = t.closest('[data-cmd]'))) { if (!runCommand(n.getAttribute('data-cmd'), n.getAttribute('data-arg'), e)) toast('Nieznana komenda: ' + n.getAttribute('data-cmd'), { tone: 'warn' }); return; }
    if (t.closest('[data-palette-open]')) { openPalette(); return; }
    if ((n = t.closest('[data-item-fix]'))) { emit('action', { action: 'fix', ref: 'item:' + n.getAttribute('data-item-fix') }); return; }
    if ((n = t.closest('[data-item-retry]'))) { emit('action', { action: 'retry', ref: 'item:' + n.getAttribute('data-item-retry') }); return; }
    if ((n = t.closest('.pj-sec-head'))) {
      var sec = n.closest('.pj-sec'), open = sec.getAttribute('data-open') === 'false';
      sec.setAttribute('data-open', String(open)); n.setAttribute('aria-expanded', String(open));
      var secs = saved.sections || {}; secs[sec.getAttribute('data-sec')] = open; persist({ sections: secs });
      return;
    }
  });
  // Links inside content (work area, context panel, windows, cards, toasts) to ANOTHER screen open in a new tab; the project panel,
  // the sidebar, menus and the palette navigate. A link to the same screen (scene or view of this screen) stays in place.
  doc.addEventListener('click', function (e) {
    var a = e.target.closest && e.target.closest('a[href]');
    if (!a || e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || a.target === '_blank' || a.hasAttribute('data-same-tab')) return;
    if (a.closest('.sidebar, .pj-side, .pj-tabs, .tf-menu, .pj-pal, .pj-pop, .screen-header, .screen-bar')) return;
    if (!a.closest('.pj-work, .pj-ctx, .window-backdrop, .pj-peek, .pj-toasts, .pj-tabpage')) return;
    var href = a.getAttribute('href');
    if (!href || href.charAt(0) === '#' || /^(mailto|tel|javascript):/.test(href)) return;
    var url = new URL(href, location.href);
    if (url.pathname === location.pathname && url.protocol === location.protocol) return;
    e.preventDefault();
    window.open(url.href, '_blank', 'noopener');
  }, true);
  // [data-pj-search="table"] fields filter a table at every keystroke
  app.addEventListener('input', function (e) {
    var name = e.target.getAttribute && e.target.getAttribute('data-pj-search');
    if (name === null || name === undefined) return;
    var tb = tableByName(name || 'main');
    if (tb) tb.setSearch(e.target.value);
  });
  // header controls outside .app (reset)
  doc.addEventListener('click', function (e) {
    var c = e.target.closest && e.target.closest('[data-cmd]');
    if (c && !c.closest('.app')) runCommand(c.getAttribute('data-cmd'), c.getAttribute('data-arg'), e);
  });

  // =============================================================================
  // Boot
  // =============================================================================
  renderNav();
  renderSide();
  buildCtx();
  buildTabs();
  ensureFixWindow();
  // a screen whose mockup content exists only for some projects (data-projects="nextapp") shows an honest empty state for the
  // others instead of that project's data under another header (the screen script still renders, hidden behind it)
  (function () {
    var only = root.getAttribute('data-projects');
    if (!only || only.split(',').indexOf(S.project) >= 0) return;
    var p = D.project(S.project), key = root.getAttribute('data-nav') || '', mod = D.modules.filter(function (m) { return 'mod:' + m.id === key; })[0];
    var label = mod ? mod.label : (homeTab && homeTab.title) || 'Ten widok', first = D.project(only.split(',')[0]);
    root.setAttribute('data-out-of-scope', '');
    work.insertAdjacentHTML('beforeend', '<div class="pj-scope-empty"><div class="pj-empty">' + icon(mod ? mod.icon : 'folder') + '<b>' + esc(label) + ' · ' + esc(p.fullName) + '</b>' +
      '<span>' + (mod && p.modules.indexOf(mod.id) < 0 ? 'Moduł jest wyłączony w tym projekcie. Włączysz go w Ustawieniach projektu, w sekcji Moduły.' : 'Projekt nie ma jeszcze danych w tym module.') + ' Moduł pokazujemy w zestawie na projekcie ' + esc(first.name) + '.</span>' +
      '<div class="pj-actions">' + (mod && p.modules.indexOf(mod.id) < 0 ? '<a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + esc(p.id) + '">' + icon('settings') + 'Moduły projektu</a>' : '') + '<a class="btn btn-sm" href="' + esc((location.pathname.split('/').pop() || '') + '?projekt=' + first.id) + '" data-same-tab>' + icon('folder') + 'Pokaż na projekcie ' + esc(first.name) + '</a></div></div></div>');
  })();
  $$('.pj-resize', root).forEach(bindResize);
  if (ctxEl && $('.pj-ctx-grip', ctxEl)) bindGrip($('.pj-ctx-grip', ctxEl));
  applyWidths();
  applyBp(bpOf(frameW()), true);
  if (frame && window.ResizeObserver) new ResizeObserver(function () { var bp = bpOf(frameW()); if (bp !== S.bp) { applyBp(bp); afterLayout(); } }).observe(frame);
  markScenes();
  hydrate(app);
  $$('.screen-header kbd[data-kbd]').forEach(function (k) { k.textContent = kbd(k.getAttribute('data-kbd')); });

  window.PJ = {
    D: D, screen: SCREEN, shell: root, app: app,
    scene: scene, on: function (n, fn) { (listeners[n] = listeners[n] || []).push(fn); }, off: function (n, fn) { listeners[n] = (listeners[n] || []).filter(function (f) { return f !== fn; }); },
    toast: toast, note: note, menu: openMenu, closeMenu: closeMenu, registerMenu: registerMenu, itemMenu: itemMenu, window: openWindow, closeWindow: closeWindow,
    openTab: openTab, closeTab: closeTab, activateTab: activateTab, ctx: setCtx, ctxTab: setCtxTab, showEntity: showEntity, palette: openPalette, closePalette: closePalette,
    setProject: setProject, project: function () { return D.project(S.project); }, level: level, bp: function () { return S.bp; },
    setMe: function (id) { id = JAKO || id; if (!D.person(id)) return; D.me = id; renderMe(); var todo = (D.work[roleOf(id)] || D.work.pm).today.length, c = $('[data-nav-key="moja-praca"] .pj-nav-count', side); if (c) c.textContent = todo; emit('me', D.person(id)); },
    me: function () { return D.person(D.me); },
    isPhone: isPhone, seen: seen, touch: touch, dock: dock, toggleSide: toggleSide, toggleCtx: toggleCtx, toggleNav: toggleNav, resetLayout: resetLayout, slaViews: slaViews, setNav: function (key) { root.setAttribute('data-nav', key); markNav(); renderProjTree(); renderTabs(); },
    table: table, tableByName: tableByName, filterChips: filterChips, command: command, runCommand: runCommand, newItem: newItem, emit: emit, typeIcon: typeIcon, procOfType: procOfType, stepRule: stepRule,
    clock: clock, clockCards: clockCards, procHtml: procHtml, procDiagram: procDiagram, procHighlight: procHighlight,
    diagramView: diagramView, procLegendHtml: procLegendHtml, bindProcLegend: bindProcLegend, setHomeTab: setHomeTab,
    effectsWindow: effectsWindow, impactWindow: impactWindow, tabRenderer: tabRenderer, canApp: canApp, registerItemTabs: registerItemTabs, md: md, deleteItemWindow: deleteItemWindow, setInboxCount: setInboxCount,
    avatar: avatar, who: who, st: st, typeBadge: typeBadge, prio: prio, confBadge: confBadge, rowHtml: rowHtml, entityInfo: entityInfo, viewOf: viewOf, itemState: function (s) { return ITEM_STATE[s]; },
    stepLabel: stepLabel, sizeText: sizeText, icon: icon, bind: bind, hydrate: hydrate, place: function (node, anchor, opts) { layer.appendChild(node); placeIn(node, anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : anchor, opts); }, layer: layer,
    ui: { get: function (k, fb) { return saved[k] === undefined ? fb : saved[k]; }, set: function (k, v) { var p = {}; p[k] = v; persist(p); } },
    esc: esc, fold: fold, fuzzy: fuzzy, highlight: highlight, plural: plural, copy: copy, kbd: kbd, el: el
  };
  if (root.querySelector('.pj-body')) readNote();
  // the shared "Nowe zadanie" window (PJ.newTask) loads in order, before the screen's own script, so every screen can open it synchronously
  (function () {
    var me = doc.currentScript, base = me && me.src ? me.src.replace(/pj\.js(\?.*)?$/, '') : 'shared/';
    var css = doc.createElement('link'); css.rel = 'stylesheet'; css.href = base + 'newtask.css?v=1'; doc.head.appendChild(css);
    // the phone rules come after the styles of the screen, which stand in the head already
    var ph = doc.createElement('link'); ph.rel = 'stylesheet'; ph.href = base + 'phone.css?v=1'; doc.head.appendChild(ph);
    doc.write('<script src="' + base + 'newtask.js?v=1"><\/script>');
  })();
})();
