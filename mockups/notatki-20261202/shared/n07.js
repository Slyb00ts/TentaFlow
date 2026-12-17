// ===== File: n07.js - N07 Projekt: attach popover with the two sharing levels, "Projekt" context tab (bridges), graph-join illustration, outside-view comparison, no-addon scene =====
//
// Classic script, no dependencies, works from file://. Load after shared/data.js and shared/notatki.js.
// Uses only the public surface of window.NT and window.NT_DATA; it never touches the WebGL engine (shared/graf.js).
//
// SCENES (mockup only): buttons [data-n07-scene-set] in .screen-header load the page again with
// ?scene=podepnij|mosty|graf|spoza|bez-addonu, so every scene starts from untouched sample data.
//   podepnij     popover "Podepnij do projektu" open under the project chip of the meta row
//   mosty        context tab "Projekt": bridges between the note and the project's knowledge
//   graf         context tab "Graf": the two graphs joined by shared entity names
//   spoza        the same note as seen by a project member and by a recipient outside the project
//   bez-addonu   installation without the Projekty addon: the shell flag data-projects="off" (NT.setProjects(false))
//
// STATE ON THE PAGE  .app[data-n07-scene="attach|bridges|graph|outside|noaddon"]; the addon flag is the shell's own
//                    .nt-shell[data-projects="off"].
// MARKUP HOOKS       [data-n07-pop] opens the popover, [data-n07="pop"] is the popover, [data-n07-scene-only="scene"] is shown
//                    in one scene, .n07-bridge[data-bridge] marks a bridge mention in the prose. Static project-only markup
//                    inside the shell carries the shell's [data-projects-only]; [data-n07-needs="projekty"] is only for the
//                    platform sidebar entry, which sits outside .nt-shell.
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA, S = NT && NT.active;
  if (!S || !D) return;

  var doc = document, app = S.app, root = S.root;
  var ctx = root.querySelector('.nt-ctx'), docEl = root.querySelector('.nt-doc'), body = root.querySelector('[data-nt="body"]');
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var esc = NT.esc, icon = NT.icon, fold = NT.fold, plural = NT.plural;

  function $(sel, el) { return (el || doc).querySelector(sel); }
  function $$(sel, el) { return Array.prototype.slice.call((el || doc).querySelectorAll(sel)); }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  function projects() { return !S.projectsOff(); }
  function cur() { return S.active ? D.note(S.active) : null; }
  function people(n) { return n + ' ' + plural(n, 'osoba', 'osoby', 'osób'); }

  // ----- Sample data of this screen -----
  var NOTE = 'n-przetarg';
  var SCENES = { podepnij: 'attach', mosty: 'bridges', graf: 'graph', spoza: 'outside', 'bez-addonu': 'noaddon' };
  // people who can read the knowledge of each project today
  var MEMBERS = { 'prj-12': 12, 'prj-7': 9, 'prj-15': 6 };
  var FILES = {
    opz: 'OPZ_Platforma_AI_v3.pdf',
    umowa: 'Wzor_umowy_zal_5.docx',
    sla: 'SLA_zalacznik_3.xlsx',
    powierzenie: 'Umowa_powierzenia_wzor.docx',
    referencje: 'Referencje_wykonawcy.pdf'
  };
  // Bridges = entities found both in a note and in the knowledge of the project it is attached to.
  // Keyed by "<note>@<project>": the same note attached to another project has other bridges (here: none).
  var BRIDGES = {
    'n-przetarg@prj-12': [
      { id: 'okno', name: 'okno serwisowe', kind: 'topic', aliases: ['okno serwisowe', 'okna serwisowe', 'okien serwisowych'], notes: ['n-przetarg', 'n-euvic'], hits: [
        { file: 'opz', loc: 's. 14 · pkt 4.2.1', quote: 'Dostępność liczy się z wyłączeniem uzgodnionych okien serwisowych, nie dłuższych niż 4 godziny w miesiącu.' },
        { file: 'umowa', loc: '§ 7 ust. 2', quote: 'Okno serwisowe wymaga zgłoszenia Zamawiającemu z wyprzedzeniem 5 dni roboczych.' }
      ] },
      { id: 'dostepnosc', name: 'dostępność 99,5%', kind: 'topic', aliases: ['dostępność 99,5%', 'dostępności 99,5%'], notes: ['n-przetarg', 'm-opz-r4'], hits: [
        { file: 'opz', loc: 's. 14 · pkt 4.2.1', quote: 'Wykonawca zapewni dostępność Systemu na poziomie 99,5% w ujęciu miesięcznym.' },
        { file: 'sla', loc: 'arkusz Parametry · wiersz 6', quote: 'Dostępność 99,5% - kara umowna 0,2% wynagrodzenia za każde 0,1 p.p. poniżej progu.' }
      ] },
      { id: 'administrator', name: 'administrator danych', kind: 'topic', aliases: ['administrator danych', 'administratorem danych', 'administratora danych'], notes: ['n-przetarg', 'm-prawny'], hits: [
        { file: 'opz', loc: 's. 31 · pkt 6.2.3', quote: 'Administratorem danych przetwarzanych w Systemie pozostaje Zamawiający.' },
        { file: 'powierzenie', loc: '§ 2 ust. 1', quote: 'Administrator danych powierza Wykonawcy przetwarzanie danych użytkowników Systemu.' }
      ] },
      { id: 'transkrypcja', name: 'transkrypcja mowy', kind: 'topic', aliases: ['transkrypcja mowy', 'transkrypcję mowy', 'transkrypcji mowy'], notes: ['n-przetarg'], hits: [
        { file: 'opz', loc: 's. 22 · pkt 5.4', quote: 'System zapewnia transkrypcję mowy w języku polskim bez przesyłania nagrań poza infrastrukturę Zamawiającego.' }
      ] },
      { id: 'euvic', name: 'Euvic', kind: 'org', aliases: ['Euvic'], notes: ['n-przetarg', 'n-euvic'], hits: [
        { file: 'referencje', loc: 's. 3', quote: 'Wdrożenie asystenta dokumentów dla Euvic: 400 użytkowników, odbiór w 2026 roku.' }
      ] }
    ]
  };
  Object.keys(BRIDGES).forEach(function (key) { BRIDGES[key].forEach(function (b) { b.folded = b.aliases.map(fold); }); });

  var scene = 'attach', applying = false, lastBp = S.bp;
  var counts = {}, expanded = {};

  function bridgesOf(n) { return projects() && n && n.project && !n.trashed ? BRIDGES[n.id + '@' + n.project] || [] : []; }
  function bridgeById(list, id) { for (var i = 0; i < list.length; i++) if (list[i].id === id) return list[i]; return null; }
  function sharedWith(n, prjId) { return (n.shared || []).some(function (s) { return s.kind === 'project' && s.id === prjId; }); }
  // only the author changes the attachment; a recipient sees the chip (when she belongs to the project) but cannot move it
  function canChange(n) { return !!n && !n.trashed && !n.sharedWithMe && n.author === D.me; }

  // =============================================================================
  // Bridge mentions in the prose
  // =============================================================================
  function textNodes(el, skip) {
    var out = [], w = doc.createTreeWalker(el, NodeFilter.SHOW_TEXT, null), t;
    while ((t = w.nextNode())) { if (!t.parentNode.closest(skip)) out.push(t); }
    return out;
  }
  function isWordChar(c) { return !!c && /[a-z0-9]/.test(c); }
  function undecorate(el) {
    $$('.n07-bridge', el).forEach(function (s) {
      var p = s.parentNode;
      while (s.firstChild) p.insertBefore(s.firstChild, s);
      p.removeChild(s);
      p.normalize();
    });
  }
  // Wraps every mention of a bridge entity; returns how many times each one occurs.
  function decorate(el, list) {
    var found = {};
    undecorate(el);
    if (!list.length) return found;
    textNodes(el, 'a, svg, figure, code, pre, .nt-mention, .nt-tag').forEach(function (t) {
      var f = fold(t.nodeValue), hits = [];
      list.forEach(function (b) {
        b.folded.forEach(function (alias) {
          var i = 0;
          while ((i = f.indexOf(alias, i)) >= 0) {
            if (!isWordChar(f[i - 1]) && !isWordChar(f[i + alias.length])) hits.push({ s: i, e: i + alias.length, id: b.id });
            i += alias.length;
          }
        });
      });
      if (!hits.length) return;
      hits.sort(function (a, b) { return a.s - b.s || b.e - a.e; });
      var keep = [], end = 0;
      hits.forEach(function (h) { if (h.s >= end) { keep.push(h); end = h.e; } });
      // from the end of the text node, so earlier offsets stay valid
      for (var k = keep.length - 1; k >= 0; k--) {
        var r = doc.createRange(), span = doc.createElement('span');
        r.setStart(t, keep[k].s);
        r.setEnd(t, keep[k].e);
        span.className = 'n07-bridge';
        span.setAttribute('data-bridge', keep[k].id);
        r.surroundContents(span);
        found[keep[k].id] = (found[keep[k].id] || 0) + 1;
      }
    });
    return found;
  }
  function markBridges() { counts = body ? decorate(body, bridgesOf(cur())) : {}; }
  // The shell counts words by turning every tag into a space, so a marker that ends right before a comma or a question
  // mark would add a "word" to the status bar and to Info. The count is taken as if the markers were not there.
  var countWords = D.wordCount;
  D.wordCount = function (html) { return countWords(String(html).replace(/<span class="n07-bridge[^>]*>([^<]*)<\/span>/g, '$1')); };
  // One-line quote: starts a few words before the entity, so the highlighted name is never the part that gets cut off.
  function quoteHtml(b, text) {
    var f = fold(text);
    for (var a = 0; a < b.folded.length; a++) {
      var at = f.indexOf(b.folded[a]);
      if (at < 0) continue;
      var from = at > 24 ? text.indexOf(' ', at - 22) + 1 : 0;
      if (from > at) from = at;
      return (from ? '… ' : '') + esc(text.slice(from, at)) + '<mark>' + esc(text.slice(at, at + b.folded[a].length)) + '</mark>' + esc(text.slice(at + b.folded[a].length));
    }
    return esc(text);
  }
  function showInNote(id) {
    var spans = $$('.n07-bridge[data-bridge="' + id + '"]', body);
    if (!spans.length) return;
    if (S.bp === 'phone') S.setZone('work');
    spans[0].scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' });
    spans.forEach(function (s) { s.classList.remove('is-flash'); });
    void body.offsetWidth;
    spans.forEach(function (s) { s.classList.add('is-flash'); });
  }

  // ----- Card on a bridge mention: the project files that mention the same entity. Shown and hidden with the pointer, no delay. -----
  var bcard = { el: null, on: null };
  function hideBridgeCard() {
    if (bcard.el) bcard.el.remove();
    if (bcard.on) bcard.on.classList.remove('is-on');
    bcard.el = null; bcard.on = null;
  }
  function showBridgeCard(span) {
    hideBridgeCard();
    var inView = span.closest('.n07-view'), n = inView ? D.note(NOTE) : cur();
    var list = inView ? BRIDGES[NOTE + '@prj-12'] : bridgesOf(n), b = bridgeById(list || [], span.getAttribute('data-bridge'));
    var prj = D.project(inView ? 'prj-12' : n && n.project);
    if (!b || !prj || S.bp === 'phone') return;
    var el = doc.createElement('div'), times = inView ? 0 : counts[b.id] || 0;
    el.className = 'nt-hovercard n07-bcard';
    el.setAttribute('role', 'tooltip');
    el.innerHTML = '<div class="n07-bcard-top"><span class="nt-kdot" data-kind="' + b.kind + '"></span><b>' + esc(b.name) + '</b><span class="chip nt-chip-project">' + icon('link') + 'most · ' + prj.code + '</span></div>' +
      '<div class="n07-bcard-sub">W wiedzy projektu „' + esc(prj.name) + '”:</div>' +
      b.hits.map(function (h) { return '<div class="n07-bcard-file">' + icon('file') + '<span class="n">' + esc(FILES[h.file]) + '</span><span class="l">' + esc(h.loc) + '</span></div>'; }).join('') +
      '<div class="n07-bcard-foot">' + (times ? 'W tej notatce ' + times + '× · ' : '') + 'cytaty i fragmenty w zakładce Projekt</div>';
    S.layer.appendChild(el);
    // a mention that wraps is anchored by its first line
    NT.place(el, span.getClientRects()[0] || span, { gap: 8 });
    span.classList.add('is-on');
    bcard.el = el; bcard.on = span;
  }

  // =============================================================================
  // Note header: the project chip of the meta row is the control "Podepnij do projektu"
  // =============================================================================
  var prjHook = $('[data-nt="project"]', root);
  // The shell renders the chip as a link to this very screen. Here it keeps its look and width (the one-line meta row was
  // fitted with it) and only changes its role: it opens the popover. Somebody else's note keeps a plain, static chip.
  function decorateChip() {
    var el = prjHook && prjHook.firstElementChild, n = cur();
    if (!el || !n) return;
    var prj = n.project && D.project(n.project);
    el.setAttribute('data-n07-chip', canChange(n) ? 'control' : 'static');
    el.removeAttribute('href');
    if (!canChange(n)) {
      el.classList.remove('nt-chip-btn');
      if (prj) el.setAttribute('data-tip', 'Projekt: ' + prj.name + ' · podpięcie zmienia autor notatki'); else el.hidden = true;
      return;
    }
    el.setAttribute('data-n07-pop', 'head');
    el.setAttribute('role', 'button');
    el.setAttribute('tabindex', '0');
    el.setAttribute('aria-haspopup', 'dialog');
    el.setAttribute('aria-label', 'Podepnij do projektu' + (prj ? ' - teraz ' + prj.code + ' ' + prj.name : ''));
    if (!prj) el.setAttribute('data-tip', 'Podepnij do projektu');
    syncTriggers();
  }
  // Everything of this screen that follows the note's project and sharing.
  function onHead() {
    hideBridgeCard();
    decorateChip();
    markBridges();
    renderPanes();
    syncPop();
  }
  // The shell redraws the header on its own after a drag onto a project, a move or a tag change without an event
  // (only refreshNoteHead fires 'note:head'), so a fresh, undecorated chip is the signal that the metadata changed.
  if (prjHook && window.MutationObserver) new MutationObserver(function () {
    var el = prjHook.firstElementChild;
    if (el && !el.hasAttribute('data-n07-chip')) onHead();
  }).observe(prjHook, { childList: true });

  // ----- The two levels: attaching and sharing with the project's members -----
  function refresh(n) {
    D.touch();
    S.lists.forEach(function (l) { l.compute(true); });
    S.refreshCounts();
    // redraws header, rows and Info, then fires 'note:head', which brings this screen's parts up to date (onHead)
    if (cur() === n) S.refreshNoteHead();
  }
  function setProject(n, id, quiet) {
    var prev = n.project || null;
    id = id || null;
    if (!canChange(n) || prev === id) return;
    if (id) n.project = id; else delete n.project;
    refresh(n);
    if (quiet) return;
    var p = id && D.project(id), was = prev && D.project(prev);
    var text = p ? (was ? 'Przepięto z ' + was.code + ' do ' : 'Podpięto do ') + p.code + ' · ' + p.name
      : 'Odpięto od ' + was.code + (sharedWith(n, prev) ? ' · udostępnienie członkom zostaje, to osobny poziom' : ' · ' + was.name);
    S.toast(text, { icon: 'link', undo: function () { setProject(n, prev, true); } });
  }
  function setMemberShare(n, id, on, quiet) {
    if (!canChange(n) || !id || sharedWith(n, id) === on) return;
    if (on) n.shared = (n.shared || []).concat([{ kind: 'project', id: id, role: 'read' }]);
    else n.shared = n.shared.filter(function (s) { return !(s.kind === 'project' && s.id === id); });
    refresh(n);
    if (quiet) return;
    var p = D.project(id);
    S.toast(on ? 'Udostępniono członkom ' + p.code + ' · ' + people(MEMBERS[id]) + ' z dostępem do wiedzy projektu'
      : 'Cofnięto udostępnienie członkom ' + p.code + ' · podpięcie zostaje', { icon: 'users', undo: function () { setMemberShare(n, id, !on, true); } });
  }

  // =============================================================================
  // Popover "Podepnij do projektu"
  // =============================================================================
  var pop = { el: $('[data-n07="pop"]', app), open: false, trigger: null, kind: 'head', items: [], sel: 0 };
  var popInput = $('[data-n07="pop-input"]', pop.el), popList = $('[data-n07="pop-list"]', pop.el);
  S.layer.appendChild(pop.el);

  function syncTriggers() {
    var anchor = pop.open ? popAnchor() : null;
    $$('[data-n07-pop]', app).forEach(function (b) { b.setAttribute('aria-expanded', b === anchor ? 'true' : 'false'); });
  }
  function renderPopList() {
    var n = cur(), q = fold(popInput.value.trim());
    pop.items = [];
    D.projects.forEach(function (p) {
      var m = q ? NT.fuzzy(q, fold(p.name + ' ' + p.code)) : { score: 0, pos: [] };
      if (m) pop.items.push({ p: p, score: m.score, pos: m.pos });
    });
    if (q) pop.items.sort(function (a, b) { return b.score - a.score; });
    pop.sel = clamp(pop.sel, 0, Math.max(0, pop.items.length - 1));
    if (!pop.items.length) {
      popList.innerHTML = '<div class="n07-pop-none">' + (D.projects.length ? 'Żaden z Twoich projektów nie pasuje do „' + esc(popInput.value.trim()) + '”.' : 'Nie należysz jeszcze do żadnego projektu.') + '</div>';
      popInput.removeAttribute('aria-activedescendant');
      return;
    }
    popList.innerHTML = pop.items.map(function (it, i) {
      var p = it.p, on = !!n && n.project === p.id, cut = p.name.length;
      var namePos = it.pos.filter(function (x) { return x < cut; }), codePos = it.pos.filter(function (x) { return x > cut; }).map(function (x) { return x - cut - 1; });
      return '<div class="n07-pop-row' + (i === pop.sel ? ' is-active' : '') + '" role="option" id="n07-opt-' + p.id + '" data-prj="' + p.id + '" aria-selected="' + (on ? 'true' : 'false') + '">' +
        '<span class="nt-kdot" data-kind="project"></span>' +
        '<span class="n07-pop-main"><span class="n07-pop-name">' + NT.highlight(p.name, namePos) + '</span>' +
        '<span class="n07-pop-sub"><span class="n07-pop-code">' + NT.highlight(p.code, codePos) + '</span> · Twoja rola: ' + esc(p.role) + ' · ' + people(MEMBERS[p.id] || 0) + '</span></span>' +
        (on ? '<span class="n07-pop-on">' + icon('check') + 'Podpięta</span>' : '') + '</div>';
    }).join('');
    popInput.setAttribute('aria-activedescendant', 'n07-opt-' + pop.items[pop.sel].p.id);
  }
  function selectPop(i) {
    if (!pop.items.length) return;
    pop.sel = (i + pop.items.length) % pop.items.length;
    $$('.n07-pop-row', popList).forEach(function (r, k) { r.classList.toggle('is-active', k === pop.sel); });
    popInput.setAttribute('aria-activedescendant', 'n07-opt-' + pop.items[pop.sel].p.id);
    var row = popList.children[pop.sel];
    if (row && row.scrollIntoView) row.scrollIntoView({ block: 'nearest' });
  }
  function syncLevels() {
    var n = cur(), prj = n && n.project && D.project(n.project), on = !!prj && sharedWith(n, prj.id);
    var state = $('[data-n07="attach-state"]', pop.el), toggle = $('[data-n07-share-toggle]', pop.el), count = $('[data-n07="share-count"]', pop.el);
    state.textContent = prj ? prj.code + ' · ' + prj.name : 'niepodpięta';
    state.classList.toggle('is-on', !!prj);
    $('[data-n07-detach]', pop.el).hidden = !prj;
    toggle.classList.toggle('on', on);
    toggle.setAttribute('aria-checked', on ? 'true' : 'false');
    toggle.disabled = !prj;
    var others = n ? (n.shared || []).filter(function (s) { return s.kind === 'project' && (!prj || s.id !== prj.id); }).map(function (s) { return D.project(s.id).code; }) : [];
    var still = others.length ? 'Nadal udostępniona członkom ' + others.join(', ') + ' - zmienisz to w oknie udostępniania.' : '';
    count.innerHTML = prj ? (on ? 'Czytelnicy: ' : 'Dostęp do wiedzy projektu: ') + '<b>' + people(MEMBERS[prj.id] || 0) + '</b>' + (still ? '<br>' + still : '')
      : still || 'Wybierz projekt, aby udostępnić notatkę jego członkom.';
  }
  function syncPop() {
    if (!pop.open) return;
    if (!canChange(cur()) || !projects()) { closePop(); return; }
    renderPopList();
    syncLevels();
    placePop();
    syncTriggers();
  }
  // A change re-renders the header control and the "Projekt" pane, so the trigger is looked up again by its kind.
  function popAnchor() {
    function visible(el) { return el && el.isConnected && el.getClientRects().length ? el : null; }
    return visible(pop.trigger) || visible($('[data-n07-pop="' + pop.kind + '"]', root)) || visible($('[data-n07-pop="head"]', root));
  }
  function placePop() {
    if (!pop.open) return;
    var el = pop.el, anchor = popAnchor();
    // on a phone the popover is a bottom sheet placed by CSS
    if (S.bp === 'phone') { el.style.left = ''; el.style.top = ''; return; }
    if (!anchor) {
      var L = S.layer.getBoundingClientRect(), x = L.left + (L.width - el.offsetWidth) / 2;
      anchor = { left: x, right: x, top: L.top + 96, bottom: L.top + 96, width: 0, height: 0 };
    }
    // stay over the work area while it is wide enough: the context panel next to it shows the result of every choice
    var a = anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : anchor, work = $('.nt-work', root).getBoundingClientRect();
    var w = el.offsetWidth, left = work.width >= w + 16 ? clamp(a.left, work.left + 8, work.right - 8 - w) : a.left;
    NT.place(el, { left: left, right: left, top: a.top, bottom: a.bottom, width: 0, height: a.height }, { gap: 6 });
  }
  function openPop(trigger) {
    var n = cur();
    if (!projects() || !canChange(n)) return;
    hideBridgeCard();
    S.closeMenu();
    pop.trigger = trigger || $('[data-n07-pop="head"]', root);
    if (!pop.trigger) return;
    pop.kind = pop.trigger.getAttribute('data-n07-pop');
    pop.open = true;
    pop.el.hidden = false;
    popInput.value = '';
    // start on the attached project, so Enter confirms what is already there and the arrows move from it
    pop.sel = Math.max(0, D.projects.map(function (p) { return p.id; }).indexOf(n.project));
    renderPopList();
    syncLevels();
    placePop();
    syncTriggers();
    popInput.focus({ preventScroll: true });
  }
  function closePop(refocus) {
    if (!pop.open) return false;
    var t = popAnchor();
    pop.open = false;
    pop.el.hidden = true;
    syncTriggers();
    if (refocus && t) t.focus({ preventScroll: true });
    return true;
  }
  function choose(id) {
    var n = cur();
    if (!n || !id) return;
    setProject(n, id);
    popInput.focus({ preventScroll: true });
  }
  popInput.addEventListener('input', function () { pop.sel = 0; renderPopList(); placePop(); });
  popInput.addEventListener('keydown', function (e) {
    var d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (d) { e.preventDefault(); selectPop(pop.sel + d); }
    else if (e.key === 'Home' && !popInput.value) { e.preventDefault(); selectPop(0); }
    else if (e.key === 'End' && !popInput.value) { e.preventDefault(); selectPop(pop.items.length - 1); }
    else if (e.key === 'Enter') { e.preventDefault(); if (pop.items[pop.sel]) choose(pop.items[pop.sel].p.id); }
  });
  popList.addEventListener('mousemove', function (e) {
    var row = e.target.closest('.n07-pop-row');
    if (row && !row.classList.contains('is-active')) selectPop(Array.prototype.indexOf.call(popList.children, row));
  });
  // rows are picked with the pointer while the caret stays in the search field
  pop.el.addEventListener('mousedown', function (e) { if (!e.target.closest('input, a, button')) e.preventDefault(); });

  // =============================================================================
  // Context tab "Projekt"
  // =============================================================================
  var prjPane = $('[data-ctx-pane="project"]', ctx), graphPane = $('[data-ctx-pane="graph"]', ctx);
  function secTitle(label, count, ic) { return '<div class="nt-ctx-sec-title">' + icon(ic) + label + (count === null ? '' : '<span class="n">' + count + '</span>') + '</div>'; }
  function emptyNote() { return '<div class="nt-empty is-static">' + icon('file-text') + '<b>Brak otwartej notatki</b><span>Kontekst pokaże projekt, mosty i graf otwartej notatki.</span></div>'; }
  function renderProject() {
    var n = cur();
    if (!prjPane) return;
    if (!n) { prjPane.innerHTML = emptyNote(); return; }
    var prj = projects() && n.project && D.project(n.project);
    if (!prj) {
      prjPane.innerHTML = '<div class="nt-empty is-static">' + icon('folder') + '<b>Notatka nie jest podpięta do projektu</b>' +
        '<span>Po podpięciu zobaczysz tu mosty: encje wspólne dla tej notatki i wiedzy projektu, razem z plikami, w których występują.</span>' +
        (canChange(n) ? '<button class="btn btn-primary btn-sm" type="button" data-n07-pop="pane">' + icon('plus') + 'Podepnij do projektu</button>' : '') + '</div>';
      return;
    }
    var list = bridgesOf(n), shared = sharedWith(n, prj.id), own = canChange(n);
    var total = D.count('project:' + prj.id) - 1;
    var siblings = D.notes.filter(function (x) { return x.project === prj.id && x.id !== n.id && !x.trashed && x.id.charCodeAt(0) !== 103; })
      .sort(function (a, b) { return a.modified < b.modified ? 1 : -1; }).slice(0, 4);
    prjPane.innerHTML =
      '<section class="n07-prj">' +
        '<div class="n07-prj-head"><span class="n07-prj-ico">' + icon('folder') + '</span>' +
        '<div class="n07-prj-name"><b>' + esc(prj.name) + '</b><span>' + prj.code + ' · Twoja rola: ' + esc(prj.role) + '</span></div></div>' +
        '<div class="n07-prj-state"><span class="chip nt-chip-project">' + icon('link') + 'Podpięta</span>' +
        (shared ? '<span class="chip">' + icon('users') + 'Członkowie czytają · ' + people(MEMBERS[prj.id] || 0) + '</span>' : '<span class="chip">' + icon('lock') + 'Bez udostępnienia członkom</span>') + '</div>' +
        '<div class="n07-prj-links"><a class="n07-link" href="../projekty-praca-20260929/index.html"><!-- otwiera: aplikacja Projekty (osobny zestaw mockupów) -->Otwórz projekt' + icon('external') + '</a>' +
        (own ? '<button class="n07-link" type="button" data-n07-pop="pane">Zmień podpięcie</button>' : '') + '</div>' +
      '</section>' +
      '<section>' + secTitle('Mosty', list.length, 'merge') +
        (list.length ? '<p class="n07-sec-sub">Encje, które występują i w tej notatce, i w wiedzy projektu.</p><div class="n07-bridges">' + list.map(function (b) {
          var open = !!expanded[b.id], times = counts[b.id] || 0;
          return '<div class="n07-brow" data-bridge="' + b.id + '" data-open="' + (open ? 'true' : 'false') + '">' +
            '<button class="n07-brow-head" type="button" aria-expanded="' + (open ? 'true' : 'false') + '">' + icon('chevron-r', 'n07-chev') + '<span class="nt-kdot" data-kind="' + b.kind + '"></span>' +
            '<span class="n07-brow-main"><span class="n07-brow-name">' + esc(b.name) + '</span><span class="n07-brow-sub">' + times + '× w notatce · ' + b.hits.length + ' ' + plural(b.hits.length, 'plik projektu', 'pliki projektu', 'plików projektu') + '</span></span></button>' +
            '<div class="n07-brow-body"' + (open ? '' : ' hidden') + '>' + b.hits.map(function (h) {
              return '<div class="n07-file">' + icon('file') + '<div class="n07-file-main"><div class="n07-file-top"><span class="n07-file-name" data-tip="' + esc(FILES[h.file]) + '">' + esc(FILES[h.file]) + '</span><span class="n07-file-loc">' + esc(h.loc) + '</span></div>' +
                '<div class="n07-file-quote" title="' + esc(h.quote) + '">' + quoteHtml(b, h.quote) + '</div></div></div>';
            }).join('') + (times ? '<button class="n07-link" type="button" data-n07-show="' + b.id + '">' + icon('eye') + 'Pokaż w notatce</button>' : '') + '</div></div>';
        }).join('') + '</div>'
        : '<div class="nt-ctx-none">Brak mostów. W tej notatce nie ma jeszcze encji, które występują także w wiedzy projektu ' + prj.code + '.</div>') +
      '</section>' +
      '<section>' + secTitle('Notatki podpięte do projektu', total, 'file-text') +
        (siblings.length ? '<div>' + siblings.map(function (x) {
          return '<button class="nt-linkrow" type="button" data-note-open="' + x.id + '">' + icon('file-text') + '<span>' + esc(x.title) + '</span><span class="m">' + (x.author !== D.me ? esc(D.person(x.author).initials) + ' · ' : '') + D.fmtDate(x.modified) + '</span></button>';
        }).join('') + '</div>' + (total > siblings.length ? '<button class="n07-link n07-more" type="button" data-scope="project:' + prj.id + '">Wszystkie ' + D.fmtInt(total) + ' na liście' + icon('arrow-r') + '</button>' : '')
        : '<div class="nt-ctx-none">To jedyna Twoja notatka podpięta do tego projektu.</div>') +
      '</section>' +
      '<section>' + secTitle('Zapytaj łącznie', null, 'sparkles') +
        '<div class="n07-ask"><span class="chip nt-chip-project n07-ask-scope">' + icon('layers') + 'Ta notatka + wiedza projektu</span>' +
        '<label class="n07-ask-field">' + icon('search') + '<input type="text" data-n07="ask" placeholder="Zapytaj o notatkę i pliki projektu" aria-label="Pytanie do notatki i wiedzy projektu" autocomplete="off" spellcheck="false"></label>' +
        (list.length ? '<div class="n07-ask-tips"><button class="n07-tip" type="button" data-n07-ask="Czy okno serwisowe wlicza się do dostępności 99,5%?">Czy okno serwisowe wlicza się do dostępności?</button>' +
          '<button class="n07-tip" type="button" data-n07-ask="Kto jest administratorem danych w notatkach użytkowników?">Kto jest administratorem danych?</button></div>' : '') +
        '<div class="n07-ask-foot"><span>Odpowiedź z przypisami do notatki i do plików projektu.</span><a class="btn btn-primary btn-sm" href="n05-szukaj.html" data-n07="ask-go"><!-- otwiera: N05 -->Szukaj' + icon('arrow-r') + '</a></div></div>' +
      '</section>';
  }
  function setRowOpen(row, open) {
    row.setAttribute('data-open', open ? 'true' : 'false');
    $('.n07-brow-head', row).setAttribute('aria-expanded', open ? 'true' : 'false');
    $('.n07-brow-body', row).hidden = !open;
    expanded[row.getAttribute('data-bridge')] = open;
  }
  // From a mention or from the graph: open the "Projekt" tab on the given bridge.
  function revealBridge(id) {
    if (S.bp === 'phone') S.setZone('ctx'); else S.toggleCtx(true);
    expanded[id] = true;
    S.setCtxTab('project');
    var row = $('.n07-brow[data-bridge="' + id + '"]', prjPane);
    if (!row) return;
    row.scrollIntoView({ block: 'nearest' });
    row.classList.remove('is-flash');
    void row.offsetWidth;
    row.classList.add('is-flash');
  }

  // =============================================================================
  // Context tab "Graf": two graphs joined by shared entity names (purpose-drawn SVG), then the neighbourhood mini-graph
  // =============================================================================
  var join = { host: null, detail: null, width: 0, played: false, list: [], noteId: null, prjId: null }, mini = null;
  var measureCtx = doc.createElement('canvas').getContext('2d');
  function textWidth(text, font) { measureCtx.font = font; return measureCtx.measureText(text).width; }
  function fitText(text, font, max) {
    if (textWidth(text, font) <= max) return text;
    var s = text;
    while (s.length > 3 && textWidth(s + '…', font) > max) s = s.slice(0, -1);
    return s + '…';
  }
  function curve(x1, y1, x2, y2) { var dx = Math.round((x2 - x1) * 0.45); return 'M' + x1 + ' ' + y1 + ' C' + (x1 + dx) + ' ' + y1 + ' ' + (x2 - dx) + ' ' + y2 + ' ' + x2 + ' ' + y2; }

  function buildGraphPane() {
    graphPane.innerHTML =
      '<section data-n07="join-sec">' + secTitle('Połączenie z wiedzą projektu', 0, 'merge') +
        '<div class="n07-join" data-n07="join"></div>' +
        '<div class="n07-join-detail" data-n07="join-detail" aria-live="polite"></div>' +
        '<p class="n07-join-cap">Nic nie jest kopiowane. Graf notatek i graf projektu zostają w swoich bazach, a łączy je ta sama nazwa encji - połączenie jest liczone w chwili zapytania.</p>' +
        '<a class="btn btn-sm" href="n04-graf.html"><!-- otwiera: N04 -->' + icon('maximize') + 'Otwórz w grafie</a>' +
      '</section>' +
      '<section data-n07="mini-sec">' + secTitle('Sąsiedztwo notatki', 0, 'graph') + '<div class="nt-minigraph n07-mini" data-mini></div>' +
        '<div class="nt-legend n07-legend"><span><i class="nt-kdot" data-kind="note"></i>notatka</span><span><i class="nt-kdot" data-kind="person"></i>osoba</span><span data-projects-only><i class="nt-kdot" data-kind="project"></i>projekt</span><span><i class="nt-kdot" data-kind="tag"></i>tag</span></div>' +
        '<a class="btn btn-sm" href="n04-graf.html" data-n07="mini-open"><!-- otwiera: N04 -->' + icon('maximize') + 'Otwórz w grafie</a>' +
      '</section>';
    join.host = $('[data-n07="join"]', graphPane);
    join.detail = $('[data-n07="join-detail"]', graphPane);
    join.host.addEventListener('mouseover', function (e) { var g = e.target.closest('.n07-j-pill'); highlightJoin(g ? g.getAttribute('data-bridge') : null); });
    join.host.addEventListener('mouseleave', function () { highlightJoin(null); });
    join.host.addEventListener('focusin', function (e) { var g = e.target.closest('.n07-j-pill'); if (g) highlightJoin(g.getAttribute('data-bridge')); });
    join.host.addEventListener('focusout', function () { highlightJoin(null); });
    join.host.addEventListener('keydown', function (e) {
      var g = e.target.closest('.n07-j-pill');
      if (g && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); revealBridge(g.getAttribute('data-bridge')); }
    });
    join.host.addEventListener('animationend', restJoin);
    join.host.addEventListener('animationcancel', restJoin);
    if (window.ResizeObserver) new ResizeObserver(function () { if (Math.floor(join.host.clientWidth) !== join.width) drawJoin(); }).observe(join.host);
  }
  // The entry animation plays once; afterwards the drawing rests and highlighting takes over the opacity.
  function restJoin(e) {
    if (e && !e.target.classList.contains('n07-j-edges')) return;
    join.played = true;
    var svg = $('svg', join.host);
    if (svg) svg.classList.add('is-rest');
  }
  function drawJoin() {
    var n = cur(), list = bridgesOf(n).slice(0, 5), W = Math.floor(join.host.clientWidth);
    join.list = list;
    if (!W || !list.length) { join.width = W; return; }
    join.width = W;
    var prj = D.project(n.project), font = '600 11px Manrope, system-ui, sans-serif';
    var top = 30, rowH = 38, H = top + 14 + (list.length - 1) * rowH + 20;
    // the clusters take what the longest bridge name leaves; in a narrow panel they shrink before any name is cut
    var hull = clamp(Math.round((W - 176) / 2), 36, 88);
    var noteIds = [n.id], fileIds = [];
    list.forEach(function (b) {
      b.notes.forEach(function (id) { if (noteIds.indexOf(id) < 0 && D.note(id)) noteIds.push(id); });
      b.hits.forEach(function (h) { if (fileIds.indexOf(h.file) < 0) fileIds.push(h.file); });
    });
    // the open note sits in the middle of its column
    var others = noteIds.slice(1), half = Math.ceil(others.length / 2), order = others.slice(0, half).concat([n.id], others.slice(half));
    var pos = {}, y0 = top + 12, span = H - top - 26;
    order.forEach(function (id, i) {
      var t = order.length > 1 ? i / (order.length - 1) : 0.5, me = id === n.id;
      pos['n:' + id] = { x: Math.round(hull * (me ? 0.64 : i % 2 ? 0.32 : 0.46)), y: Math.round(y0 + t * span), r: me ? 6 : 4, label: D.note(id).title };
    });
    fileIds.forEach(function (id, i) {
      var t = fileIds.length > 1 ? i / (fileIds.length - 1) : 0.5;
      pos['f:' + id] = { x: W - Math.round(hull * (i % 2 ? 0.58 : 0.74)), y: Math.round(y0 + t * span), r: 4, label: FILES[id] };
    });
    var hub = { x: W - Math.round(hull * 0.28), y: Math.round(y0 + span / 2) };
    var maxPill = W - 2 * hull - 8, out = '';

    out += '<text class="n07-j-title" x="2" y="13">Twoje notatki</text>';
    out += '<text class="n07-j-title is-prj" x="' + (W - 2) + '" y="13" text-anchor="end">Wiedza projektu ' + prj.code + '</text>';

    out += '<g class="n07-j-side is-left"><rect class="n07-j-hull" x="1" y="' + (top - 8) + '" width="' + (hull - 2) + '" height="' + (H - top + 7) + '" rx="12"/>';
    order.forEach(function (id) { if (id !== n.id) out += '<line class="n07-j-in" x1="' + pos['n:' + id].x + '" y1="' + pos['n:' + id].y + '" x2="' + pos['n:' + n.id].x + '" y2="' + pos['n:' + n.id].y + '"/>'; });
    order.forEach(function (id) {
      var p = pos['n:' + id];
      out += '<circle class="n07-j-node' + (id === n.id ? ' is-me' : '') + '" data-ref="n:' + id + '" data-tip="' + esc(p.label) + '" cx="' + p.x + '" cy="' + p.y + '" r="' + p.r + '"/>';
    });
    out += '</g>';

    out += '<g class="n07-j-side is-right"><rect class="n07-j-hull" x="' + (W - hull + 1) + '" y="' + (top - 8) + '" width="' + (hull - 2) + '" height="' + (H - top + 7) + '" rx="12"/>';
    fileIds.forEach(function (id) { out += '<line class="n07-j-in" x1="' + pos['f:' + id].x + '" y1="' + pos['f:' + id].y + '" x2="' + hub.x + '" y2="' + hub.y + '"/>'; });
    fileIds.forEach(function (id) {
      var p = pos['f:' + id];
      out += '<rect class="n07-j-node is-file" data-ref="f:' + id + '" data-tip="' + esc(p.label) + '" x="' + (p.x - 4) + '" y="' + (p.y - 4) + '" width="8" height="8" rx="2"/>';
    });
    out += '<circle class="n07-j-node is-hub" data-tip="Projekt ' + prj.code + ' · ' + esc(prj.name) + '" cx="' + hub.x + '" cy="' + hub.y + '" r="6"/></g>';

    var edges = '', pills = '';
    list.forEach(function (b, i) {
      var label = fitText(b.name, font, maxPill - 30), w = Math.round(Math.min(maxPill, textWidth(label, font) + 30)), cy = top + 14 + i * rowH, x = Math.round(W / 2 - w / 2);
      b.notes.forEach(function (id) { var p = pos['n:' + id]; if (p) edges += '<path class="n07-j-edge" data-bridge="' + b.id + '" d="' + curve(p.x + p.r, p.y, x, cy) + '"/>'; });
      b.hits.forEach(function (h) { var p = pos['f:' + h.file]; edges += '<path class="n07-j-edge is-prj" data-bridge="' + b.id + '" d="' + curve(x + w, cy, p.x - p.r, p.y) + '"/>'; });
      var names = b.notes.map(function (id) { return D.note(id) ? D.note(id).title : ''; }).filter(Boolean).join(', '), files = b.hits.map(function (h) { return FILES[h.file]; }).join(', ');
      pills += '<g class="n07-j-pill" data-bridge="' + b.id + '" data-kind="' + b.kind + '" tabindex="0" role="button" style="--i:' + i + '" aria-label="Most: ' + esc(b.name) + '. Notatki: ' + esc(names) + '. Pliki projektu: ' + esc(files) + '.">' +
        '<rect x="' + x + '" y="' + (cy - 12) + '" width="' + w + '" height="24" rx="12"/><circle cx="' + (x + 12) + '" cy="' + cy + '" r="4"/><text x="' + (x + 22) + '" y="' + (cy + 4) + '">' + esc(label) + '</text></g>';
    });
    out += '<g class="n07-j-edges">' + edges + '</g><g class="n07-j-pills">' + pills + '</g>';

    join.host.innerHTML = '<svg class="n07-join-svg' + (join.played || reduce ? ' is-rest' : '') + '" width="' + W + '" height="' + H + '" viewBox="0 0 ' + W + ' ' + H + '" role="group" aria-label="Łączenie grafów: ' +
      order.length + ' ' + plural(order.length, 'notatka', 'notatki', 'notatek') + ', ' + list.length + ' ' + plural(list.length, 'most', 'mosty', 'mostów') + ', ' + fileIds.length + ' ' + plural(fileIds.length, 'plik', 'pliki', 'plików') + ' projektu ' + prj.code + '">' + out + '</svg>';
    highlightJoin(null);
  }
  function highlightJoin(id) {
    var svg = $('svg', join.host), b = id && bridgeById(join.list, id);
    if (!svg) return;
    if (b) svg.setAttribute('data-hl', b.id); else svg.removeAttribute('data-hl');
    $$('[data-bridge]', svg).forEach(function (el) { el.classList.toggle('is-on', !!b && el.getAttribute('data-bridge') === b.id); });
    $$('[data-ref]', svg).forEach(function (el) {
      var ref = el.getAttribute('data-ref'), kind = ref.slice(0, 1), key = ref.slice(2);
      el.classList.toggle('is-on', !!b && (kind === 'n' ? b.notes.indexOf(key) >= 0 : b.hits.some(function (h) { return h.file === key; })));
    });
    join.detail.innerHTML = b
      ? '<div class="n07-join-what"><span class="nt-kdot" data-kind="' + b.kind + '"></span><b>' + esc(b.name) + '</b><span>łączy</span></div>' +
        '<div class="n07-join-ends" data-kind="note">' + icon('file-text') + '<span>' + b.notes.map(function (x) { return D.note(x) ? esc(D.note(x).title) : ''; }).filter(Boolean).join(' · ') + '</span></div>' +
        '<div class="n07-join-ends" data-kind="project">' + icon('file') + '<span>' + b.hits.map(function (h) { return esc(FILES[h.file]) + ' (' + esc(h.loc) + ')'; }).join(' · ') + '</span></div>'
      : '<div class="n07-join-hint">' + (S.bp === 'phone' ? 'Dotknij mostu, aby zobaczyć w zakładce Projekt, w których plikach projektu występuje ta sama encja.'
        : 'Najedź na most (albo wybierz go klawiszem Tab), aby zobaczyć, które notatki i pliki projektu łączy. Kliknięcie otwiera go w zakładce Projekt.') + '</div>';
  }
  function renderGraphPane() {
    var n = cur();
    if (!graphPane) return;
    if (!n) { if (mini) { mini.destroy(); mini = null; } join.host = null; graphPane.innerHTML = emptyNote(); return; }
    if (!join.host || !join.host.isConnected) { buildGraphPane(); mini = null; }
    var prj = projects() && n.project && D.project(n.project), list = bridgesOf(n), sec = $('[data-n07="join-sec"]', graphPane);
    sec.hidden = !prj;
    $('[data-n07="mini-open"]', graphPane).hidden = !!prj;
    if (prj) {
      $('.nt-ctx-sec-title .n', sec).textContent = Math.min(5, list.length);
      sec.setAttribute('data-empty', list.length ? 'false' : 'true');
      if (list.length) drawJoin();
      else {
        join.list = [];
        join.host.innerHTML = '';
        join.detail.innerHTML = '<div class="n07-join-hint">Brak mostów: ta notatka i wiedza projektu ' + prj.code + ' nie mają jeszcze wspólnych encji, więc grafy się nie stykają.</div>';
      }
    }
    // the canvas needs a laid-out host; while the tab is hidden the mini-graph waits for the first time it is shown
    if (!mini && !graphPane.hidden && graphPane.getClientRects().length) mini = NT.miniGraph($('[data-mini]', graphPane), { shell: S });
    if (mini) {
      mini.setNote(n.id);
      $('[data-n07="mini-sec"] .nt-ctx-sec-title .n', graphPane).textContent = mini.size();
    }
  }
  function renderPanes() { renderProject(); renderGraphPane(); }

  // =============================================================================
  // Scene "spoza": the same note for a project member and for a recipient outside the project
  // =============================================================================
  var compare = $('[data-n07="compare"]', root);
  function drawViewGraph(host) {
    var W = Math.floor(host.clientWidth), H = 96, on = host.getAttribute('data-project') === 'on';
    if (!W) return;
    host.__w = W;
    var font = '600 11px Manrope, system-ui, sans-serif';
    var c = { x: Math.round(W * 0.24), y: 44 }, ex = Math.round(W * 0.52), fx = Math.round(W * 0.74), hx = Math.round(W * 0.9);
    var ents = [{ name: 'okno serwisowe', y: 24, ly: 14 }, { name: 'administrator danych', y: 66, ly: 84 }];
    var near = [{ x: Math.round(W * 0.06), y: 32, kind: 'note' }, { x: Math.round(W * 0.04), y: 60, kind: 'person' }, { x: Math.round(W * 0.13), y: 82, kind: 'note' }];
    var out = '';
    near.forEach(function (p) { out += '<line class="n07-j-in" x1="' + p.x + '" y1="' + p.y + '" x2="' + c.x + '" y2="' + c.y + '"/>'; });
    ents.forEach(function (e) { out += '<line class="n07-j-in" x1="' + c.x + '" y1="' + c.y + '" x2="' + ex + '" y2="' + e.y + '"/>'; });
    if (on) {
      out += '<line class="n07-v-attach" x1="' + (c.x + 7) + '" y1="' + c.y + '" x2="' + (hx - 7) + '" y2="' + c.y + '"/>';
      ents.forEach(function (e) {
        out += '<line class="n07-j-edge is-prj" x1="' + (ex + 5) + '" y1="' + e.y + '" x2="' + (fx - 5) + '" y2="' + e.y + '"/><line class="n07-j-in is-prj" x1="' + fx + '" y1="' + e.y + '" x2="' + hx + '" y2="' + c.y + '"/>' +
          '<rect class="n07-j-node is-file" x="' + (fx - 4) + '" y="' + (e.y - 4) + '" width="8" height="8" rx="2"/>';
      });
      out += '<circle class="n07-j-node is-hub" cx="' + hx + '" cy="' + c.y + '" r="6"/><text class="n07-v-label is-prj" x="' + clamp(hx, 22, W - 22) + '" y="' + (c.y + 21) + '" text-anchor="middle">PRJ-12</text>';
    }
    near.forEach(function (p) { out += '<circle class="n07-j-node" data-kind="' + p.kind + '" cx="' + p.x + '" cy="' + p.y + '" r="4"/>'; });
    ents.forEach(function (e) {
      var w = textWidth(e.name, font) / 2 + 2;
      out += '<circle class="n07-j-node" data-kind="topic" cx="' + ex + '" cy="' + e.y + '" r="4"/><text class="n07-v-label" x="' + Math.round(clamp(ex, w, W - w)) + '" y="' + e.ly + '" text-anchor="middle">' + esc(e.name) + '</text>';
    });
    out += '<circle class="n07-j-node is-me" cx="' + c.x + '" cy="' + c.y + '" r="6"/><text class="n07-v-label" x="' + c.x + '" y="' + (c.y - 14) + '" text-anchor="middle">ta notatka</text>';
    host.innerHTML = '<svg class="n07-join-svg is-rest" width="' + W + '" height="' + H + '" viewBox="0 0 ' + W + ' ' + H + '" aria-hidden="true">' + out + '</svg>';
  }
  function renderCompare() {
    if (!compare) return;
    var list = BRIDGES[NOTE + '@prj-12'];
    $$('[data-n07="view-body"]', compare).forEach(function (el) {
      var tmp = doc.createElement('div'), take = false, keep = [], kids;
      NT.renderNote(tmp, NOTE);
      kids = Array.prototype.slice.call(tmp.children);
      // the fragment: the question table and the paragraphs that explain it, without the lead, the first heading and the figure
      for (var i = 0; i < kids.length; i++) {
        if (kids[i].tagName === 'H2') { if (keep.length > 2) break; if (!take) { take = true; continue; } }
        if (take && kids[i].tagName !== 'FIGURE') keep.push(kids[i]);
      }
      el.classList.add('nt-prose');
      el.innerHTML = '';
      keep.forEach(function (k) { el.appendChild(k); });
      if (el.getAttribute('data-bridges') === 'on') decorate(el, list);
    });
    $$('[data-n07="view-graph"]', compare).forEach(function (host) {
      drawViewGraph(host);
      if (!host.__ro && window.ResizeObserver) { host.__ro = new ResizeObserver(function () { if (Math.floor(host.clientWidth) !== host.__w) drawViewGraph(host); }); host.__ro.observe(host); }
    });
  }

  // =============================================================================
  // Scenes
  // =============================================================================
  function sceneKey(name) { return Object.keys(SCENES).filter(function (k) { return SCENES[k] === name; })[0]; }
  function sceneUrl(name) {
    var url = new URL(location.href);
    if (name === 'attach') url.searchParams.delete('scene'); else url.searchParams.set('scene', sceneKey(name));
    return url.pathname.split('/').pop() + url.search + url.hash;
  }
  function applyScene(name, o) {
    o = o || {};
    applying = true;
    closePop();
    scene = name;
    app.setAttribute('data-n07-scene', name);
    $$('[data-n07-scene-set]').forEach(function (b) { var on = SCENES[b.getAttribute('data-n07-scene-set')] === name; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    // "bez-addonu" is the shell's own flag: chip, tree section, row markers, Info row, preview line and graph nodes go with it
    if (projects() !== (name !== 'noaddon')) S.setProjects(name !== 'noaddon');
    if (!o.keepNote && (S.tab !== NOTE || S.active !== NOTE)) S.openNote(NOTE);
    if (root.getAttribute('data-mode') !== 'notatki') S.setMode('notatki');
    var bp = S.bp, wide = bp === 'wide', inCtx = name === 'bridges' || name === 'graph';
    if (bp === 'phone') S.setZone(inCtx ? 'ctx' : 'work');
    else {
      if (wide || bp === 'mid') S.toggleSide(name !== 'outside');
      S.toggleCtx(inCtx || (wide && name !== 'outside'));
    }
    if (name === 'bridges') { expanded = {}; var first = bridgesOf(cur())[0]; if (first) expanded[first.id] = true; }
    onHead();
    S.setCtxTab(name === 'graph' ? 'graph' : name === 'noaddon' ? 'links' : 'project');
    if (name === 'outside') renderCompare();
    applying = false;
    if (name === 'attach') openPop();
  }

  NT.on('note:open', function (n) {
    closePop();
    // the comparison is a picture of one note; opening another one returns to the regular view
    if (!applying && scene === 'outside' && (!n || n.id !== NOTE)) {
      applyScene('bridges', { keepNote: true });
      try { history.replaceState(null, '', sceneUrl('bridges')); } catch (e) { /* history is unavailable for this origin */ }
      return;
    }
    onHead();
  });
  NT.on('ctx', function () {
    hideBridgeCard();
    renderPanes();
    // five tabs can be wider than a narrowed panel; the strip scrolls, so the active one is brought into view
    var tab = $('.nt-ctx-tab.active', ctx);
    if (tab && tab.getClientRects().length) tab.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });
  NT.on('mode', function () { closePop(); hideBridgeCard(); });
  NT.on('palette', function () { closePop(); hideBridgeCard(); });
  NT.on('note:head', onHead);
  // the stored body never carries bridge markup: it is derived from the project's knowledge on every render
  NT.on('note:save', function (d) {
    if (d.html.indexOf('n07-bridge') < 0) return;
    var tmp = doc.createElement('div');
    tmp.innerHTML = d.html;
    undecorate(tmp);
    d.html = tmp.innerHTML;
  });
  NT.on('layout', function (d) {
    if (d && d.projects) { if (!applying) onHead(); return; }
    if (d && d.bp && d.bp !== lastBp) { lastBp = d.bp; if (!applying) { applyScene(scene, { keepNote: true }); return; } }
    placePop();
    // the mini-graph is created the first time its pane is laid out (phone: the context zone)
    if (!mini) renderGraphPane();
  });

  // ----- Delegated events -----
  app.addEventListener('click', function (e) {
    var t = e.target, el;
    if (!t.closest) return;
    if ((el = t.closest('[data-n07-pop]'))) { e.preventDefault(); if (pop.open && popAnchor() === el) closePop(); else openPop(el); return; }
    if (t.closest('[data-n07-pop-close]')) { closePop(true); return; }
    if ((el = t.closest('.n07-pop-row'))) { choose(el.getAttribute('data-prj')); return; }
    if (t.closest('[data-n07-detach]')) { var n = cur(); if (n) setProject(n, null); popInput.focus({ preventScroll: true }); return; }
    if ((el = t.closest('[data-n07-share-toggle]'))) { var cn = cur(); if (cn && !el.disabled) setMemberShare(cn, cn.project, el.getAttribute('aria-checked') !== 'true'); return; }
    if ((el = t.closest('.n07-brow-head'))) { var row = el.closest('.n07-brow'); setRowOpen(row, row.getAttribute('data-open') !== 'true'); return; }
    if ((el = t.closest('[data-n07-show]'))) { showInNote(el.getAttribute('data-n07-show')); return; }
    if ((el = t.closest('[data-n07-ask]'))) { var field = $('[data-n07="ask"]', prjPane); field.value = el.getAttribute('data-n07-ask'); field.focus(); return; }
    if ((el = t.closest('.n07-j-pill'))) { revealBridge(el.getAttribute('data-bridge')); return; }
    // a mention opens its bridge only when the context panel is already there; a plain click in the text stays a caret move
    if ((el = t.closest('.nt-prose[data-nt="body"] .n07-bridge')) && S.bp === 'wide' && root.getAttribute('data-ctx') === 'open') { hideBridgeCard(); revealBridge(el.getAttribute('data-bridge')); }
  });
  app.addEventListener('keydown', function (e) {
    if (!e.target.matches) return;
    if (e.key === 'Enter' && e.target.matches('[data-n07="ask"]')) { e.preventDefault(); $('[data-n07="ask-go"]', prjPane).click(); }
    // the project chip is a link element acting as a button, so it needs the button keys
    else if ((e.key === 'Enter' || e.key === ' ') && e.target.matches('[data-n07-chip="control"]')) { e.preventDefault(); e.target.click(); }
  });
  app.addEventListener('mouseover', function (e) {
    var b = e.target.closest ? e.target.closest('.n07-bridge') : null;
    if (b === bcard.on) return;
    if (b && !pop.open) showBridgeCard(b); else hideBridgeCard();
  });
  app.addEventListener('mouseleave', hideBridgeCard);
  if (docEl) docEl.addEventListener('scroll', function () { hideBridgeCard(); placePop(); }, { passive: true });
  if (window.ResizeObserver) {
    var headEl = $('.nt-note-head', root);
    // late font loading and wrapping of the meta row move the trigger; the popover follows it
    if (headEl) new ResizeObserver(placePop).observe(headEl);
    new ResizeObserver(placePop).observe(S.layer);
  }
  doc.addEventListener('pointerdown', function (e) {
    if (pop.open && !pop.el.contains(e.target) && !e.target.closest('[data-n07-pop], .nt-toasts')) closePop();
  }, true);
  // window capture runs before the shared Esc handler, so Esc closes only the popover and leaves panels alone
  window.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && pop.open) { e.preventDefault(); e.stopPropagation(); closePop(true); }
  }, true);
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-n07-scene-set]');
    // a scene is a fresh page load: whatever was attached, shared or typed in the previous one is gone
    if (b && SCENES[b.getAttribute('data-n07-scene-set')]) location.assign(sceneUrl(SCENES[b.getAttribute('data-n07-scene-set')]));
  });

  applyScene(SCENES[new URLSearchParams(location.search).get('scene')] || 'attach');
})();
