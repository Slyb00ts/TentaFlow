// ===== File: n05.js - N05 Paleta i wyszukiwanie: scenes, instant tier, prepared result set, filters, facets, streamed answer =====
//
// Classic script, no dependencies. Load after shared/data.js and shared/notatki.js; it only uses the public
// surface of window.NT (setMode, openPalette, openNote, toast, closeMenu, on, fuzzy, highlight, fold, icon ...).
//
// Scenes (mockup only, ?scene=): "szukaj" (default) = the special tab @szukaj on screen, "paleta" = the shared palette
// over the editor. Szukaj is a tab, so opening a result gives the note a tab of its own and the results stay one click away.
// Two tiers, as in the plan (9.3):
//   instant  - titles and tags of all notes, matched locally on every input event, shown in the "Tytuły i tagi" strip
//   full     - runs on Enter only: a short fixed "Szukam w treści" state, then results and the streamed answer
// The result set is prepared once from NT_DATA (hand-written notes plus sample project files); filters and facets
// narrow it locally, in the same frame. The only timers here are the two deterministic scenarios named above.
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA, S = NT && NT.active;
  if (!S || !D) return;
  var doc = document, app = S.app, root = S.root;
  var esc = NT.esc, fold = NT.fold, icon = NT.icon, plural = NT.plural;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  function $(sel, el) { return (el || app).querySelector(sel); }
  function $$(sel, el) { return Array.prototype.slice.call((el || app).querySelectorAll(sel)); }
  function hook(name) { return doc.querySelector('[data-n5="' + name + '"]'); }

  var pane = $('.n5'), input = hook('q'), field = input.closest('.n5-field'), bodyEl = hook('body');
  var resultsEl = hook('results'), emptyEl = hook('empty'), statusEl = hook('status'), answerEl = hook('answer');

  var DEFAULT_Q = 'kto widzi notatki po udostępnieniu projektowi';
  var BUSY_MS = 650, WORD_MS = 36;

  // ----- Text helpers: stems, word-start matching, highlighting -----
  var STOP = {};
  ['kto', 'czy', 'jak', 'dla', 'przy', 'oraz', 'sie', 'jest', 'aby', 'nie', 'lub', 'albo', 'ten', 'tej', 'tym', 'ich', 'pod', 'nad', 'bez', 'czym', 'ktore', 'ktory', 'gdy', 'tylko'].forEach(function (w) { STOP[w] = true; });
  // Polish inflects the ending, so a query word is cut to a stem and matched at the start of a word.
  function stemsOf(q) {
    var out = [];
    fold(q).split(/[^a-z0-9]+/).forEach(function (t) {
      if (t.length < 3 || STOP[t]) return;
      var s = t.length <= 4 ? t : t.slice(0, Math.max(4, Math.min(t.length - 2, 7)));
      if (out.indexOf(s) < 0) out.push(s);
    });
    return out;
  }
  function isWord(code) { return (code >= 97 && code <= 122) || (code >= 48 && code <= 57); }
  // fold() keeps offsets aligned with the original text, so ranges found in the folded text mark the original.
  function stemRanges(folded, stems) {
    var out = [];
    stems.forEach(function (s, si) {
      var i = -1;
      while ((i = folded.indexOf(s, i + 1)) >= 0) {
        if (i > 0 && isWord(folded.charCodeAt(i - 1))) continue;
        var e = i + s.length;
        while (e < folded.length && isWord(folded.charCodeAt(e))) e++;
        out.push([i, e, si]);
      }
    });
    return out;
  }
  function distinctStems(folded, stems) {
    var seen = {}, n = 0;
    stemRanges(folded, stems).forEach(function (r) { if (!seen[r[2]]) { seen[r[2]] = true; n++; } });
    return n;
  }
  function markText(text, stems) {
    var ranges = stemRanges(fold(text), stems);
    if (!ranges.length) return esc(text);
    var on = new Uint8Array(text.length), out = '', buf = '', state = false;
    ranges.forEach(function (r) { for (var i = r[0]; i < r[1]; i++) on[i] = 1; });
    for (var i = 0; i < text.length; i++) {
      var m = !!on[i];
      if (m !== state) { out += state ? '<mark>' + esc(buf) + '</mark>' : esc(buf); buf = ''; state = m; }
      buf += text[i];
    }
    return out + (state ? '<mark>' + esc(buf) + '</mark>' : esc(buf));
  }
  function sentences(text) {
    var out = [], start = 0;
    for (var i = 0; i < text.length; i++) {
      var c = text[i];
      if ((c === '.' || c === '?' || c === '!') && (i + 1 === text.length || text[i + 1] === ' ') && !/\d/.test(text[i - 1] || '')) {
        out.push(text.slice(start, i + 1).trim());
        start = i + 1;
      }
    }
    if (start < text.length && text.slice(start).trim()) out.push(text.slice(start).trim());
    return out;
  }
  function hash(str) {
    var h = 2166136261;
    for (var i = 0; i < str.length; i++) { h ^= str.charCodeAt(i); h = Math.imul(h, 16777619); }
    return h >>> 0;
  }
  function avatar(p) { return '<span class="nt-av" data-tone="' + p.tone + '">' + p.initials + '</span>'; }

  // ----- Prepared result set: hand-written notes plus sample files of the three projects -----
  var ENTITIES = [
    { id: 'person:pj', kind: 'person', name: 'Piotr Jarocki', re: /piotr|jarock/ },
    { id: 'person:mz', kind: 'person', name: 'Marta Zielińska', re: /\bmart[aye]\b|zielinsk/ },
    { id: 'person:tw', kind: 'person', name: 'Tomasz Wrona', re: /tomasz|\bwron[aye]\b/ },
    { id: 'person:kw', kind: 'person', name: 'Karolina Wójcik', re: /karolin|wojcik/ },
    { id: 'org:euvic', kind: 'org', name: 'Euvic', re: /euvic/ },
    { id: 'org:um', kind: 'org', name: 'Urząd Miasta', re: /zamawiajac|urzad miasta/ },
    { id: 'topic:udostepnianie', kind: 'topic', name: 'udostępnianie', re: /udostepn/ },
    { id: 'topic:uprawnienia', kind: 'topic', name: 'uprawnienia', re: /uprawnie|\bdostep/ },
    { id: 'topic:maska', kind: 'topic', name: 'maska widoczności', re: /\bmask|widocznosc/ },
    { id: 'topic:graf', kind: 'topic', name: 'graf wiedzy', re: /\bgraf/ },
    { id: 'topic:klucz', kind: 'topic', name: 'klucz encji', re: /encj/ },
    { id: 'topic:pilot', kind: 'topic', name: 'pilot', re: /\bpilot/ },
    { id: 'topic:opz', kind: 'topic', name: 'OPZ', re: /\bopz\b/ },
    { id: 'topic:okno', kind: 'topic', name: 'okno serwisowe', re: /okn\w+ serwisow/ },
    { id: 'topic:testy', kind: 'topic', name: 'testy obciążeniowe', re: /test\w* obciazeniow/ },
    { id: 'topic:pamiec', kind: 'topic', name: 'limit pamięci', re: /vram|limit\w* pamiec/ }
  ];
  var entById = {};
  ENTITIES.forEach(function (e) { entById[e.id] = e; });

  // Files appear only in the wider scope; the Projekty addon owns them, Notatki only cites them.
  var FILES = [
    { key: 'f-opz-14', project: 'prj-12', file: 'OPZ.pdf', loc: 's. 14', head: '6.2 Uprawnienia i role', date: '2026-11-18', author: 'tw',
      segs: ['Dostęp do dokumentów i notatek wynika z przynależności użytkownika do zespołu projektu. Wykonawca nie prowadzi ręcznych list osób uprawnionych, a zmiana składu zespołu działa od następnego zapytania.', 'Administratorem danych w notatkach użytkowników pozostaje zamawiający.'] },
    { key: 'f-polityka', project: 'prj-7', file: 'Polityka dostępu Euvic.pdf', loc: 's. 5', head: 'Odbiorcy i grupy', date: '2026-11-15', author: 'pj',
      segs: ['Grupy z katalogu organizacji są jedynym źródłem list odbiorców. Notatkę udostępnioną projektowi widzą członkowie projektu z dostępem do wiedzy; gość projektu jej nie widzi.'] },
    { key: 'f-protokol', project: 'prj-7', file: 'Protokół z warsztatu 14.11.docx', loc: 's. 2', head: 'Pytania klienta', date: '2026-11-14', author: 'pj',
      segs: ['Klient pyta, kto zobaczy notatkę ze spotkania po podpięciu jej do projektu. Ustalenie: samo podpięcie niczego nie udostępnia, udostępnienie członkom projektu jest osobnym krokiem.'] },
    { key: 'f-pytania-r1', project: 'prj-12', file: 'Pytania i odpowiedzi - runda 1.pdf', loc: 's. 3', head: 'Odpowiedź na pytanie 7', date: '2026-11-27', author: 'ak',
      segs: ['Zamawiający potwierdza: notatki służbowe przypisane do projektu widzi każdy członek zespołu projektu, a pozostałe osoby dopiero po indywidualnym udostępnieniu.'] },
    { key: 'f-umowa-9', project: 'prj-12', file: 'Wzór umowy.docx', loc: '§ 9', head: 'Poufność', date: '2026-11-19', author: 'tw',
      segs: ['Wykonawca zapewnia, że treści udostępnione zespołowi projektu nie są widoczne dla osób spoza tego zespołu, w tym dla innych projektów zamawiającego.'] },
    { key: 'f-mosty-spec', project: 'prj-15', file: 'Specyfikacja mostów.md', loc: 'sekcja 3', head: 'Kto widzi most', date: '2026-11-12', author: 'kw',
      segs: ['Most między grafem notatek i grafem projektu widzi tylko członek projektu. Odbiorca udostępnionej notatki spoza projektu nie dostaje żadnego śladu projektu.'] },
    { key: 'f-macierz', project: 'prj-7', file: 'Macierz ról - pilot.xlsx', loc: 'arkusz Role', head: 'Role w projekcie', date: '2026-11-24', author: 'mz',
      segs: ['Właściciel i redaktor czytają wiedzę projektu oraz notatki udostępnione projektowi. Obserwator czyta wiedzę tylko wtedy, gdy właściciel włączył mu dostęp.'] },
    { key: 'f-raport-wid', project: 'prj-15', file: 'Raport z testu widoczności.pdf', loc: 's. 2', head: 'Test różnicowy', date: '2026-11-26', author: 'mz', hasImage: true,
      segs: ['Test różnicowy dwóch użytkowników: po cofnięciu udostępnienia fragmenty notatki znikają z wyników od następnego zapytania, bez przebudowy indeksu.'] },
    { key: 'f-opz-22', project: 'prj-12', file: 'OPZ.pdf', loc: 's. 22', head: '7.4 Wyszukiwanie i odpowiedzi', date: '2026-11-18', author: 'tw',
      segs: ['System pokazuje w wynikach wyłącznie dokumenty, do których użytkownik ma uprawnienia w chwili zapytania. Odpowiedź wskazuje źródła z numerem strony.'] }
  ];

  // Leaf blocks of a note body, so a fragment never glues two paragraphs or table cells together.
  function segmentsOf(id) {
    var el = doc.createElement('div'), out = [];
    el.innerHTML = D.contentOf(id);
    $$('svg, figcaption, cite', el).forEach(function (x) { x.remove(); });
    $$('p, li, td', el).forEach(function (b) {
      if (b.querySelector('p, li, td')) return;
      var t = b.textContent.replace(/\s+/g, ' ').replace(/ ([.,;:])/g, '$1').trim();
      if (t.length > 24) out.push(t);
    });
    return out;
  }
  var ITEMS = [], itemByKey = {};
  function addItem(it) {
    it.titleFold = fold(it.title);
    it.textFold = fold(it.title + ' ' + it.segs.join(' '));
    it.ents = ENTITIES.filter(function (e) { return e.re.test(it.textFold); }).map(function (e) { return e.id; });
    ITEMS.push(it);
    itemByKey[it.key] = it;
  }
  D.notes.slice(0, D.handCount).forEach(function (n) {
    if (n.trashed) return;
    var segs = segmentsOf(n.id);
    if (!segs.length) segs = [n.excerpt];
    addItem({ key: n.id, kind: 'note', note: n, title: n.title, folder: n.folder, date: n.modified.slice(0, 10), author: n.author, tags: n.tags, hasImage: !!n.hasImage,
      shared: n.sharedWithMe ? 'with-me' : (n.shared && n.shared.length ? 'by-me' : 'private'), segs: segs });
  });
  FILES.forEach(function (f) {
    var p = D.project(f.project);
    addItem({ key: f.key, kind: 'file', file: f, project: p, title: f.file + ' - ' + f.head, folder: null, date: f.date, author: f.author, tags: [], hasImage: !!f.hasImage, shared: 'project', segs: f.segs });
  });

  // The showcase query has a curated order, method and fragment; any other query goes through the generic ranking below.
  var CURATED = [
    { key: 'n-arch', m: 'words', needle: 'klient pytał, czy udostępnienie' },
    { key: 'm-maska', m: 'words', needle: 'Każde zapytanie niesie' },
    { key: 'f-opz-14', m: 'meaning' },
    { key: 'm-decyzja-magazyn', m: 'words', needle: 'Udostępnienie notatki zmienia' },
    { key: 'f-polityka', m: 'words', needle: 'Notatkę udostępnioną projektowi' },
    { key: 'n-euvic', m: 'meaning', needle: 'Jeśli notatka jest w projekcie' },
    { key: 'n-tentagraf', m: 'graph', from: 'n-arch', via: 'topic:klucz', needle: 'Bo uprawnienia do notatek' },
    { key: 'f-protokol', m: 'words' },
    { key: 'm-prawny', m: 'meaning' },
    { key: 'f-pytania-r1', m: 'words' },
    { key: 'm-mosty', m: 'graph', from: 'n-euvic', via: 'org:euvic' },
    { key: 'n-przetarg', m: 'graph', from: 'm-maska', via: 'topic:udostepnianie', needle: 'Kto jest administratorem danych' },
    { key: 'f-umowa-9', m: 'meaning' },
    { key: 'f-mosty-spec', m: 'graph', from: 'n-tentagraf', via: 'topic:graf' },
    { key: 'n-onboarding', m: 'graph', from: 'n-arch', via: 'person:kw', needle: 'Konto w platformie' },
    { key: 'f-macierz', m: 'words' },
    { key: 'm-warsztat-rag', m: 'meaning' },
    { key: 'f-raport-wid', m: 'meaning' },
    { key: 'f-opz-22', m: 'meaning' }
  ];

  function fragment(it, stems, needle) {
    var seg = null, i;
    if (needle) { var nf = fold(needle); for (i = 0; i < it.segs.length; i++) if (fold(it.segs[i]).indexOf(nf) >= 0) { seg = it.segs[i]; break; } }
    if (!seg) {
      // full sentences first: a three-word task or a table cell makes a poor fragment even when it holds a query word
      var best = -1, pool = it.segs.filter(function (x) { return x.length >= 60; });
      if (!pool.length) pool = it.segs;
      for (i = 0; i < pool.length; i++) { var d = distinctStems(fold(pool[i]), stems); if (d > best) { best = d; seg = pool[i]; } }
    }
    if (seg.length > 250) {
      // keep the sentence with the first match and as many neighbours as fit
      var ss = sentences(seg), at = 0, text;
      for (i = 0; i < ss.length; i++) if (stemRanges(fold(ss[i]), stems).length || (needle && fold(ss[i]).indexOf(fold(needle)) >= 0)) { at = i; break; }
      text = ss[at];
      for (i = at + 1; i < ss.length && (text + ' ' + ss[i]).length <= 250; i++) text += ' ' + ss[i];
      seg = (at > 0 ? '… ' : '') + text;
    }
    return seg;
  }
  function sharedEntity(a, b) {
    for (var i = 0; i < a.ents.length; i++) if (b.ents.indexOf(a.ents[i]) >= 0 && a.ents[i].indexOf('topic:uprawnienia') < 0) return a.ents[i];
    return null;
  }
  // Returns rows in relevance order for both scopes; the scope and the filters are applied later, locally.
  function search(q) {
    var stems = stemsOf(q), rows = [], used = {};
    function push(it, m, o) {
      o = o || {};
      used[it.key] = true;
      var text = fragment(it, stems, o.needle);
      rows.push({ it: it, m: m, text: text, html: markText(text, stems), path: m === 'graph' ? { from: itemByKey[o.from], via: entById[o.via] } : null });
    }
    if (!stems.length) return rows;
    ITEMS.forEach(function (it) {
      var dt = distinctStems(it.titleFold, stems), db = distinctStems(it.textFold, stems);
      it._d = db; it._score = db * 10 + dt * 6 + (it.date > '2026-11-20' ? 1 : 0);
    });
    var ranked = ITEMS.slice().sort(function (a, b) { return b._score - a._score || (a.date < b.date ? 1 : a.date > b.date ? -1 : 0); });
    if (fold(q.trim()) === fold(DEFAULT_Q)) {
      CURATED.forEach(function (c) { if (itemByKey[c.key]) push(itemByKey[c.key], c.m, c); });
      // the long tail: loosely related notes, reached through an entity of a top hit or by meaning alone
      var graphLeft = 5;
      ranked.forEach(function (it) {
        if (used[it.key]) return;
        var from = null, via = null;
        ['n-arch', 'm-maska', 'n-euvic'].some(function (k) { via = sharedEntity(itemByKey[k], it); if (via) from = k; return !!via; });
        if (it._d >= 3) push(it, 'words');
        else if (via && graphLeft-- > 0) push(it, 'graph', { from: from, via: via });
        else push(it, 'meaning');
      });
      return rows;
    }
    var need = Math.max(1, Math.ceil(stems.length / 2));
    ranked.forEach(function (it) { if (it._d >= need) push(it, 'words'); });
    if (!rows.length) return rows;
    var top = rows.slice(0, 3).map(function (r) { return r.it; }), graph = 0, meaning = 0;
    ranked.forEach(function (it) {
      if (used[it.key] || graph >= 6) return;
      for (var i = 0; i < top.length; i++) {
        var via = sharedEntity(top[i], it);
        if (via) { push(it, 'graph', { from: top[i].key, via: via }); graph++; return; }
      }
    });
    ranked.forEach(function (it) {
      if (used[it.key] || meaning >= 5) return;
      if (top.some(function (t) { return t.tags.some(function (tag) { return it.tags.indexOf(tag) >= 0; }); })) { push(it, 'meaning'); meaning++; }
    });
    return rows;
  }

  // ----- State -----
  var st = {
    query: DEFAULT_Q, scope: 'all', own: 'all', rows: [], shown: [], cursor: -1, timeMs: 0,
    f: { tag: [], folder: [], author: [], date: null, image: null, shared: null, ent: [] }
  };
  var DATES = [['today', 'Dzisiaj'], ['7d', 'Ostatnie 7 dni'], ['30d', 'Ostatnie 30 dni'], ['older', 'Starsze niż 30 dni']];
  var IMAGES = [['yes', 'Z obrazem'], ['no', 'Bez obrazu']];
  var SHARES = [['by-me', 'Udostępnione przeze mnie'], ['with-me', 'Udostępnione mi'], ['private', 'Prywatne']];
  function dayOffset(days) { return new Date(Date.parse(D.today + 'T00:00:00Z') - days * 86400000).toISOString().slice(0, 10); }
  var DAY7 = dayOffset(7), DAY30 = dayOffset(30);
  function label(list, id) { for (var i = 0; i < list.length; i++) if (list[i][0] === id) return list[i][1]; return ''; }

  var TESTS = {
    scope: function (it) { return st.scope === 'all' || it.kind === 'note'; },
    tag: function (it) { return st.f.tag.every(function (t) { return it.tags.indexOf(t) >= 0; }); },
    folder: function (it) { return !st.f.folder.length || (!!it.folder && st.f.folder.some(function (f) { return it.folder === f || it.folder.indexOf(f + '/') === 0; })); },
    author: function (it) { return !st.f.author.length || st.f.author.indexOf(it.author) >= 0; },
    date: function (it) { var d = st.f.date; return !d || (d === 'today' ? it.date === D.today : d === '7d' ? it.date >= DAY7 : d === '30d' ? it.date >= DAY30 : it.date < DAY30); },
    image: function (it) { return !st.f.image || (st.f.image === 'yes') === it.hasImage; },
    shared: function (it) { return !st.f.shared || it.shared === st.f.shared; },
    ent: function (it) { return st.f.ent.every(function (e) { return it.ents.indexOf(e) >= 0; }); }
  };
  var KINDS = Object.keys(TESTS);
  // Rows that pass every filter, optionally ignoring one kind (for the counts of a single-choice filter).
  function passing(skip) {
    return st.rows.filter(function (r) { return KINDS.every(function (k) { return k === skip || TESTS[k](r.it); }); });
  }
  function anyFilter() { var f = st.f; return !!(f.tag.length || f.folder.length || f.author.length || f.date || f.image || f.shared || f.ent.length); }
  function scoped() { return st.rows.filter(function (r) { return TESTS.scope(r.it); }); }

  // ----- Result list -----
  function methodBadge(r) {
    if (r.m === 'graph') return '<button class="n5-method" type="button" data-m="graph" data-n5-act="path" aria-expanded="false" data-tip="Pokaż ścieżkę w grafie" data-tip-pos="top">' + icon('graph') + 'graf · 2 skoki' + icon('chevron-d', 'n5-caret') + '</button>';
    return '<span class="n5-method" data-m="' + r.m + '">' + icon(r.m === 'words' ? 'type' : 'sparkles') + (r.m === 'words' ? 'słowa' : 'znaczenie') + '</span>';
  }
  function sourceBadge(it) {
    if (it.kind === 'file') return '<span class="n5-source is-project">' + icon('folder') + '<span>Projekt ' + esc(it.project.name) + ' · ' + esc(it.file.file) + ', ' + esc(it.file.loc) + '</span></span>';
    return '<span class="n5-source">' + icon('file-text') + '<span>notatka</span></span>';
  }
  function nodeChip(it, self) {
    if (it.kind === 'file') return '<span class="n5-node' + (self ? ' is-self' : '') + '">' + icon('file') + '<span>' + esc(it.file.file) + '</span></span>';
    return '<button class="n5-node' + (self ? ' is-self' : '') + '" type="button" data-note-open="' + it.key + '">' + icon('file-text') + '<span>' + esc(it.title) + '</span></button>';
  }
  function pathHtml(r) {
    var e = r.path.via;
    return '<div class="n5-path" hidden><span class="n5-path-label">Ścieżka</span>' + nodeChip(r.path.from) + icon('arrow-r') +
      '<button class="n5-node" type="button" data-kind="' + e.kind + '" data-n5-ent="' + e.id + '" data-tip="Zawęź do: ' + esc(e.name) + '" data-tip-pos="top"><span class="nt-kdot"></span><span>' + esc(e.name) + '</span></button>' +
      icon('arrow-r') + nodeChip(r.it, true) + '</div>';
  }
  function rowHtml(r, i) {
    var it = r.it, p = D.person(it.author), meta, title;
    if (it.kind === 'file') {
      title = '<span class="n5-res-title">' + esc(it.title) + '</span>';
      meta = icon('folder') + '<span class="path">' + esc(it.project.code + ' · ' + it.project.name) + '</span><span class="dot">·</span><span>' + it.date + '</span><span class="dot">·</span><span>dodał' + (/a$/.test(p.first) ? 'a' : '') + ' ' + esc(p.name) + '</span>';
    } else {
      title = '<a class="nt-wikilink n5-res-title" data-note="' + it.key + '">' + esc(it.title) + '</a>';
      meta = icon('folder') + '<span class="path">' + esc(D.folderPath(it.folder).join(' / ')) + '</span><span class="dot">·</span><span>' + it.date + '</span><span class="dot">·</span><span' + (isForeign(it) ? ' class="by" data-tip="Udostępniona Tobie" data-tip-pos="top">' + icon('users') : '>') + esc(p.name) + '</span>';
    }
    return '<div class="n5-res' + (i === st.cursor ? ' cursor' : '') + '" role="option" id="n5-res-' + i + '" data-i="' + i + '" data-key="' + it.key + '" aria-selected="' + (i === st.cursor) + '">' + avatar(p) +
      '<div class="n5-res-main"><div class="n5-res-top">' + title + methodBadge(r) + '</div><div class="n5-res-meta">' + meta + '</div>' +
      '<div class="n5-res-snip">' + r.html + '</div>' + (r.path ? pathHtml(r) : '') +
      '<div class="n5-res-foot">' + sourceBadge(it) + it.tags.map(function (t) { return '<span class="nt-tag">#' + esc(t) + '</span>'; }).join('') + '</div></div></div>';
  }
  function fmtTime(ms) { return (ms / 1000).toFixed(2).replace('.', ',') + ' s'; }
  function renderStatus() {
    var total = scoped().length, shown = st.shown.length, stale = input.value.trim() !== st.query;
    if (pane.getAttribute('data-busy') === 'true') {
      statusEl.innerHTML = '<span class="nt-dot" data-state="busy"></span><b>Szukam w treści</b><span class="sep">·</span><span>znaczenie, słowa i graf w ' + (st.scope === 'all' ? 'notatkach i 3 projektach' : 'notatkach') + '</span>';
      return;
    }
    var count = anyFilter() ? '<b>' + shown + ' z ' + total + '</b> ' + plural(total, 'wyniku', 'wyników', 'wyników') : '<b>' + total + '</b> ' + plural(total, 'wynik', 'wyniki', 'wyników');
    statusEl.innerHTML = count + '<span class="sep">·</span><span>' + fmtTime(st.timeMs) + '</span><span class="sep q-sep">·</span><span class="q">„' + esc(st.query) + '”</span>' +
      (stale ? '<span class="hint"><kbd>Enter</kbd>szuka w treści</span>' : anyFilter() ? '<span class="hint">filtry działają lokalnie</span>' : '');
  }
  function renderResults() {
    st.shown = passing();
    if (st.cursor >= st.shown.length) st.cursor = st.shown.length - 1;
    resultsEl.innerHTML = st.shown.map(rowHtml).join('');
    resultsEl.hidden = !st.shown.length;
    if (st.cursor >= 0) resultsEl.setAttribute('aria-activedescendant', 'n5-res-' + st.cursor); else resultsEl.removeAttribute('aria-activedescendant');
    emptyEl.hidden = st.shown.length > 0;
    if (!st.shown.length) {
      var none = !scoped().length;
      emptyEl.innerHTML = icon('search') + (none
        ? '<b>Brak wyników dla „' + esc(st.query) + '”</b><span>Nic w ' + (st.scope === 'all' ? 'notatkach i plikach projektów' : 'notatkach') + ', które możesz czytać, nie pasuje do tego zapytania.</span>' +
          '<div class="acts">' + (st.scope === 'notes' && st.rows.length ? '<button class="btn btn-sm" type="button" data-n5-scope="all">' + icon('folder') + 'Szukaj też w projektach</button>' : '') +
          '<button class="btn btn-sm" type="button" data-n5-run="' + esc(DEFAULT_Q) + '">' + icon('history') + 'Wróć do poprzedniego zapytania</button></div>'
        : '<b>Żaden wynik nie przechodzi przez filtry</b><span>Zapytanie zwróciło ' + scoped().length + ' ' + plural(scoped().length, 'wynik', 'wyniki', 'wyników') + ', ale wybrane filtry wykluczają wszystkie.</span>' +
          '<div class="acts"><button class="btn btn-primary btn-sm" type="button" data-n5-act="clear-filters">' + icon('x') + 'Wyczyść filtry</button></div>');
    }
    renderStatus();
  }
  function setCursor(i, reveal) {
    st.cursor = i;
    $$('.n5-res', resultsEl).forEach(function (el) { var on = +el.getAttribute('data-i') === i; el.classList.toggle('cursor', on); el.setAttribute('aria-selected', on ? 'true' : 'false'); if (on && reveal) el.scrollIntoView({ block: 'nearest' }); });
    if (i >= 0) resultsEl.setAttribute('aria-activedescendant', 'n5-res-' + i); else resultsEl.removeAttribute('aria-activedescendant');
  }
  function openRow(i) {
    var r = st.shown[i];
    if (!r) return;
    if (r.it.kind === 'note') NT.openNote(r.it.key, { newTab: true });
    else NT.toast('Plik „' + r.it.file.file + '” otwiera się w aplikacji Projekty, w miejscu: ' + r.it.file.loc + '.', { tone: 'info', icon: 'folder' });
  }
  function togglePath(row, force) {
    var btn = $('[data-n5-act="path"]', row), box = $('.n5-path', row);
    if (!btn || !box) return;
    var open = force === undefined ? box.hidden : force;
    box.hidden = !open;
    btn.setAttribute('aria-expanded', open ? 'true' : 'false');
  }

  // ----- Filters: chips, menus, facets -----
  function chipLabel(kind) {
    var f = st.f, first;
    if (kind === 'tag') return f.tag.length ? 'Tag: ' + f.tag[0] + (f.tag.length > 1 ? ' +' + (f.tag.length - 1) : '') : 'Tag';
    if (kind === 'folder') return f.folder.length ? D.folderPath(f.folder[0]).join(' / ') + (f.folder.length > 1 ? ' +' + (f.folder.length - 1) : '') : 'Folder';
    if (kind === 'author') { first = f.author.length && D.person(f.author[0]); return first ? (f.author.length > 1 ? first.first + ' +' + (f.author.length - 1) : first.name) : 'Autor'; }
    if (kind === 'date') return f.date ? label(DATES, f.date) : 'Data';
    if (kind === 'image') return f.image ? label(IMAGES, f.image) : 'Ma obraz';
    return f.shared ? label(SHARES, f.shared) : 'Udostępnione';
  }
  function renderChips() {
    $$('.n5-chip[data-f]').forEach(function (chip) {
      var kind = chip.getAttribute('data-f'), v = st.f[kind], on = Array.isArray(v) ? v.length > 0 : !!v;
      chip.classList.toggle('is-on', on);
      $('[data-label]', chip).textContent = chipLabel(kind);
      $('.n5-chip-x', chip).hidden = !on;
    });
    hook('ent-chips').innerHTML = st.f.ent.map(function (id) {
      var e = entById[id];
      return '<span class="n5-chip is-on is-ent"><span class="n5-chip-btn" data-kind="' + e.kind + '"><span class="nt-kdot"></span><span data-label>' + esc(e.name) + '</span></span>' +
        '<button class="n5-chip-x" type="button" data-n5-ent="' + id + '" aria-label="Usuń filtr: ' + esc(e.name) + '">' + icon('x') + '</button></span>';
    }).join('');
    $('[data-n5-act="clear-filters"]', pane).hidden = !anyFilter();
  }
  function count(rows, test) { var c = 0; rows.forEach(function (r) { if (test(r.it)) c++; }); return c; }
  function item(attr, checked, inner, n, role) {
    return '<button type="button" role="' + (role || 'menuitemcheckbox') + '" aria-checked="' + (checked ? 'true' : 'false') + '" ' + attr + (n === 0 && !checked ? ' class="is-zero"' : '') + '>' + inner +
      '<span class="n">' + n + '</span>' + icon('check', 'mn-check') + '</button>';
  }
  function renderMenus() {
    var all = passing(), f = st.f, rows;
    $('[data-menu="f-tag"]', doc).innerHTML = '<div class="mn-label">Tag - wszystkie zaznaczone naraz</div>' + D.tags.map(function (t) {
      return item('data-n5-f="tag:' + esc(t.id) + '"', f.tag.indexOf(t.id) >= 0, '<span class="hash">#</span><span>' + esc(t.id) + '</span>', count(all, function (it) { return it.tags.indexOf(t.id) >= 0; }));
    }).join('');
    rows = passing('folder');
    $('[data-menu="f-folder"]', doc).innerHTML = '<div class="mn-label">Folder</div>' + D.folders.map(function (fo) {
      return item('data-n5-f="folder:' + fo.id + '"', f.folder.indexOf(fo.id) >= 0, icon(fo.parent ? 'folder' : 'folder-open') + '<span>' + esc(D.folderPath(fo.id).join(' / ')) + '</span>',
        count(rows, function (it) { return !!it.folder && (it.folder === fo.id || it.folder.indexOf(fo.id + '/') === 0); }));
    }).join('');
    rows = passing('author');
    $('[data-menu="f-author"]', doc).innerHTML = '<div class="mn-label">Autor</div>' + D.people.map(function (p) {
      return item('data-n5-f="author:' + p.id + '"', f.author.indexOf(p.id) >= 0, avatar(p) + '<span>' + esc(p.name) + (p.id === D.me ? ' (Ty)' : '') + '</span>', count(rows, function (it) { return it.author === p.id; }));
    }).join('');
    function radios(kind, list, title, test) {
      var base = passing(kind);
      $('[data-menu="f-' + kind + '"]', doc).innerHTML = '<div class="mn-label">' + title + '</div>' + list.map(function (o) {
        return item('data-n5-f="' + kind + ':' + o[0] + '"', f[kind] === o[0], '<span>' + o[1] + '</span>', count(base, function (it) { return test(it, o[0]); }), 'menuitemradio');
      }).join('');
    }
    radios('date', DATES, 'Data zmiany', function (it, d) { return d === 'today' ? it.date === D.today : d === '7d' ? it.date >= DAY7 : d === '30d' ? it.date >= DAY30 : it.date < DAY30; });
    radios('image', IMAGES, 'Obraz w treści', function (it, v) { return (v === 'yes') === it.hasImage; });
    radios('shared', SHARES, 'Udostępnianie', function (it, v) { return it.shared === v; });
  }
  function facetRow(attr, active, inner, n) {
    return '<button class="n5-facet' + (active ? ' active' : '') + (n === 0 && !active ? ' is-zero' : '') + '" type="button" aria-pressed="' + (active ? 'true' : 'false') + '" ' + attr + '>' + inner +
      '<span class="nt-nav-count">' + n + '</span>' + icon('check') + '</button>';
  }
  function secTitle(text, ic) { return '<div class="nt-ctx-sec-title">' + icon(ic) + text + '</div>'; }
  function renderFacets() {
    var host = hook('facets'), base = scoped(), cur = passing(), f = st.f, html = '';
    function known(test) { return count(base, test) > 0; }
    var groups = [['person', 'Osoby'], ['org', 'Firmy'], ['topic', 'Tematy']];
    html += '<section>' + secTitle('Encje', 'graph');
    groups.forEach(function (g) {
      var list = ENTITIES.filter(function (e) { return e.kind === g[0] && known(function (it) { return it.ents.indexOf(e.id) >= 0; }); })
        .map(function (e) { return { e: e, n: count(cur, function (it) { return it.ents.indexOf(e.id) >= 0; }), all: count(base, function (it) { return it.ents.indexOf(e.id) >= 0; }) }; })
        .sort(function (a, b) { return b.all - a.all; }).slice(0, g[0] === 'topic' ? 8 : 5);
      if (!list.length) return;
      html += '<div class="n5-fsub">' + g[1] + '</div>' + list.map(function (x) {
        return facetRow('data-n5-ent="' + x.e.id + '" data-kind="' + x.e.kind + '"', f.ent.indexOf(x.e.id) >= 0, '<span class="nt-kdot"></span><span class="l">' + esc(x.e.name) + '</span>', x.n);
      }).join('');
    });
    html += '</section><section>' + secTitle('Tagi', 'hash') + D.tags.filter(function (t) { return known(function (it) { return it.tags.indexOf(t.id) >= 0; }); }).map(function (t) {
      return facetRow('data-n5-f="tag:' + esc(t.id) + '"', f.tag.indexOf(t.id) >= 0, '<span class="hash">#</span><span class="l">' + esc(t.id) + '</span>', count(cur, function (it) { return it.tags.indexOf(t.id) >= 0; }));
    }).join('') + '</section>';
    var byAuthor = passing('author');
    html += '<section>' + secTitle('Autorzy', 'users') + D.people.filter(function (p) { return known(function (it) { return it.author === p.id; }); }).map(function (p) {
      return facetRow('data-n5-f="author:' + p.id + '"', f.author.indexOf(p.id) >= 0, avatar(p) + '<span class="l">' + esc(p.name) + (p.id === D.me ? ' (Ty)' : '') + '</span>', count(byAuthor, function (it) { return it.author === p.id; }));
    }).join('') + '</section>';
    html += '<p class="n5-facet-note">Liczba przy pozycji to wyniki, które zostaną po jej wybraniu. Encje i tagi łączą się spójnikiem „i”, autorzy spójnikiem „lub”.</p>';
    if (!base.length) html = '<div class="nt-empty is-static">' + icon('sliders') + '<b>Nie ma czego zawężać</b><span>Zawężanie pojawi się razem z wynikami.</span></div>';
    host.innerHTML = html;
    hook('facet-sum').textContent = base.length ? (anyFilter() ? st.shown.length + ' z ' + base.length : base.length + ' ' + plural(base.length, 'wynik', 'wyniki', 'wyników')) : '';
  }
  // One entry point after any change of scope or filters: everything is recomputed in the same frame.
  function refresh() {
    renderResults();
    renderChips();
    renderMenus();
    renderFacets();
    $$('[data-n5-scope]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-n5-scope') === st.scope); b.setAttribute('aria-pressed', b.getAttribute('data-n5-scope') === st.scope ? 'true' : 'false'); });
  }
  function toggleFilter(spec) {
    var c = spec.indexOf(':'), kind = spec.slice(0, c), val = spec.slice(c + 1), f = st.f;
    if (Array.isArray(f[kind])) { var at = f[kind].indexOf(val); if (at >= 0) f[kind].splice(at, 1); else f[kind].push(val); }
    else f[kind] = f[kind] === val ? null : val;
    st.cursor = -1;
    bodyEl.scrollTop = 0;
    refresh();
    return Array.isArray(f[kind]);
  }
  function clearFilters() { st.f = { tag: [], folder: [], author: [], date: null, image: null, shared: null, ent: [] }; st.cursor = -1; bodyEl.scrollTop = 0; refresh(); }

  // ----- Answer: every word is in the DOM from the start and fades in on a fixed clock -----
  // Every sentence names the source it rests on, so a sentence leaves together with a source that is filtered out
  // (the projects scope, or "Moje": no note written by somebody else may reach the answer - plan 5.3).
  var ANSWER = [
    { src: 'n-arch', text: 'Notatkę udostępnioną projektowi widzi każdy członek tego projektu, który ma dostęp do jego wiedzy - od razu, bez dodawania osób pojedynczo' },
    { src: 'm-maska', text: 'Udostępnienie nie kopiuje danych: zmienia maskę widoczności, a każde zapytanie niesie listę notatek, które wolno czytać, i filtr działa jeszcze przed rerankerem' },
    { text: 'Osoba spoza projektu nie zobaczy ani treści, ani śladu samego projektu' },
    { src: 'f-opz-14', scope: 'all', text: 'Tego samego wymaga zamawiający w przetargu: dostęp ma wynikać z przynależności do zespołu projektu, a nie z ręcznie prowadzonych list' },
    { src: 'n-euvic', scope: 'notes', text: 'Tak samo ustalono z klientem na spotkaniu 28.11: notatka w projekcie ma być od razu widoczna dla zespołu, a odbiorcy pochodzą z grup w katalogu, bez ręcznych list' },
    { src: 'm-prawny', text: 'Otwarte zostaje pytanie działu prawnego, kto jest administratorem danych w notatkach użytkowników' }
  ];
  var ans = { timer: 0, at: 0, nodes: [], sources: [], words: 0 };
  function isForeign(it) { return it.kind === 'note' && it.author !== D.me; }
  function mayAnswer(it) { return st.own === 'all' || !isForeign(it); }
  function answerFor() {
    var parts;
    if (fold(st.query.trim()) === fold(DEFAULT_Q)) {
      parts = ANSWER.filter(function (p) { return (!p.scope || p.scope === st.scope) && (!p.src || mayAnswer(itemByKey[p.src])); });
    } else {
      var top = scoped().filter(function (r) { return mayAnswer(r.it); }).slice(0, 3);
      if (!top.length) return null;
      parts = [{ text: 'Najbliżej tego pytania ' + (top.length === 1 ? 'jest jeden fragment' : 'są ' + (top.length === 2 ? 'dwa fragmenty' : 'trzy fragmenty')) + ' z Twoich źródeł' }]
        .concat(top.map(function (r) { return { src: r.it.key, text: (sentences(r.text.replace(/^… /, ''))[0] || r.text).replace(/[.?!]$/, '') }; }));
    }
    var sources = [];
    return { sources: sources, text: parts.map(function (p) {
      if (!p.src) return p.text + '.';
      if (sources.indexOf(p.src) < 0) sources.push(p.src);
      return p.text + ' [' + (sources.indexOf(p.src) + 1) + '].';
    }).join(' ') };
  }
  function sourceHtml(key, n) {
    var it = itemByKey[key], p = D.person(it.author), file = it.kind === 'file', foreign = isForeign(it);
    return '<li><button class="n5-src' + (foreign ? ' is-foreign' : '') + '" type="button" data-fn="' + n + '" data-key="' + key + '"' + (file ? ' data-tip="Projekt ' + esc(it.project.name) + ' · ' + esc(it.file.file) + ', ' + esc(it.file.loc) + '" data-tip-pos="top"' : '') + '>' +
      '<span class="n5-src-n">' + n + '</span><span class="n5-src-t">' + esc(file ? it.file.file + ', ' + it.file.loc : it.title) + '</span>' +
      '<span class="n5-src-m">' + avatar(p) + '<span class="who">' + esc(p.name) + '</span><span class="kind' + (file ? ' is-project' : '') + '">' + (file ? 'projekt · plik' : foreign ? 'udostępniona' : 'notatka') + '</span></span></button></li>';
  }
  function setAnswerState(state) {
    answerEl.setAttribute('data-state', state);
    var n = ans.sources.length, src = n + ' ' + plural(n, 'źródło', 'źródła', 'źródeł');
    hook('ans-state').innerHTML = state === 'streaming' ? '<span class="nt-dot" data-state="busy"></span>Pisze na podstawie ' + n + ' ' + plural(n, 'źródła', 'źródeł', 'źródeł')
      : state === 'stopped' ? 'Zatrzymana po ' + ans.words + ' ' + plural(ans.words, 'słowie', 'słowach', 'słowach') + ' · ' + src
      : 'Gotowa · ' + src + ' · ' + fmtTime(ans.nodes.length * WORD_MS);
  }
  function stopTimer() { clearTimeout(ans.timer); ans.timer = 0; }
  function startAnswer(instant) {
    stopTimer();
    var a = answerFor(), textEl = hook('ans-text');
    answerEl.hidden = !a;
    if (!a) return;
    ans.sources = a.sources;
    textEl.innerHTML = a.text.split(/\s+/).map(function (tok) {
      var m = /^\[(\d)\](.*)$/.exec(tok);
      return m ? '<button class="n5-fn n5-w" type="button" data-fn="' + m[1] + '" aria-label="Źródło ' + m[1] + '">' + m[1] + '</button>' + (m[2] ? '<span class="n5-w">' + esc(m[2]) + '</span>' : '')
        : '<span class="n5-w">' + esc(tok) + '</span>';
    }).join(' ');
    hook('sources').innerHTML = a.sources.map(function (k, i) { return sourceHtml(k, i + 1); }).join('');
    ans.nodes = $$('.n5-w', textEl);
    ans.at = 0; ans.words = 0;
    if (reduce || instant) { ans.nodes.forEach(function (n) { n.classList.add('is-on'); }); ans.at = ans.nodes.length; setAnswerState('done'); return; }
    setAnswerState('streaming');
    ans.timer = setTimeout(tick, WORD_MS);
  }
  function tick() {
    var n = ans.nodes[ans.at++];
    if (n) {
      n.classList.add('is-on');
      if (n.tagName === 'SPAN') ans.words++;
      // a footnote arrives together with the word it follows
      if (ans.nodes[ans.at] && ans.nodes[ans.at].classList.contains('n5-fn')) ans.nodes[ans.at++].classList.add('is-on');
    }
    if (ans.at >= ans.nodes.length) { ans.timer = 0; setAnswerState('done'); return; }
    ans.timer = setTimeout(tick, WORD_MS);
  }
  function stopAnswer() {
    if (!ans.timer) return;
    stopTimer();
    for (var i = ans.nodes.length - 1; i >= ans.at; i--) ans.nodes[i].remove();
    ans.nodes.length = ans.at;
    hook('ans-text').insertAdjacentHTML('beforeend', '<span class="n5-w is-on">…</span>');
    setAnswerState('stopped');
  }
  function hot(n, on) { $$('[data-fn="' + n + '"]', answerEl).forEach(function (el) { el.classList.toggle('is-hot', on); }); }
  function flash(el, cls) {
    el.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' });
    el.classList.remove(cls); void el.offsetWidth; el.classList.add(cls);
  }

  // ----- Running a query -----
  var busyTimer = 0;
  function finish() {
    busyTimer = 0;
    st.rows = search(st.query);
    st.timeMs = 240 + hash(fold(st.query)) % 330;
    st.cursor = -1;
    pane.setAttribute('data-busy', 'false');
    bodyEl.scrollTop = 0;
    refresh();
    startAnswer();
    renderSide();
    syncField();
  }
  function run(q, o) {
    q = (q === undefined ? input.value : q).replace(/\s+/g, ' ').trim();
    if (input.value.trim() !== q) input.value = q;
    renderInstant();
    if (!q) { syncField(); input.focus(); return; }
    clearTimeout(busyTimer);
    stopTimer();
    st.query = q;
    remember(q);
    if (reduce || (o && o.instant)) { finish(); return; }
    pane.setAttribute('data-busy', 'true');
    bodyEl.scrollTop = 0;
    renderStatus();
    renderSide();
    syncField();
    busyTimer = setTimeout(finish, BUSY_MS);
  }
  function setScope(scope) {
    if (st.scope === scope) return;
    st.scope = scope;
    st.cursor = -1;
    bodyEl.scrollTop = 0;
    refresh();
    if (pane.getAttribute('data-busy') !== 'true') startAnswer();
  }
  // "Moje" is a filter over what the answer may cite, not a new question: nothing streams again
  function setOwn(own) {
    st.own = own;
    $$('[data-n5-own]').forEach(function (b) { var on = b.getAttribute('data-n5-own') === own; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    hook('own-hint').textContent = own === 'mine' ? 'Tylko notatki, których jesteś autorką.' : 'Cudze notatki są oznaczone autorem.';
    if (pane.getAttribute('data-busy') !== 'true') startAnswer(true);
  }
  function syncField() {
    field.classList.toggle('is-empty', !input.value);
    field.classList.toggle('is-armed', !!input.value.trim() && input.value.trim() !== st.query);
  }

  // ----- Instant tier: titles and tags of every note, on each input event -----
  var titleCache = {};
  function titleFold(n) { return titleCache[n.id] || (titleCache[n.id] = fold(n.title)); }
  function renderInstant() {
    var raw = input.value.trim(), list = hook('instant-list'), cnt = hook('instant-count');
    if (!raw) {
      list.innerHTML = '<span class="n5-instant-none">Zacznij pisać: tytuły i tagi ' + D.fmtInt(D.count('view:all')) + ' notatek odpowiadają od razu, bez Entera.</span>';
      cnt.textContent = '';
      return;
    }
    var term = fold(raw).replace(/\s+/g, ' '), stems = stemsOf(raw), hits = [], notes = D.notes, i, n, m;
    for (i = 0; i < notes.length; i++) {
      n = notes[i];
      if (n.trashed) continue;
      m = NT.fuzzy(term, titleFold(n));
      if (m) hits.push({ n: n, score: m.score, pos: m.pos });
    }
    // a whole question rarely fits one title: fall back to any stem of the question at the start of a title word
    if (!hits.length && stems.length) {
      for (i = 0; i < notes.length; i++) {
        n = notes[i];
        if (n.trashed) continue;
        var rs = stemRanges(titleFold(n), stems);
        if (!rs.length) continue;
        var pos = [], seen = {}, d = 0;
        rs.forEach(function (r) { if (!seen[r[2]]) { seen[r[2]] = true; d++; } for (var k = r[0]; k < r[1]; k++) pos.push(k); });
        hits.push({ n: n, score: d * 100, pos: pos });
      }
    }
    hits.sort(function (a, b) { return b.score - a.score || (a.n.modified < b.n.modified ? 1 : a.n.modified > b.n.modified ? -1 : 0); });
    var tags = D.tags.filter(function (t) { var tf = fold(t.id); return !!NT.fuzzy(term, tf) || stems.some(function (s) { return tf.indexOf(s) === 0; }); }).slice(0, 3);
    list.innerHTML = tags.map(function (t) { return '<button class="n5-inst is-tag" type="button" data-n5-f="tag:' + esc(t.id) + '" data-tip="Zawęź do tagu" data-tip-pos="bottom"><span>' + esc(t.id) + '</span></button>'; }).join('') +
      hits.slice(0, 8).map(function (h) { return '<button class="n5-inst" type="button" data-note-open="' + h.n.id + '">' + icon('file-text') + '<span>' + NT.highlight(h.n.title, h.pos) + '</span></button>'; }).join('') ||
      '<span class="n5-instant-none">Brak dopasowań w tytułach i tagach. Enter przeszuka treść.</span>';
    cnt.textContent = hits.length ? D.fmtInt(hits.length) + ' ' + plural(hits.length, 'tytuł', 'tytuły', 'tytułów') + (tags.length ? ' · ' + tags.length + ' ' + plural(tags.length, 'tag', 'tagi', 'tagów') : '') : '';
  }

  // ----- Side panel: saved and recent searches -----
  var saved = [{ q: 'terminy pilota Euvic' }, { q: 'pytania do OPZ' }, { q: 'limity VRAM przy 32 sesjach' }];
  var recent = [{ q: DEFAULT_Q, when: '12:44' }, { q: 'okno serwisowe', when: '11:20' }, { q: 'klucz encji normalizacja', when: 'wczoraj' }, { q: 'onboarding Karolina', when: '2026-11-30' }];
  function remember(q) {
    recent = recent.filter(function (r) { return r.q !== q; });
    recent.unshift({ q: q, when: 'teraz' });
    recent.length = Math.min(recent.length, 6);
  }
  function isSaved(q) { return saved.some(function (s) { return s.q === q; }); }
  function qRow(r, i, kind) {
    var on = r.q === st.query;
    return '<div class="n5-q' + (kind === 'saved' ? ' is-saved' : '') + (on ? ' active' : '') + '"><button class="n5-q-run" type="button" data-n5-run="' + esc(r.q) + '"' + (on ? ' aria-current="true"' : '') + '>' + icon(kind === 'saved' ? 'star' : 'clock') +
      '<span class="n5-q-t">' + esc(r.q) + '</span>' + (r.when ? '<span class="n5-q-m">' + r.when + '</span>' : '') + '</button>' +
      (kind === 'saved' ? '<button class="n5-q-x" type="button" data-n5-unsave="' + i + '" aria-label="Usuń z zapisanych" data-tip="Usuń z zapisanych">' + icon('x') + '</button>'
        : isSaved(r.q) ? '' : '<button class="n5-q-x" type="button" data-n5-save="' + esc(r.q) + '" aria-label="Zapisz to wyszukiwanie" data-tip="Zapisz">' + icon('star') + '</button>') + '</div>';
  }
  function renderSide() {
    hook('saved').innerHTML = saved.length ? saved.map(function (r, i) { return qRow(r, i, 'saved'); }).join('') : '<div class="n5-qnone">Zapisane wyszukiwania pojawią się tutaj.</div>';
    hook('recent').innerHTML = recent.map(function (r, i) { return qRow(r, i, 'recent'); }).join('');
    var btn = $('[data-n5-act="save"]');
    btn.disabled = isSaved(st.query);
    $('span', btn).textContent = btn.disabled ? 'To wyszukiwanie jest zapisane' : 'Zapisz bieżące wyszukiwanie';
  }
  function saveQuery(q) {
    if (isSaved(q)) return;
    saved.unshift({ q: q });
    renderSide();
    NT.toast('Zapisano wyszukiwanie: ' + q, { icon: 'star', undo: function () { saved = saved.filter(function (s) { return s.q !== q; }); renderSide(); } });
  }

  // ----- Scenes (mockup only) -----
  var DESC = {
    szukaj: 'Tryb Szukaj: tytuły i tagi odpowiadają przy każdym znaku, pełne wyszukiwanie (znaczenie, słowa, graf) i odpowiedź z przypisami ruszają po Enter.',
    paleta: 'Paleta nad obszarem roboczym: notatki po tytułach i tagach, komendy i przejście do szukania w treści. Strzałki, Enter, Esc.'
  };
  function markScene(name) {
    $$('[data-scene-set]', doc).forEach(function (b) { var on = b.getAttribute('data-scene-set') === name; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    if (DESC[name]) hook('desc').textContent = DESC[name];
  }
  function setScene(name, push) {
    if (name === 'paleta') { S.setMode('notatki'); S.openPalette('przyp odp'); }
    else { name = 'szukaj'; S.closePalette(true); S.setMode('szukaj'); if (S.bp !== 'phone') input.focus(); }
    markScene(name);
    if (push) {
      try {
        var url = new URL(location.href);
        if (name === 'szukaj') url.searchParams.delete('scene'); else url.searchParams.set('scene', name);
        history.replaceState(null, '', url.pathname.split('/').pop() + url.search + url.hash);
      } catch (e) { /* history is unavailable for this origin */ }
    }
  }

  // ----- Events -----
  input.addEventListener('input', function () { renderInstant(); syncField(); renderStatus(); });
  input.addEventListener('keydown', function (e) {
    if (e.key === 'Enter') { e.preventDefault(); run(); }
    else if (e.key === 'ArrowDown' && st.shown.length) { e.preventDefault(); resultsEl.focus(); setCursor(Math.max(0, st.cursor), true); }
    else if (e.key === 'Escape' && input.value) { e.preventDefault(); input.value = ''; renderInstant(); syncField(); renderStatus(); }
  });
  resultsEl.addEventListener('keydown', function (e) {
    var n = st.shown.length, row;
    if (!n) return;
    if (e.key === 'ArrowDown') { e.preventDefault(); setCursor(Math.min(n - 1, st.cursor + 1), true); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); if (st.cursor <= 0) { setCursor(-1); input.focus(); } else setCursor(st.cursor - 1, true); }
    else if (e.key === 'Home') { e.preventDefault(); setCursor(0, true); }
    else if (e.key === 'End') { e.preventDefault(); setCursor(n - 1, true); }
    else if (e.key === 'PageDown') { e.preventDefault(); setCursor(Math.min(n - 1, st.cursor + 5), true); }
    else if (e.key === 'PageUp') { e.preventDefault(); setCursor(Math.max(0, st.cursor - 5), true); }
    else if (e.key === 'Enter' && e.target === resultsEl) { e.preventDefault(); openRow(Math.max(0, st.cursor)); }
    else if ((e.key === 'ArrowRight' || e.key === 'ArrowLeft') && (row = $('.n5-res.cursor', resultsEl))) { e.preventDefault(); togglePath(row, e.key === 'ArrowRight'); }
  });
  resultsEl.addEventListener('focus', function () { if (st.cursor < 0 && st.shown.length && resultsEl.matches(':focus-visible')) setCursor(0, true); });
  app.addEventListener('mouseover', function (e) {
    var fn = e.target.closest && e.target.closest('.n5-fn, .n5-src');
    $$('.is-hot', answerEl).forEach(function (el) { if (!fn || el.getAttribute('data-fn') !== fn.getAttribute('data-fn')) el.classList.remove('is-hot'); });
    if (fn) hot(fn.getAttribute('data-fn'), true);
  });
  answerEl.addEventListener('focusin', function (e) { var fn = e.target.closest('.n5-fn, .n5-src'); if (fn) hot(fn.getAttribute('data-fn'), true); });
  answerEl.addEventListener('focusout', function (e) { var fn = e.target.closest('.n5-fn, .n5-src'); if (fn) hot(fn.getAttribute('data-fn'), false); });
  // Menus are moved into the floating layer of the shell, so the delegation sits on the app, not on the pane.
  app.addEventListener('click', function (e) {
    var t = e.target, el, row;
    if (!t.closest) return;
    if ((el = t.closest('[data-n5-f]'))) {
      // a multi-choice menu stays open; the node is re-rendered by the toggle, so its place is read first
      var inMenu = !!el.closest('.tf-menu'), multi = toggleFilter(el.getAttribute('data-n5-f'));
      if (!multi || !inMenu) NT.closeMenu();
      return;
    }
    if ((el = t.closest('[data-n5-ent]'))) { toggleFilter('ent:' + el.getAttribute('data-n5-ent')); return; }
    if ((el = t.closest('[data-n5-clear]'))) { var k = el.getAttribute('data-n5-clear'); st.f[k] = Array.isArray(st.f[k]) ? [] : null; st.cursor = -1; bodyEl.scrollTop = 0; NT.closeMenu(); refresh(); return; }
    if ((el = t.closest('[data-n5-scope]'))) { setScope(el.getAttribute('data-n5-scope')); return; }
    if ((el = t.closest('[data-n5-own]'))) { setOwn(el.getAttribute('data-n5-own')); return; }
    if ((el = t.closest('[data-n5-run]'))) { run(el.getAttribute('data-n5-run')); if (S.bp === 'phone') S.setZone('work'); return; }
    if ((el = t.closest('[data-n5-save]'))) { saveQuery(el.getAttribute('data-n5-save')); return; }
    if ((el = t.closest('[data-n5-unsave]'))) {
      var at = +el.getAttribute('data-n5-unsave'), gone = saved.splice(at, 1)[0];
      renderSide();
      NT.toast('Usunięto z zapisanych: ' + gone.q, { icon: 'star', undo: function () { saved.splice(Math.min(at, saved.length), 0, gone); renderSide(); } });
      return;
    }
    if ((el = t.closest('[data-n5-act]'))) {
      var act = el.getAttribute('data-n5-act');
      if (act === 'clear') { input.value = ''; renderInstant(); syncField(); renderStatus(); input.focus(); }
      else if (act === 'clear-filters') clearFilters();
      else if (act === 'save') saveQuery(st.query);
      else if (act === 'stop') stopAnswer();
      else if (act === 'replay') startAnswer();
      else if (act === 'path') togglePath(el.closest('.n5-res'));
      return;
    }
    if ((el = t.closest('.n5-fn'))) { var src = $('.n5-src[data-fn="' + el.getAttribute('data-fn') + '"]', answerEl); if (src) flash(src, 'is-flash'); return; }
    if ((el = t.closest('.n5-src'))) {
      var it = itemByKey[el.getAttribute('data-key')];
      row = $('.n5-res[data-key="' + it.key + '"]', resultsEl);
      if (it.kind === 'note') NT.openNote(it.key, { newTab: true });
      else if (row) { setCursor(+row.getAttribute('data-i')); flash(row, 'is-flash'); }
      else NT.toast('Plik „' + it.file.file + '” jest poza bieżącymi filtrami. Otwiera się w aplikacji Projekty.', { tone: 'info', icon: 'folder' });
      return;
    }
    if ((row = t.closest('.n5-res')) && !t.closest('button, a')) { setCursor(+row.getAttribute('data-i')); openRow(+row.getAttribute('data-i')); }
  });
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-scene-set]');
    if (b) setScene(b.getAttribute('data-scene-set'), true);
  });

  // The palette row "Szukaj ... w treści" and NT.search() land here: this screen supplies its own results.
  NT.on('search', function (ask, shell) {
    if (shell !== S) return;
    ask.handled = true;
    if (ask.text) { input.value = ask.text; run(ask.text); }
    if (S.bp !== 'phone') input.focus();
  });
  NT.on('mode', function (mode, shell) {
    if (shell !== S) return;
    if (mode === 'szukaj') { markScene('szukaj'); if (S.bp !== 'phone') input.focus(); }
    else markScene(S.isPaletteOpen() ? 'paleta' : '');
  });
  NT.on('palette', function (open, shell) {
    if (shell !== S) return;
    markScene(open ? 'paleta' : root.getAttribute('data-mode') === 'szukaj' ? 'szukaj' : '');
  });

  // ----- Boot: the default query is already answered, the answer streams once -----
  input.value = st.query;
  renderInstant();
  renderSide();
  finish();
  setScene(new URLSearchParams(location.search).get('scene') === 'paleta' ? 'paleta' : 'szukaj', false);
})();
