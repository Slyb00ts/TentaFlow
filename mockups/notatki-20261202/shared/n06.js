// ===== File: n06.js - N06 Udostępnianie: scenes, share window (suggestions, recipients, applying access), the "Udostępnione mi" list, live co-editing of someone else's note =====
//
// Classic script, no dependencies. Load after shared/data.js and shared/notatki.js; it uses the public surface of
// window.NT (openWindow, openMenu, openNote, setMode, toast, registerCommand, on, fuzzy, highlight, collab ...) and NT_DATA.
//
// Scenes (mockup only, ?scene=):
//   okno      (default) the share window over the note "Spotkanie z Euvic - 28.11"
//   dla-mnie  the view "Udostępnione mi" (entered from Widoki): notes of other people, with an author filter
//   cudza     a note owned by Piotr, edited together with him and Marta, live (NT.collab runs the fixed scenario)
// Rules shown here come from the plan (5.3, 9.4, decisions D4 and D6): a shared note is the recipient's at once - to
// read, in search, in the graph and in answers; people with the role Edycja write in it together; only the owner
// changes who has access. Carets, selections and presence avatars are drawn by the shell, this file supplies the script.
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA, S = NT && NT.active;
  if (!S || !D) return;
  var doc = document, app = S.app, root = S.root;
  var esc = NT.esc, fold = NT.fold, icon = NT.icon, plural = NT.plural;
  function $(sel, el) { return (el || doc).querySelector(sel); }
  function $$(sel, el) { return Array.prototype.slice.call((el || doc).querySelectorAll(sel)); }
  function hook(name) { return $('[data-n6="' + name + '"]'); }
  function hooks(name) { return $$('[data-nt="' + name + '"]', root); }
  function hash(str) {
    var h = 2166136261;
    for (var i = 0; i < str.length; i++) { h ^= str.charCodeAt(i); h = Math.imul(h, 16777619); }
    return h >>> 0;
  }
  function avatar(p, cls) { return '<span class="nt-av' + (cls ? ' ' + cls : '') + '" data-tone="' + p.tone + '">' + p.initials + '</span>'; }
  function groupAvatar(g, cls) { return '<span class="nt-av is-group' + (cls ? ' ' + cls : '') + '">' + esc(g.name.split(' ').map(function (w) { return w[0]; }).join('').slice(0, 2)) + '</span>'; }
  function projectAvatar(cls) { return '<span class="nt-av is-group' + (cls ? ' ' + cls : '') + '" data-kind="project">' + icon('folder') + '</span>'; }
  function roleChip(role) { return '<span class="chip' + (role === 'edit' ? ' success' : '') + '">' + (role === 'edit' ? 'Edycja' : 'Odczyt') + '</span>'; }
  function people(n) { return n + ' ' + plural(n, 'osoba', 'osoby', 'osób'); }

  // Polish needs the genitive in "Notatka Piotra Jarockiego".
  var GENITIVE = { ak: 'Anny Kowalskiej', pj: 'Piotra Jarockiego', mz: 'Marty Zielińskiej', tw: 'Tomasza Wrony', kw: 'Karoliny Wójcik' };
  var HOME = 'n-euvic', THEIRS = 'm-testy', READ_ONLY = 'm-prawny';

  // ----- Sample data of this screen -----
  function wl(id) { return '<a class="nt-wikilink" data-note="' + id + '">' + esc(D.note(id).title) + '</a>'; }
  var theirs = D.note(THEIRS);
  // Piotr's note sits in a project Anna does not belong to, so nothing about a project reaches her copy of the data
  // (plan 6.8: project elements are sent to project members only). He shared it this morning and is writing in it now.
  delete theirs.project;
  theirs.sharedWithMe.at = D.today;
  theirs.present = [{ id: 'pj', state: 'typing' }];
  // The scenario needs a paragraph to extend and a table cell to correct, so this note gets a hand-written body here.
  D.setContent(THEIRS,
    '<p class="nt-lead">Trzy scenariusze: 8, 16 i 32 równoległe sesje po 20 minut. Mierzymy czas do pierwszego tokenu, przepustowość i błędy bramy.</p>' +
    '<p>Zakres testów uzgodniliśmy z klientem, zapis jest w ' + wl('n-euvic') + ', sekcja Ustalenia.</p>' +
    '<p>Środowisko i jego limity: ' + wl('n-vllm') + '.</p>' +
    '<h2>Scenariusze</h2><div class="nt-table-wrap"><table><thead><tr><th>Sesje</th><th>Czas trwania</th><th>Próg czasu do pierwszego tokenu</th><th>Stan</th></tr></thead><tbody>' +
    '<tr><td>8</td><td>20 minut</td><td>poniżej 400 ms</td><td>gotowy</td></tr><tr><td>16</td><td>20 minut</td><td>poniżej 900 ms</td><td>gotowy</td></tr><tr><td>32</td><td>20 minut</td><td>poniżej 1,5 s</td><td>do uzgodnienia</td></tr></tbody></table></div>' +
    '<h2>Ustalenia</h2><ul><li>Ryzyko opisane, na razie bez działań.</li><li>Zakres jest uzgodniony, zostaje potwierdzić termin.</li><li>Dwie osoby zgłosiły uwagi, obie uwzględnione.</li></ul>' +
    '<h2>Następne kroki</h2><ul class="nt-tasks"><li data-checked="true">Sprawdzić uprawnienia odbiorców</li><li data-checked="false">Spisać ustalenia i rozesłać zespołowi</li><li data-checked="false">Uzupełnić brakujące liczby</li></ul>');
  var BASE = D.contentOf(THEIRS);

  // =============================================================================
  // Live co-editing of Piotr's note (the shell draws presence, carets and selections)
  // =============================================================================
  // Piotr extends the lead and a task, Marta corrects a table cell, leaves, comes back and replaces a phrase.
  var SCENARIO = {
    noteId: THEIRS,
    people: ['pj', 'mz'],
    script: [
      { who: 'pj', join: true },
      { who: 'pj', caret: { after: 'błędy bramy.' }, wait: 400 },
      { who: 'pj', type: ' Każdy przebieg powtarzamy dwa razy, żeby odsiać rozgrzewkę.', cps: 15, wait: 500 },
      { who: 'mz', join: true, at: 1200 },
      // the selection covers a part of the cell: a selection of its whole text makes the shell type outside the cell
      { who: 'mz', select: '1,5 s', wait: 700 },
      { who: 'mz', type: '2 s', cps: 6, wait: 600 },
      { who: 'mz', leave: true, wait: 900 },
      { who: 'pj', caret: { after: 'Uzupełnić brakujące liczby' }, wait: 700 },
      { who: 'pj', type: ' po pierwszym przebiegu', cps: 15, wait: 300 },
      { who: 'mz', join: true, at: 7600 },
      { who: 'mz', select: 'na razie bez działań', wait: 600 },
      { who: 'mz', type: 'wracamy do niego po wynikach z 4.12', cps: 13, wait: 500 }
    ]
  };
  // live.wanted: the scenario starts whenever Piotr's note comes on screen, until "Zatrzymaj" switches it off
  // live.on mirrors the shell: set by its 'start' event, cleared by 'stop'
  var live = { wanted: true, busy: false, on: false };
  function scenarioExists() { return live.on; }
  function startScenario() {
    if (!live.wanted || live.busy || scenarioExists() || S.active !== THEIRS) return;
    // from the first start on, presence comes from the scenario, not from the sample data
    delete theirs.present;
    NT.collab.start(SCENARIO);
  }
  function replayScenario() {
    live.wanted = true;
    live.busy = true;
    if (scenarioExists()) NT.collab.restart();
    else { D.setContent(THEIRS, BASE); S.openNote(THEIRS, { newTab: true }); }
    live.busy = false;
    startScenario();
    if (S.active !== THEIRS) S.openNote(THEIRS, { newTab: true });
  }
  function stopScenario() {
    live.wanted = false;
    NT.collab.stop();
  }
  function syncTools() {
    var tools = hook('collab-tools'), on = S.active === THEIRS && root.getAttribute('data-mode') !== 'szukaj' && root.getAttribute('data-mode') !== 'graf';
    tools.hidden = !on;
    $('[data-n6-act="collab-stop"]', tools).disabled = !(scenarioExists() && NT.collab.running());
  }
  // Who is in a note right now: the running scenario for Piotr's note, the sample data for any other.
  function presentIn(n) {
    if (live.on && n.id === THEIRS) return NT.collab.people().filter(function (p) { return p.here; });
    return D.presenceOf(n.id).map(function (p) { return { id: p.id, state: p.state === 'typing' ? 'typing' : 'reading', color: NT.collab.colorOf(p.id) }; });
  }

  // =============================================================================
  // "Udostępnione mi": notes of other people, at once in the list, search and graph
  // =============================================================================
  var inbox = { query: '', author: null, cursor: -1, items: [] };
  var listEl = hook('shared'), filterEl = hook('filter');

  function sharedNotes() {
    return D.notes.filter(function (n) { return n.sharedWithMe && !n.trashed; })
      .sort(function (a, b) { return a.sharedWithMe.at < b.sharedWithMe.at ? 1 : a.sharedWithMe.at > b.sharedWithMe.at ? -1 : a.title < b.title ? -1 : 1; });
  }
  // The data carries the day of sharing, not the hour, so "the last 24 hours" is shown as "shared today".
  function isNew(n) { return n.sharedWithMe.at === D.today; }
  function hereHtml(n) {
    var list = presentIn(n);
    if (!list.length) return '';
    return '<div class="n6-here" role="status">' + list.map(function (p) { return '<span class="nt-av" data-nt-c="' + p.color + '">' + D.person(p.id).initials + '</span>'; }).join('') +
      '<span class="who">' + list.map(function (p) { return esc(D.person(p.id).first) + (p.state === 'typing' ? ' pisze teraz' : ' czyta'); }).join(' · ') + '</span></div>';
  }
  function renderShared() {
    var all = sharedNotes(), q = fold(inbox.query.trim()), counts = {}, authors = [];
    all.forEach(function (n) { if (!counts[n.author]) { counts[n.author] = 0; authors.push(n.author); } counts[n.author]++; });
    if (inbox.author && !counts[inbox.author]) inbox.author = null;
    authors.sort(function (a, b) { return counts[b] - counts[a]; });
    hook('authors').innerHTML = '<button class="n6-author' + (inbox.author ? '' : ' active') + '" type="button" data-n6-author="" aria-pressed="' + (inbox.author ? 'false' : 'true') + '">Wszyscy<span>' + all.length + '</span></button>' +
      authors.map(function (id) {
        var p = D.person(id), on = inbox.author === id;
        return '<button class="n6-author' + (on ? ' active' : '') + '" type="button" data-n6-author="' + id + '" aria-pressed="' + on + '" aria-label="' + esc(p.name) + ', ' + counts[id] + '" data-tip="' + esc(p.name) + '" data-tip-pos="top">' + avatar(p) + '<span>' + counts[id] + '</span></button>';
      }).join('');
    inbox.items = all.filter(function (n) {
      if (inbox.author && n.author !== inbox.author) return false;
      return !q || fold(n.title + ' ' + D.person(n.author).name).indexOf(q) >= 0;
    });
    if (inbox.cursor >= inbox.items.length) inbox.cursor = inbox.items.length - 1;
    hook('shared-count').textContent = inbox.items.length === all.length ? all.length : inbox.items.length + ' z ' + all.length;
    filterEl.parentNode.classList.toggle('has-value', !!inbox.query);
    listEl.innerHTML = inbox.items.length ? inbox.items.map(function (n, i) {
      var p = D.person(n.author), m = q ? NT.fuzzy(q, fold(n.title)) : null;
      return '<div class="n6-row' + (n.id === S.active ? ' active' : '') + (i === inbox.cursor ? ' cursor' : '') + '" role="option" id="n6-row-' + i + '" data-i="' + i + '" data-n6-open="' + n.id + '" aria-selected="' + (n.id === S.active) + '">' +
        '<div class="n6-row-top"><span class="n6-row-title">' + (m ? NT.highlight(n.title, m.pos) : esc(n.title)) + '</span>' + (isNew(n) ? '<span class="n6-new" data-tip="Udostępniona dzisiaj" data-tip-pos="top">Nowe</span>' : '') +
        '<span class="n6-row-date" data-tip="Udostępniono" data-tip-pos="top">' + n.sharedWithMe.at + '</span></div>' +
        '<div class="n6-by">' + avatar(p) + '<span class="who">' + esc(p.name) + '</span>' + roleChip(n.sharedWithMe.role) + '</div>' + hereHtml(n) + '</div>';
    }).join('') : '<div class="n6-empty">' + icon('inbox') + (all.length
      ? '<b>Nic nie pasuje do filtra</b><span>Zmień tekst albo wybierz innego autora.</span><button class="btn btn-sm" type="button" data-n6-act="filter-clear">Wyczyść filtr</button>'
      : '<b>Nikt jeszcze niczego Ci nie udostępnił</b><span>Notatki innych osób pojawią się tutaj od razu po udostępnieniu.</span>') + '</div>';
  }
  // Presence on one row changes while the scenario runs; only that row's line is replaced.
  function refreshHere(id) {
    var row = $('.n6-row[data-n6-open="' + id + '"]', listEl), n = D.note(id);
    if (!row || !n) return;
    var old = $('.n6-here', row), html = hereHtml(n);
    if ((old ? old.outerHTML : '') === html) return;
    if (old) old.remove();
    row.insertAdjacentHTML('beforeend', html);
  }

  // =============================================================================
  // A note that is not mine: author banner, read-only access list, "live" line in the status bar
  // =============================================================================
  var ACCESS = {};
  ACCESS[THEIRS] = [['ak', 'edit'], ['mz', 'edit'], ['tw', 'read'], ['kw', 'read']];
  function accessOf(n) {
    if (ACCESS[n.id]) return ACCESS[n.id];
    var out = [[D.me, n.sharedWithMe.role]], others = D.people.filter(function (p) { return p.id !== D.me && p.id !== n.author; });
    for (var i = 0, k = hash(n.id) % 3; i < k; i++) out.push([others[(hash(n.id) + i) % others.length].id, i ? 'read' : 'edit']);
    return (ACCESS[n.id] = out);
  }
  var liveLine = null;
  function syncLiveLine() {
    var n = S.active && D.note(S.active), bar = $('.nt-status', root);
    if (!liveLine && bar) {
      liveLine = doc.createElement('span');
      liveLine.className = 'nt-status-item n6-live';
      liveLine.setAttribute('role', 'status');
      liveLine.setAttribute('data-tip', 'Zmiany innych osób pojawiają się, gdy piszą. Wszystko zapisuje się automatycznie.');
      liveLine.setAttribute('data-tip-pos', 'top');
      liveLine.innerHTML = '<span class="nt-dot" data-state="busy"></span><span>Zmiany innych widać od razu</span><span data-opt>· zapis automatyczny</span>';
      bar.insertBefore(liveLine, $('.nt-status-spacer', bar));
    }
    if (liveLine) liveLine.hidden = !(n && !n.trashed && presentIn(n).length);
  }
  function decorate(n) {
    $$('.n6-row', listEl).forEach(function (el) { var on = el.getAttribute('data-n6-open') === S.active; el.classList.toggle('active', on); el.setAttribute('aria-selected', on ? 'true' : 'false'); });
    syncLiveLine();
    syncTools();
    if (!n || n.author === D.me || n.trashed || !n.sharedWithMe) return;
    var author = D.person(n.author), sw = n.sharedWithMe, list = accessOf(n);
    hooks('banner').forEach(function (b) {
      b.hidden = false;
      b.setAttribute('data-tone', 'info');
      b.innerHTML = avatar(author) + '<span><b>Notatka ' + GENITIVE[n.author] + '</b> · ' + (sw.role === 'edit' ? 'możesz edytować' : 'tylko odczyt') + ' · udostępniona ' + sw.at + '</span>';
    });
    // the owner manages access: the recipient gets a read-only list instead of the "Udostępnij" button
    hooks('sharing').forEach(function (el) {
      el.innerHTML = '<button class="btn btn-sm nt-share-btn" type="button" data-nt-menu="n6-access" aria-haspopup="menu" data-tip="Kto ma dostęp">' + icon('users') + '<span class="nt-share-text">Udostępnione: ' + people(list.length) + '</span></button>';
    });
    // no project control on a note that is not mine: attaching is the owner's action, and a marker exists only for members of that project
    if (!n.project) hooks('project').forEach(function (el) { el.innerHTML = ''; });
    $('.tf-menu[data-menu="n6-access"]').innerHTML = '<div class="mn-label">Kto ma dostęp</div>' +
      '<div class="n6-acc">' + avatar(author) + '<span class="who">' + esc(author.name) + '</span><span class="role">właściciel</span></div>' +
      list.map(function (a) { var p = D.person(a[0]); return '<div class="n6-acc">' + avatar(p) + '<span class="who">' + esc(p.name) + (p.id === D.me ? ' (Ty)' : '') + '</span><span class="role">' + (a[1] === 'edit' ? 'Edycja' : 'Odczyt') + '</span></div>'; }).join('') +
      '<p class="n6-acc-note">Listą odbiorców zarządza właściciel. Osoby z rolą Edycja piszą w notatce razem, ale nie mogą udostępniać jej dalej.</p>';
  }

  // =============================================================================
  // Share window
  // =============================================================================
  var win = $('.window-backdrop[data-window="share"]'), addBox = hook('add'), addInput = $('#n6-add'), sgMenu = $('.tf-menu[data-menu="share-suggest"]');
  var share = { note: null, draft: [], org: false, base: '', items: [], active: 0, flash: null };
  function keyOf(r) { return r.kind + ':' + r.id; }
  function snapshot() { return JSON.stringify([share.draft.map(function (r) { return [r.kind, r.id, r.role]; }), share.org]); }
  // A recipient is just a recipient: the row says what kind it is and, for a group, how many people that means.
  function describe(r) {
    if (r.kind === 'project') { var p = D.project(r.id); return { name: p.name, av: projectAvatar('is-lg'), kind: 'projekt · ' + p.code + ' · każdy członek projektu z dostępem do wiedzy' }; }
    if (r.kind === 'group') { var g = D.group(r.id); return { name: g.name, av: groupAvatar(g, 'is-lg'), kind: 'grupa · ' + people(g.members) }; }
    var u = D.person(r.id);
    return { name: u.name, av: avatar(u, 'is-lg'), kind: 'osoba' };
  }
  function renderRecipients() {
    var me = D.person(D.me);
    hook('recips').innerHTML = '<div class="n6-rec is-owner" role="listitem">' + avatar(me, 'is-lg') +
      '<div class="n6-rec-main"><div class="n6-rec-name"><span>' + esc(me.name) + '</span><span class="n6-you">Ty</span></div><div class="n6-rec-sub">osoba · autorka notatki</div></div>' +
      '<span class="n6-owner">' + icon('crown') + 'Właściciel</span></div>' +
      share.draft.map(function (r) {
        var d = describe(r), key = keyOf(r);
        return '<div class="n6-rec' + (share.flash === key ? ' is-new' : '') + '" role="listitem" data-key="' + key + '">' + d.av +
          '<div class="n6-rec-main"><div class="n6-rec-name"><span>' + esc(d.name) + '</span></div><div class="n6-rec-sub">' + esc(d.kind) + '</div></div>' +
          '<select class="select n6-role" data-n6-role="' + key + '" aria-label="Rola: ' + esc(d.name) + '"><option value="read"' + (r.role === 'read' ? ' selected' : '') + '>Odczyt</option><option value="edit"' + (r.role === 'edit' ? ' selected' : '') + '>Edycja</option></select>' +
          '<button class="nt-icon-btn" type="button" data-n6-remove="' + key + '" aria-label="Usuń z odbiorców: ' + esc(d.name) + '" data-tip="Usuń" data-tip-pos="top">' + icon('x') + '</button></div>';
      }).join('') + (share.draft.length ? '' : '<div class="n6-rec-empty">Notatka jest prywatna. Dodaj osobę, grupę albo projekt w polu powyżej.</div>');
    share.flash = null;
    var n = share.draft.length;
    hook('count').textContent = n ? n + ' ' + plural(n, 'odbiorca', 'odbiorców', 'odbiorców') + (share.org ? ' i cała organizacja' : '') : share.org ? 'cała organizacja' : 'tylko Ty';
    $('[data-n6-act="org"]', win).setAttribute('aria-checked', share.org ? 'true' : 'false');
    hook('dirty').hidden = snapshot() === share.base;
  }
  function candidates() {
    var has = {}, n = share.note, out = [];
    share.draft.forEach(function (r) { has[keyOf(r)] = true; });
    D.people.forEach(function (p) { if (p.id !== D.me && !has['person:' + p.id]) out.push({ key: 'person:' + p.id, kind: 'person', label: 'osoba', name: p.name, sub: p.role, av: avatar(p) }); });
    D.groups.forEach(function (g) { if (!has['group:' + g.id]) out.push({ key: 'group:' + g.id, kind: 'group', label: 'grupa', name: g.name, sub: people(g.members), av: groupAvatar(g) }); });
    // projects are offered because the Projekty addon is installed; without it this kind does not exist
    D.projects.forEach(function (p) { if (!has['project:' + p.id]) out.push({ key: 'project:' + p.id, kind: 'project', label: 'projekt', name: p.name, alt: p.code, sub: p.code + (n.project === p.id ? ' · ta notatka jest do niego podpięta' : ' · Twoja rola: ' + p.role.toLowerCase()), av: '<span class="n6-sg-ic">' + icon('folder') + '</span>' }); });
    return out;
  }
  function suggestOpen() { return !sgMenu.hidden && sgMenu.isConnected && !!sgMenu.getClientRects().length; }
  function renderSuggest() {
    var q = fold(addInput.value.trim()), html = '', last = '', TITLES = { person: 'Osoby', group: 'Grupy', project: 'Projekty' };
    share.items = candidates().map(function (c) {
      c.m = q ? NT.fuzzy(q, fold(c.name)) : null;
      c.ok = !q || !!c.m || (!!c.alt && fold(c.alt).indexOf(q) >= 0);
      return c;
    }).filter(function (c) { return c.ok; });
    if (share.active >= share.items.length) share.active = Math.max(0, share.items.length - 1);
    share.items.forEach(function (c, i) {
      if (c.kind !== last) { html += '<div class="mn-label">' + TITLES[c.kind] + '</div>'; last = c.kind; }
      html += '<button type="button" role="option" id="n6-sg-' + i + '" class="' + (i === share.active ? 'is-active' : '') + '" aria-selected="' + (i === share.active) + '" data-n6-add="' + c.key + '">' + c.av +
        '<span class="n6-sg-main"><span class="n6-sg-name">' + (c.m ? NT.highlight(c.name, c.m.pos) : esc(c.name)) + '</span><span class="n6-sg-sub">' + esc(c.sub) + '</span></span>' +
        '<span class="n6-kind" data-kind="' + c.kind + '">' + c.label + '</span></button>';
    });
    sgMenu.innerHTML = html || '<div class="n6-none">' + (q ? 'Nikogo takiego nie ma w katalogu organizacji ani wśród Twoich projektów.' : 'Wszyscy z katalogu są już na liście.') + '</div>';
    sgMenu.setAttribute('role', 'listbox');
    if (addBox.offsetWidth) sgMenu.style.width = addBox.offsetWidth + 'px';
    if (share.items.length) addInput.setAttribute('aria-activedescendant', 'n6-sg-' + share.active); else addInput.removeAttribute('aria-activedescendant');
  }
  function showSuggest() {
    renderSuggest();
    // re-placing an open menu is how it follows its new height; the menu has no entry animation, so nothing blinks
    NT.openMenu('share-suggest', addBox);
    addInput.setAttribute('aria-expanded', 'true');
  }
  function hideSuggest() { if (suggestOpen()) NT.closeMenu(); addInput.setAttribute('aria-expanded', 'false'); }
  function moveSuggest(d) {
    if (!share.items.length) return;
    share.active = (share.active + d + share.items.length) % share.items.length;
    $$('[data-n6-add]', sgMenu).forEach(function (b, i) { var on = i === share.active; b.classList.toggle('is-active', on); b.setAttribute('aria-selected', on ? 'true' : 'false'); if (on) b.scrollIntoView({ block: 'nearest' }); });
    addInput.setAttribute('aria-activedescendant', 'n6-sg-' + share.active);
  }
  function addRecipient(key) {
    var c = key.indexOf(':');
    share.draft.push({ kind: key.slice(0, c), id: key.slice(c + 1), role: 'read' });
    share.flash = key;
    addInput.value = '';
    share.active = 0;
    hideSuggest();
    renderRecipients();
    renderSuggest();
    var row = $('.n6-rec.is-new', win);
    if (row) row.scrollIntoView({ block: 'nearest' });
    addInput.focus();
  }
  function removeRecipient(key) {
    var at = -1, gone;
    share.draft.forEach(function (r, i) { if (keyOf(r) === key) at = i; });
    if (at < 0) return;
    gone = share.draft.splice(at, 1)[0];
    renderRecipients();
    renderSuggest();
    NT.toast('Usunięto z odbiorców: ' + describe(gone).name, { icon: 'x', undo: function () {
      if (share.draft.some(function (r) { return keyOf(r) === key; })) return;
      share.draft.splice(Math.min(at, share.draft.length), 0, gone);
      share.flash = key;
      renderRecipients();
      renderSuggest();
    } });
  }
  function openShare() {
    var n = S.active && D.note(S.active);
    if (!n) return;
    if (n.author !== D.me) { NT.toast('Udostępnieniami tej notatki zarządza jej właściciel: ' + D.person(n.author).name + '.', { tone: 'info', icon: 'info' }); return; }
    share.note = n;
    share.draft = (n.shared || []).map(function (s) { return { kind: s.kind, id: s.id, role: s.role }; });
    share.org = !!n.sharedOrg;
    share.base = snapshot();
    share.active = 0;
    addInput.value = '';
    hook('win-note').textContent = n.title || 'Bez tytułu';
    renderRecipients();
    NT.openWindow('share');
    renderSuggest();
    replayJoin();
    // the field takes focus on desktop only: on a phone that would raise the keyboard over the sheet
    if (S.bp !== 'phone') addInput.focus();
  }
  function replayJoin() {
    var fig = hook('join');
    fig.classList.remove('is-play');
    void fig.offsetWidth;
    fig.classList.add('is-play');
  }
  // Access changes are one explicit action of the owner (plan 5.3); the note content itself is never saved by hand.
  function applyShare() {
    var n = share.note, prev = { shared: n.shared, org: n.sharedOrg }, count = share.draft.length;
    function apply(shared, org) {
      if (shared && shared.length) n.shared = shared; else delete n.shared;
      if (org) n.sharedOrg = true; else delete n.sharedOrg;
      if (S.active === n.id) S.refreshNoteHead(); else S.lists.forEach(function (l) { l.v.redraw(); });
    }
    apply(share.draft.map(function (r) { return { kind: r.kind, id: r.id, role: r.role }; }), share.org);
    NT.closeWindow();
    NT.toast(count ? 'Udostępniono ' + count + ' ' + plural(count, 'odbiorcy', 'odbiorcom', 'odbiorcom') + (share.org ? ' i całej organizacji' : '')
      : share.org ? 'Udostępniono całej organizacji do odczytu' : 'Notatka jest znowu prywatna', { icon: 'share', undo: function () { apply(prev.shared, prev.org); } });
  }

  // =============================================================================
  // Scenes (mockup only)
  // =============================================================================
  var DESC = {
    okno: 'Okno udostępniania: jedno pole na osoby, grupy i projekt, role Odczyt / Edycja, cała organizacja dla uprawnionych. Odbiorcy mają notatkę od razu, a osoby z rolą Edycja piszą w niej razem.',
    'dla-mnie': 'Udostępnione mi: cudze notatki są u Ciebie od razu - w tej liście, w wyszukiwaniu i w grafie. Filtr po autorze, znacznik „Nowe” i informacja, kto jest teraz w notatce.',
    cudza: 'Cudza notatka edytowana razem na żywo: Piotr i Marta piszą znak po znaku według stałego scenariusza, a Ty możesz pisać w tym samym czasie. Wszystko zapisuje się samo.'
  };
  function markScene(name) {
    $$('[data-scene-set]').forEach(function (b) { var on = b.getAttribute('data-scene-set') === name; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    if (DESC[name]) hook('desc').textContent = DESC[name];
  }
  function currentScene() {
    if (!win.hidden) return 'okno';
    if (root.getAttribute('data-mode') === 'udostepnione') return S.active === THEIRS ? 'cudza' : 'dla-mnie';
    return '';
  }
  function setScene(name, push) {
    if (name !== 'dla-mnie' && name !== 'cudza') name = 'okno';
    NT.closeMenu();
    S.closePalette(true);
    if (name === 'okno') {
      S.setMode('notatki');
      S.openNote(HOME);
      openShare();
    } else {
      NT.closeWindow();
      S.setMode('udostepnione');
      if (name === 'cudza') {
        live.wanted = true;
        S.openNote(THEIRS, { newTab: true });
        startScenario();
      } else {
        // a read-only note of somebody else is open beside the list
        S.openNote(READ_ONLY, { newTab: true });
        if (S.bp === 'phone') S.setZone('side');
      }
    }
    markScene(name);
    if (push) {
      try {
        var url = new URL(location.href);
        if (name === 'okno') url.searchParams.delete('scene'); else url.searchParams.set('scene', name);
        history.replaceState(null, '', url.pathname.split('/').pop() + url.search + url.hash);
      } catch (e) { /* history is unavailable for this origin */ }
    }
  }

  // =============================================================================
  // Events
  // =============================================================================
  // Capture phase: the share links have to be settled before the shell handles the same click.
  app.addEventListener('click', function (e) {
    var t = e.target;
    if (!t.closest) return;
    if (t.closest('a[href^="n06-udostepnianie.html"]')) { e.preventDefault(); e.stopPropagation(); NT.closeMenu(); openShare(); return; }
    if (t.closest('[data-n6="add"]')) renderSuggest();
  }, true);
  function act(name) {
    if (name === 'org') { share.org = !share.org; renderRecipients(); }
    else if (name === 'apply') applyShare();
    else if (name === 'replay') replayJoin();
    else if (name === 'filter-clear') { inbox.query = ''; inbox.author = null; filterEl.value = ''; renderShared(); filterEl.focus(); }
    else if (name === 'collab-replay') replayScenario();
    else if (name === 'collab-stop') stopScenario();
  }
  app.addEventListener('click', function (e) {
    var t = e.target, el;
    if (!t.closest) return;
    if ((el = t.closest('[data-n6-add]'))) { addRecipient(el.getAttribute('data-n6-add')); return; }
    // list rule: a row reuses the current tab, Mod+click opens a new one
    if ((el = t.closest('[data-n6-open]'))) { S.openNote(el.getAttribute('data-n6-open'), { newTab: e.ctrlKey || e.metaKey }); return; }
    if ((el = t.closest('[data-n6-remove]'))) { removeRecipient(el.getAttribute('data-n6-remove')); return; }
    if ((el = t.closest('[data-n6-author]'))) { inbox.author = el.getAttribute('data-n6-author') || null; inbox.cursor = -1; renderShared(); return; }
    if ((el = t.closest('[data-n6-act]'))) act(el.getAttribute('data-n6-act'));
  });
  win.addEventListener('change', function (e) {
    var sel = e.target.closest && e.target.closest('[data-n6-role]');
    if (!sel) return;
    share.draft.forEach(function (r) { if (keyOf(r) === sel.getAttribute('data-n6-role')) r.role = sel.value; });
    hook('dirty').hidden = snapshot() === share.base;
  });
  addInput.addEventListener('input', function () { share.active = 0; showSuggest(); });
  addInput.addEventListener('keydown', function (e) {
    if (e.key === 'ArrowDown') { e.preventDefault(); if (suggestOpen()) moveSuggest(1); else showSuggest(); }
    else if (e.key === 'ArrowUp' && suggestOpen()) { e.preventDefault(); moveSuggest(-1); }
    else if (e.key === 'Enter') { e.preventDefault(); if (suggestOpen() && share.items[share.active]) addRecipient(share.items[share.active].key); else if (!suggestOpen()) showSuggest(); }
    else if (e.key === 'Tab') hideSuggest();
  });
  filterEl.addEventListener('input', function () { inbox.query = filterEl.value; inbox.cursor = -1; renderShared(); });
  filterEl.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && filterEl.value) { e.stopPropagation(); e.preventDefault(); inbox.query = ''; filterEl.value = ''; renderShared(); }
    else if (e.key === 'ArrowDown' && inbox.items.length) { e.preventDefault(); listEl.focus(); moveRow(inbox.cursor < 0 ? 1 : 0); }
  });
  function moveRow(d) {
    if (!inbox.items.length) return;
    inbox.cursor = Math.max(0, Math.min(inbox.items.length - 1, inbox.cursor + d));
    $$('.n6-row', listEl).forEach(function (el, i) { el.classList.toggle('cursor', i === inbox.cursor); if (i === inbox.cursor) el.scrollIntoView({ block: 'nearest' }); });
    listEl.setAttribute('aria-activedescendant', 'n6-row-' + inbox.cursor);
  }
  listEl.addEventListener('keydown', function (e) {
    if (e.key === 'ArrowDown') { e.preventDefault(); moveRow(1); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); if (inbox.cursor <= 0) { inbox.cursor = -1; moveRow(0); filterEl.focus(); } else moveRow(-1); }
    else if (e.key === 'Home') { e.preventDefault(); inbox.cursor = 0; moveRow(0); }
    else if (e.key === 'End') { e.preventDefault(); inbox.cursor = inbox.items.length - 1; moveRow(0); }
    else if (e.key === 'Enter' && inbox.items[Math.max(0, inbox.cursor)]) { e.preventDefault(); S.openNote(inbox.items[Math.max(0, inbox.cursor)].id, { newTab: e.ctrlKey || e.metaKey }); }
  });
  // the scene switch and the scenario buttons sit in .screen-header, outside the app
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-scene-set]'), a = !b && e.target.closest && e.target.closest('.screen-header [data-n6-act]');
    if (b) setScene(b.getAttribute('data-scene-set'), true);
    else if (a) act(a.getAttribute('data-n6-act'));
  });

  NT.registerCommand('go.share', { title: 'Udostępnij notatkę', icon: 'share', run: function () { openShare(); } });
  NT.on('note:open', function (n, shell) {
    if (shell !== S) return;
    decorate(n);
    startScenario();
    markScene(currentScene());
  });
  NT.on('note:head', function (n, shell) { if (shell === S) decorate(n); });
  NT.on('mode', function (mode, shell) { if (shell === S) { syncTools(); markScene(currentScene()); } });
  NT.on('collab', function (d, shell) {
    if (shell !== S || d.type === 'caret' || d.type === 'select') return;
    if (d.type === 'start') live.on = d.noteId === THEIRS;
    else if (d.type === 'stop') live.on = false;
    refreshHere(THEIRS);
    if (d.type !== 'edit') { syncLiveLine(); syncTools(); }
  });
  if (window.MutationObserver) new MutationObserver(function () { markScene(currentScene()); if (win.hidden) addInput.setAttribute('aria-expanded', 'false'); }).observe(win, { attributes: true, attributeFilter: ['hidden'] });

  // ----- Boot -----
  renderShared();
  setScene(new URLSearchParams(location.search).get('scene'), false);
})();
