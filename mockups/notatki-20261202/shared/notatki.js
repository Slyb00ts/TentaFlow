// ===== File: notatki.js - shared behaviour of the Notatki mockups: shell, panels, note list, tabs, editor basics, context panel, palette, menus, toasts =====
//
// Classic script, no dependencies, works from file://. Load after shared/sprite.js and shared/data.js.
// Every .nt-shell on the page is initialised automatically from the attributes present in the HTML
// (data-mode, data-side, data-ctx, data-focus, data-zone), so a screen can start in any state.
//
// PUBLIC SURFACE: window.NT
//   NT.shells, NT.active                 all shell controllers / the one that last received input
//   NT.initShell(root)                   initialise a .nt-shell element, returns its controller (idempotent)
//   Every function below exists on a controller and on NT itself, where it acts on NT.active:
//     openNote(id, {newTab, background})   open a note in the current tab or in a new one; a note that already has a tab
//                                          is brought forward. Links (wiki-links, context cards, graph nodes) always pass newTab.
//     closeTab(id)  newNote()              tab and note lifecycle
//     setMode(mode)                        notatki | szukaj | graf | udostepnione | kosz; szukaj and graf open (or bring
//                                          forward) their special tab in the tab strip, the other modes show the open note
//     activateTab(id)                      a note id or '@szukaj' / '@graf'
//     toggleSide(force) toggleCtx(force)   panels (force: true = open, false = close)
//     toggleNav(force)                     TentaFlow sidebar: true = expanded, false = icon strip. A platform control: its only
//                                          button sits inside the sidebar and the state is one platform-level key
//     setSideLayout('stacked'|'columns')   list under the tree / list beside the tree; returns the layout in effect (columns
//                                          falls back to stacked while the editor would be narrower than 520 px)
//     newFolder(parentId)                  start an inline "new folder" row in the tree
//     moveNote(note, folderId)  addTag(note, tag)   with a toast and undo
//     setFocus(on)  setZone(zone)          focus mode / phone zone (side | work | ctx)
//     setView(view)                        editor view: visual | source | read
//     setCtxTab(name)  setScope(scope)     context tab / list scope ('view:all', 'folder:praca', 'tag:rag', 'project:prj-7')
//     search(text)                         switch to Szukaj with a query
//     openPalette(text) closePalette()     command palette
//     toast(message, {undo, tone, icon, duration})
//     confirm({title, text, list, ok, danger, icon, onOk})   list: lines shown as bullets under the text
//     openMenu(name, anchor) closeMenu()   a .tf-menu[data-menu="name"] placed under the anchor
//     openWindow(name) closeWindow()       a .window-backdrop[data-window="name"]
//     setSaveState(state, {pending})       saved | saving | offline; pending: n gives "Offline - 3 zmiany czekają w tej karcie"
//     setUnsentNotice(count)               slim bar under the top bar: closing the tab loses `count` unsent changes; 0 removes it
//     setIndexState(text | null, state)    own wording for the index indicator (state busy | warn | ok); null hands it back
//     setOnline(flag)  touch()             network state for the save indicator / mark the open note as edited
//     renderCtx()  refreshCounts()         re-render the context panel / the [data-count] badges
//     refreshNoteHead()                    redraw the note header, list rows and the Info pane after a metadata change
//                                          (sharing, project, tags, title) without reopening the note; fires 'note:head'
//     fitMeta()                            refit the one-line meta row; the shell runs it after 'note:open' and 'note:head',
//                                          call it after changing a meta group at any other time
//     setProjects(flag)                    false = the Projekty addon is absent (same as data-projects="off" on .nt-shell):
//                                          no project chip, section, Info row, row marker, preview line or graph node
//     exec(command, value)                 document.execCommand on the note body with the saved selection restored
//     wrapSelection(tag, attrs, unwrap)    wrap the selection in an inline element, or unwrap the closest match
//   Controller only: root, app, frame, layer, bp (wide | mid | narrow | phone), tabs (note ids and special ids), tab (the
//     tab on screen), active (the open note; kept while Szukaj or Graf is on screen), lists, listByName,
//     trashNote(note), restoreNote(note), purgeNotes([note]), escape(), isPaletteOpen(), projectsOff()
//   NT.renderNote(el, id)                read-only prose of a note into any element
//   NT.toMarkdown(el)                    markdown source of a prose element (the dialect from the plan, 7.3)
//   NT.sourceHtml(markdown)              the markdown as HTML for a .nt-source element (escaped, markers coloured)
//   NT.place(el, anchor, {side, align, gap, minTop})   position a floating element that lives in a .nt-layer: anchor is an
//                                        element or a rect; side bottom | top | right, align start | center | end; flips and clamps
//   NT.miniGraph(host, {scope, shell, kinds, onNode, padBottom})   2D canvas graph; scope 'local' (default) or 'all';
//     the handle has setNote(id), redraw(), highlight(id | null) (a note id or 'tag:x' / 'project:x' / 'person:x'), size(), nodes(), destroy();
//                                        kinds: array of node kinds to draw (note, tag, person, project); onNode(node, event) runs
//                                        before the default click action and cancels it by returning false; returns {setNote, redraw, destroy}
//   NT.registerCommand(id, {title, icon, kbd, palette, href, run(shell, arg, event)})   palette + [data-cmd="id"]
//   NT.collab (per shell: shell.collab)   live co-editing demo: presence in the meta row, remote carets and selections, typing
//     start({noteId, people, script, shell})   noteId defaults to the open note. people: ['pj', {id: 'mz', color: 3}] (ids of
//                                          NT_DATA.people; the colour 1..6 is derived from the person unless given).
//                                          Returns false when the note does not exist. A running scenario is stopped first.
//     script: steps in order. Each person (who) has a track of their own, so people act in parallel; a step starts when
//       that person's previous step is over, plus `wait` ms, and not before `at` ms from the start when given. A step
//       without `who` is a barrier: it waits for everybody, then everybody continues from there.
//         {who, join: true} / {who, leave: true}       enter (presence "czyta") / leave the note
//         {who, caret: anchor}                         move the caret
//         {who, select: 'text' | {from: anchor, to: anchor}}   select a range (typing replaces it)
//         {who, type: 'text', cps: 14}                 type at the caret, characters per second; cps: 0 inserts at once
//         {who, del: 3}                                delete backwards (or the selection)
//         {who?, run: function (collab, shell) {}}     call screen code at that point (a toast, a banner)
//         {wait: 800}                                  with who: a pause on that track; without: a pause for everybody
//       anchor: 'start' | 'end' | {after: 'text', nth: 1} | {before: 'text', nth: 1} | {block: index, edge: 'start' | 'end'}
//       (text is searched in the prose as it reads at that moment; an anchor that is not found skips the step)
//     stop()  restart()                    stop keeps the typed text; restart puts back the text from start() and replays
//     running()  noteId() -> the note of the scenario or null  people() -> [{id, color, here, state: 'reading' | 'typing'}]
//     colorOf(personId) -> 1..6
//     Event 'collab': {type: 'start' | 'join' | 'leave' | 'caret' | 'select' | 'edit' | 'idle' | 'end' | 'stop', who, noteId, kind?}
//       ('edit' carries kind: 'insert' | 'delete' and fires per character; 'idle' says a person went from typing back to
//       reading; inside a 'stop' handler people() is already empty and noteId() null, the event carries the note id).
//       Typing over a selection keeps the text in the block or table cell where the selection started. Remote text is stored like any content
//       ('note:save' runs first) but never moves the save indicator. With prefers-reduced-motion the scenario is applied at
//       once and the carets rest. Without a scenario the presence comes from NT_DATA.presenceOf(noteId).
//     Markup it draws: [data-nt="presence"] > .nt-presence > .nt-av.nt-pres[data-nt-c][data-state][data-person] (+ .nt-pres-dot,
//       .nt-pres-more); .nt-doc > .nt-collab-layer > .nt-rcaret[data-nt-c][data-person](.is-active .is-flip .is-low) >
//       .nt-rcaret-flag, and .nt-rsel[data-nt-c] > i. Any element with data-nt-c="1..6" gets that person colour in --nt-pc.
//   NT.run(id, arg, event, shell)
//   NT.registerRow(type, {render(note, ctx)})   row renderer for <div data-nt-list data-row="type">
//   NT.on(name, fn) / NT.off(name, fn)   fn(detail, shell). Events: 'mode', 'layout', 'note:open', 'note:change' (after a save),
//                                        'save', 'view', 'frame', 'palette', 'ctx', 'list', 'note:head' (after EVERY redraw of the
//                                        header: refreshNoteHead and the shell's own moves, tags, project changes), and three with a mutable detail:
//                                        'note:save' {id, html} just BEFORE the body is stored (strip your own decorations from html),
//                                        'note:session' {id, version} when an editing session ends (see VERSIONS),
//                                        'search' {text, handled} from search(text) (set handled = true to supply your own results)
//   NT.setFrameView('desktop' | 'phone') mockup frame size, persisted in ?view=
//   NT.resetLayout()                     forget stored widths, panel states and tabs (same as opening the page with ?reset=1)
//   Built-in commands: note.new, note.pin, note.move, note.copylink, note.export, note.trash, note.restore, trash.empty,
//     tab.close, panel.side, panel.ctx, side.layout, folder.new, tag.add, focus.toggle, mode.<name>, view.visual|source|read, list.pinnedFirst, layout.reset,
//     frame.toggle, go.share|history|dictate|graph, and for the toolbar: fmt.undo|redo|bold|italic|underline|strike|mark,
//     fmt.block (arg p|h1|h2|h3|quote|code), fmt.size (s|m|l|xl), fmt.color (tone|none), fmt.ul|ol|tasks|indent|outdent,
//     ins.table|callout|hr. Registering a command under an existing id replaces it.
//
// VERSIONS  A save never bumps note.version. One editing session is one version, and the number goes up when the session
//   ENDS: the note is left (another note, another tab, the tab closed, the Szukaj or Graf tab) or ten minutes pass without
//   typing. Event 'note:session' {id, version} fires at that moment with a mutable detail: a screen with a history of its
//   own sets detail.version. The status bar shows the latest history point in the meantime.
//
// KEYS  Mod+K palette, Mod+\ side panel, Mod+Shift+\ context panel, Esc closes the topmost layer (menu, preview card,
//   palette, window, drawer, focus mode). Mod+B/I/U stay with the editor; Ctrl+N/P/W belong to the browser and are not used.
//
// STORAGE (localStorage), all cleared by ?reset=1 or NT.resetLayout():
//   tentaflow.sidebar   expanded | collapsed   TentaFlow sidebar: ONE platform-level key (plain string, outside "nt."),
//                                          toggled only by the button inside the sidebar ([data-nt-toggle="nav"])
//   nt.sideLayout   'stacked' | 'columns'      side-panel layout, shared
//   nt.widths       {side, ctx, nav, tree, list}   every width the user can drag, shared
//   nt.ui.<screen>  {side, ctx, tabs, active, tab, ctxTab, scope, sort, sections, tree}   per screen; HTML attributes are the defaults
//   Helpers: NT.esc, NT.fold, NT.icon, NT.kbd, NT.plural, NT.fuzzy, NT.highlight, NT.VList
//
// MARKUP HOOKS (all optional; a screen only gets the behaviour whose hooks it contains)
//   [data-mode-set="graf"]               button switching the mode (top bar, Widoki in the tree, phone mode bar)
//   [data-pane="notatki kosz"]           pane shown in the listed modes (CSS only)
//   [data-nt-toggle="side|ctx|focus|nav"]   panel toggles (nav = TentaFlow sidebar)   [data-nt-zone="side"]   phone zone switch
//   [data-nt-palette-open]               opens the palette      [data-nt-menu="name"]   opens .tf-menu[data-menu="name"]
//   [data-nt-window-open="name"]         opens a window         [data-nt-window-close]  closes it
//   [data-cmd="id" data-arg="x"]         runs a registered command
//   [data-scope="tag:rag"]               sets the scope of the main list; [data-count="tag:rag"] gets the live count
//   [data-nt-list="main" data-scope data-row data-sort]   virtualized list; its .nt-listbox may hold [data-nt-filter],
//                                        [data-nt="list-title"], [data-nt="list-count"]. Options: data-row="note|shared|trash|result",
//                                        data-sort="modified|created|title|title-desc|relevance", data-pinned-first="false",
//                                        data-require-query (empty until something is typed)
//   [data-sort-set="title" data-list="main"]              sort of a named list (data-list defaults to "main")
//   [data-list-filter="tag:rag|folder:praca|flag:shared|flag:image|flag:project" data-list="search"]   toggle filter
//   [data-state="bold|italic|underline|strikeThrough|insertUnorderedList|insertOrderedList|mark|tasks"]   toolbar button state
//   .nt-toolbar [data-pri="more"]         group that lives only in the "więcej" popover; data-pri="2" / "1" join it on very
//                                        narrow work areas; [data-nt="block-label|size-label"]
//   .nt-browse                           the side pane that holds tree + list (both layouts); .nt-sec-act = section action
//   [data-tip-wide]                      multi-line tooltip
//   [data-nt-render="folders|tags|projects|move-folders"]  filled from NT_DATA
//   .nt-work > .nt-tabs[data-tabs="id,id" data-active="id"] > .nt-tabs-list     top bar with the tab strip (outside the panes)
//   [data-nt="title|author|presence|save|sharing|project|folder|tags|banner|body|source|words|readtime|version|index|focus-title|list-tags"]
//   [data-nt-view-set="visual|source|read"]                editor view switch
//   .nt-ctx [data-ctx-tab-set="links"] + [data-ctx-pane="links" data-nt-auto]   built-in panes: links, outline, graph, info
//   [data-nt-graphmap]                   2D map of the hand-written notes (graph pane without the WebGL engine)
//   [data-tip="Label" data-kbd="Mod+K"]  tooltip; [data-kbd] on a <kbd> is formatted for the platform
//   .nt-shell[data-projects="off"]        no Projekty addon; [data-projects-only] marks static markup that goes with it
//   .screen-header [data-view-set="desktop|phone"]         frame size switch
//   .nt-resize[data-resize="side|ctx|nav|tree"]             drag handles (double click resets, arrow keys nudge)
//   .screen-frame[data-view="phone"]                       fixed frame (gallery pages); the frame switch leaves it alone
(function () {
  'use strict';

  var D = window.NT_DATA;
  var doc = document;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var isMac = /Mac|iPhone|iPad/.test(navigator.platform || '');
  var query = new URLSearchParams(location.search);
  var SCREEN = (location.pathname.split('/').pop() || 'index').replace(/\.html$/, '');
  var MODES = ['notatki', 'szukaj', 'graf', 'udostepnione', 'kosz'];
  var HOME_ZONE = { notatki: 'side', szukaj: 'work', graf: 'work', udostepnione: 'side', kosz: 'side' };
  // Szukaj and Graf are tabs of their own in the tab strip; their ids never collide with note ids.
  var SPECIAL = { '@szukaj': { mode: 'szukaj', title: 'Szukaj', icon: 'search-text' }, '@graf': { mode: 'graf', title: 'Graf', icon: 'graph' } };
  var SAVE_BASE = 12 * 60 + 41;

  // ----- Small helpers -----
  function $(sel, root) { return (root || doc).querySelector(sel); }
  function $$(sel, root) { return Array.prototype.slice.call((root || doc).querySelectorAll(sel)); }
  function esc(s) { return String(s).replace(/[&<>"]/g, function (c) { return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]; }); }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  function icon(name, cls) { return '<svg class="icon' + (cls ? ' ' + cls : '') + '" aria-hidden="true"><use href="#i-' + name + '"/></svg>'; }
  var FOLD = { 'ą': 'a', 'ć': 'c', 'ę': 'e', 'ł': 'l', 'ń': 'n', 'ó': 'o', 'ś': 's', 'ź': 'z', 'ż': 'z' };
  // Lower-case and strip Polish diacritics one character at a time, so offsets stay aligned with the original.
  function fold(s) {
    s = String(s).toLowerCase();
    var out = '';
    for (var i = 0; i < s.length; i++) out += FOLD[s[i]] || s[i];
    return out;
  }
  function plural(n, one, few, many) {
    var m10 = n % 10, m100 = n % 100;
    if (n === 1) return one;
    return m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14) ? few : many;
  }
  function kbd(spec) {
    var parts = String(spec).split('+');
    if (isMac) return parts.map(function (p) { return { Mod: '⌘', Shift: '⇧', Alt: '⌥' }[p] || p; }).join('');
    return parts.map(function (p) { return p === 'Mod' ? 'Ctrl' : p; }).join('+');
  }
  function isSep(code) { return code === 32 || code === 45 || code === 58 || code === 40 || code === 47 || code === 46 || code === 35; }
  function clockAt(step) { var m = SAVE_BASE + step; return ('0' + Math.floor(m / 60) % 24).slice(-2) + ':' + ('0' + m % 60).slice(-2); }

  // The TentaFlow sidebar (expanded or icon strip) is a platform control, not a Notatki one: its state lives under a
  // platform-level key that every screen of the platform reads, outside the "nt." namespace of this application.
  var NAV_KEY = 'tentaflow.sidebar';
  var navStore = {
    get: function () { try { var v = localStorage.getItem(NAV_KEY); return v === 'collapsed' || v === 'expanded' ? v : null; } catch (e) { return null; } },
    set: function (value) { try { localStorage.setItem(NAV_KEY, value); } catch (e) { /* storage blocked */ } }
  };
  var store = {
    get: function (key, fallback) { try { var v = localStorage.getItem('nt.' + key); return v === null ? fallback : JSON.parse(v); } catch (e) { return fallback; } },
    set: function (key, value) { try { localStorage.setItem('nt.' + key, JSON.stringify(value)); } catch (e) { /* storage blocked */ } },
    clear: function () { try { Object.keys(localStorage).forEach(function (k) { if (k.indexOf('nt.') === 0 || k === NAV_KEY) localStorage.removeItem(k); }); } catch (e) { /* storage blocked */ } }
  };
  // ?reset=1 forgets the stored layout once; the parameter is dropped so a reload keeps what happens next
  if (query.has('reset')) {
    store.clear();
    query.delete('reset');
    try { history.replaceState(null, '', location.pathname.split('/').pop() + (query.toString() ? '?' + query.toString() : '') + location.hash); } catch (e) { /* history is unavailable for this origin */ }
  }

  var listeners = {};
  function emit(name, detail, shell) { (listeners[name] || []).slice().forEach(function (fn) { fn(detail, shell); }); }

  // ----- Matching and highlighting -----
  // Each query token must match: as a substring (preferred, word starts rank higher) or as a tight subsequence.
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
        // a loose subsequence is noise: it has to start a word and stay compact
        if (last - first > tok.length * 2 + 3 || !(first === 0 || isSep(text.charCodeAt(first - 1)))) return null;
        score += 20 + s;
      }
    }
    return { score: score - text.length * 0.2, pos: pos };
  }
  function markRuns(text, marks) {
    var out = '', on = false, buf = '';
    for (var i = 0; i < text.length; i++) {
      var m = !!marks[i];
      if (m !== on) { out += on ? '<mark>' + esc(buf) + '</mark>' : esc(buf); buf = ''; on = m; }
      buf += text[i];
    }
    return out + (on ? '<mark>' + esc(buf) + '</mark>' : esc(buf));
  }
  function highlight(text, positions) {
    if (!positions || !positions.length) return esc(text);
    var marks = new Uint8Array(text.length);
    positions.forEach(function (p) { if (p < text.length) marks[p] = 1; });
    return markRuns(text, marks);
  }
  function highlightTokens(text, tokens) {
    if (!tokens || !tokens.length) return esc(text);
    var f = fold(text), marks = new Uint8Array(text.length), any = false;
    tokens.forEach(function (t) {
      var i = 0;
      while ((i = f.indexOf(t, i)) >= 0) { for (var j = 0; j < t.length; j++) marks[i + j] = 1; i += t.length; any = true; }
    });
    return any ? markRuns(text, marks) : esc(text);
  }
  function titleFold(n) { return n._t || (n._t = fold(n.title)); }
  function hay(n) { return n._h || (n._h = fold(n.title + ' ' + n.excerpt + (n.tags.length ? ' #' + n.tags.join(' #') : ''))); }
  function invalidate(n) { n._t = null; n._h = null; }
  function titleOf(n) { return n.title || 'Bez tytułu'; }

  // ----- Virtualized list: only the rows inside the viewport (plus a small overscan) exist in the DOM -----
  function VList(viewport, opts) {
    var self = this;
    this.viewport = viewport; this.opts = opts; this.rows = new Map(); this.count = 0;
    this.sizer = doc.createElement('div');
    this.sizer.className = 'nt-vlist-sizer';
    viewport.appendChild(this.sizer);
    this.rowH = parseFloat(getComputedStyle(viewport).getPropertyValue('--nt-row')) || 74;
    viewport.addEventListener('scroll', function () { self.update(); }, { passive: true });
    if (window.ResizeObserver) new ResizeObserver(function () { self.update(); }).observe(viewport);
  }
  VList.prototype.refresh = function (count, keepScroll) {
    this.count = count;
    this.rows.forEach(function (el) { el.remove(); });
    this.rows.clear();
    this.sizer.style.height = count * this.rowH + 'px';
    if (!keepScroll) this.viewport.scrollTop = 0;
    this.update();
  };
  VList.prototype.update = function () {
    var h = this.viewport.clientHeight;
    if (!h) return;
    var top = this.viewport.scrollTop, rh = this.rowH, self = this;
    var first = Math.max(0, Math.floor(top / rh) - 5), last = Math.min(this.count - 1, Math.ceil((top + h) / rh) + 5);
    this.rows.forEach(function (el, i) { if (i < first || i > last) { el.remove(); self.rows.delete(i); } });
    for (var i = first; i <= last; i++) {
      if (this.rows.has(i)) continue;
      var el = this.opts.render(i);
      el.style.top = i * rh + 'px';
      this.sizer.appendChild(el);
      this.rows.set(i, el);
    }
  };
  VList.prototype.redraw = function () {
    this.rows.forEach(function (el) { el.remove(); });
    this.rows.clear();
    this.update();
  };
  VList.prototype.reveal = function (i) {
    var top = i * this.rowH, v = this.viewport;
    if (top < v.scrollTop) v.scrollTop = top;
    else if (top + this.rowH > v.scrollTop + v.clientHeight) v.scrollTop = top + this.rowH - v.clientHeight;
    this.update();
  };

  // ----- Row renderers (NT.registerRow adds more) -----
  function marksHtml(n, ctx) {
    var noProjects = !!(ctx && ctx.shell && ctx.shell.projectsOff());
    var out = '';
    if (n.pinned) out += '<svg class="icon is-pin" data-tip="Przypięta"><use href="#i-pin"/></svg>';
    if (n.sharedWithMe) out += '<svg class="icon is-shared" data-tip="Udostępnia: ' + esc(personOf(n.author).name) + '"><use href="#i-users"/></svg>';
    else if (n.shared && n.shared.length) {
      var names = recipients(n).filter(function (r) { return !(noProjects && r.kind === 'project'); }).map(function (r) { return r.name; });
      if (names.length) out += '<svg class="icon is-shared" data-tip="Udostępniona: ' + esc(names.join(', ')) + '"><use href="#i-users"/></svg>';
    }
    var p = !noProjects && n.project && D.project(n.project);
    if (p) out += '<span class="nt-kdot" data-kind="project" data-tip="' + esc(p.code + ' · ' + p.name) + '"></span>';
    return out;
  }
  // A note registered by a screen may name a person, a group or a project this data set does not know; such entries are skipped.
  function personOf(id) { return D.person(id) || { id: id, name: String(id || 'Nieznana osoba'), first: String(id || ''), initials: String(id || '?').slice(0, 2).toUpperCase(), tone: 'person' }; }
  function recipients(n) {
    var out = [];
    (n.shared || []).forEach(function (s) {
      if (s.kind === 'group') { var g = D.group(s.id); if (g) out.push({ kind: 'group', id: s.id, name: g.name, initials: g.name.split(' ').map(function (w) { return w[0]; }).join('').slice(0, 2), role: s.role, members: g.members }); }
      else if (s.kind === 'project') { var p = D.project(s.id); if (p) out.push({ kind: 'project', id: s.id, name: 'Projekt ' + p.code, initials: p.code.replace(/\D/g, ''), role: s.role }); }
      else { var u = D.person(s.id); if (u) out.push({ kind: 'person', id: s.id, name: u.name, initials: u.initials, tone: u.tone, role: s.role }); }
    });
    return out;
  }
  function avatar(p, cls) { return '<span class="nt-av' + (cls ? ' ' + cls : '') + '" data-tone="' + p.tone + '" data-tip="' + esc(p.name) + '">' + p.initials + '</span>'; }
  function rowTop(n, ctx, date) {
    return '<div class="nt-row-top"><span class="nt-row-title">' + highlightTokens(titleOf(n), ctx.tokens) + '</span><span class="nt-row-marks">' + marksHtml(n, ctx) + '</span><span class="nt-row-date">' + date + '</span></div>';
  }
  var ROWS = {
    note: { render: function (n, ctx) { return rowTop(n, ctx, D.fmtDate(n.modified)) + '<div class="nt-row-ex">' + highlightTokens(n.excerpt || 'Pusta notatka', ctx.tokens) + '</div>'; } },
    shared: { render: function (n, ctx) {
      var p = personOf(n.author), sw = n.sharedWithMe || { role: 'read', at: n.modified.slice(0, 10) };
      return rowTop(n, ctx, sw.at) + '<div class="nt-row-ex is-one">' + highlightTokens(n.excerpt, ctx.tokens) + '</div>' +
        '<div class="nt-row-by">' + avatar(p) + '<span>' + esc(p.name) + '</span><span class="chip role' + (sw.role === 'edit' ? ' success' : '') + '">' + (sw.role === 'edit' ? 'Edycja' : 'Odczyt') + '</span></div>';
    } },
    trash: { render: function (n, ctx) {
      return rowTop(n, ctx, 'usunięto ' + n.trashed) + '<div class="nt-row-ex">' + highlightTokens(n.excerpt, ctx.tokens) + '</div>' +
        '<div class="nt-row-acts"><button class="nt-icon-btn" type="button" data-row-act="restore" data-tip="Przywróć" aria-label="Przywróć">' + icon('restore') + '</button>' +
        '<button class="nt-icon-btn" type="button" data-row-act="purge" data-tip="Usuń trwale" aria-label="Usuń trwale">' + icon('trash') + '</button></div>';
    } },
    result: { render: function (n, ctx) {
      return rowTop(n, ctx, D.fmtDate(n.modified)) + '<div class="nt-row-ex">' + highlightTokens(n.excerpt, ctx.tokens) + '</div>' +
        '<div class="nt-row-meta">' + icon('folder') + '<span>' + esc(D.folderPath(n.folder).join(' / ')) + '</span>' + n.tags.map(function (t) { return '<span class="nt-tag">#' + esc(t) + '</span>'; }).join('') + '</div>';
    } }
  };

  // ----- Markdown source of a prose element -----
  function toMarkdown(root) {
    function inline(node) {
      var out = '';
      node.childNodes.forEach(function (c) {
        if (c.nodeType === 3) { out += c.nodeValue.replace(/\s+/g, ' '); return; }
        if (c.nodeType !== 1) return;
        var tag = c.tagName;
        if (tag === 'BR') { out += '\n'; return; }
        if (tag === 'UL' || tag === 'OL') return;
        var inner = inline(c);
        if (tag === 'STRONG' || tag === 'B') out += '**' + inner + '**';
        else if (tag === 'EM' || tag === 'I') out += '*' + inner + '*';
        else if (tag === 'S' || tag === 'STRIKE' || tag === 'DEL') out += '~~' + inner + '~~';
        else if (tag === 'U') out += '<u>' + inner + '</u>';
        else if (tag === 'MARK') out += '==' + inner + '==';
        else if (tag === 'CODE') out += '`' + c.textContent + '`';
        else if (tag === 'A' && c.classList.contains('nt-wikilink')) {
          var n = D.note(c.getAttribute('data-note')), title = n ? n.title : inner;
          out += '[[' + title + (inner !== title ? '|' + inner : '') + ']]';
        } else if (tag === 'A') out += '[' + inner + '](' + (c.getAttribute('href') || '') + ')';
        else if (c.hasAttribute('data-size')) out += '[' + inner + ']{size=' + c.getAttribute('data-size') + '}';
        else if (c.hasAttribute('data-color')) out += '[' + inner + ']{color=' + c.getAttribute('data-color') + '}';
        else out += inner;
      });
      return out;
    }
    function list(el, depth) {
      var out = '', ordered = el.tagName === 'OL', tasks = el.classList.contains('nt-tasks'), i = 0;
      Array.prototype.forEach.call(el.children, function (li) {
        if (li.tagName !== 'LI') return;
        i++;
        out += new Array(depth * 2 + 1).join(' ') + (ordered ? i + '. ' : '- ') + (tasks ? (li.getAttribute('data-checked') === 'true' ? '[x] ' : '[ ] ') : '') + inline(li).trim() + '\n';
        Array.prototype.forEach.call(li.children, function (ch) { if (ch.tagName === 'UL' || ch.tagName === 'OL') out += list(ch, depth + 1); });
      });
      return out.replace(/\n$/, '');
    }
    function tableMd(t) {
      var lines = [];
      Array.prototype.forEach.call(t.rows, function (r, i) {
        var cells = Array.prototype.map.call(r.cells, function (c) { return inline(c).trim().replace(/\|/g, '\\|'); });
        lines.push('| ' + cells.join(' | ') + ' |');
        if (i === 0) lines.push('| ' + cells.map(function () { return '---'; }).join(' | ') + ' |');
      });
      return lines.join('\n');
    }
    function block(el) {
      var tag = el.tagName;
      if (/^H[1-6]$/.test(tag)) return new Array(+tag[1] + 1).join('#') + ' ' + inline(el).trim();
      if (tag === 'UL' || tag === 'OL') return list(el, 0);
      if (tag === 'TABLE') return tableMd(el);
      if (tag === 'HR') return '---';
      if (tag === 'PRE') return '```' + (el.getAttribute('data-lang') || '') + '\n' + el.textContent.replace(/\n$/, '') + '\n```';
      if (tag === 'BLOCKQUOTE') {
        return Array.prototype.map.call(el.children.length ? el.children : [el], function (c) { return '> ' + (c.tagName === 'CITE' ? '*' + inline(c).trim() + '*' : inline(c).trim()); }).join('\n');
      }
      if (tag === 'FIGURE') {
        var cap = $('figcaption', el);
        return '![' + (cap ? cap.textContent.trim() : 'obraz') + '](att:' + (el.getAttribute('data-att') || 'rysunek') + '){width=640}';
      }
      if (el.classList.contains('nt-callout')) {
        var title = $('.nt-callout-title', el), body = $('p', el);
        return '> [!' + (el.getAttribute('data-kind') || 'info') + '] ' + (title ? title.textContent.trim() : '') + (body ? '\n> ' + inline(body).trim() : '');
      }
      if (el.classList.contains('nt-table-wrap')) { var t = $('table', el); return t ? tableMd(t) : ''; }
      return inline(el).trim();
    }
    var parts = [];
    root.childNodes.forEach(function (c) {
      var text = c.nodeType === 3 ? c.nodeValue.trim() : c.nodeType === 1 ? block(c) : '';
      if (text) parts.push(text);
    });
    return parts.join('\n\n');
  }
  function sourceHtml(md) {
    return md.split('\n').map(function (line) {
      var h = esc(line);
      if (/^#{1,6} /.test(line)) return '<span class="md-h">' + h + '</span>';
      h = h.replace(/^(\s*)(- \[[ x]\]|- |\d+\. |&gt; ?|\|)/, '$1<span class="md-m">$2</span>');
      h = h.replace(/\[\[[^\]]+\]\]/g, function (m) { return '<span class="md-l">' + m + '</span>'; });
      h = h.replace(/(^|[\s(>])(@[A-ZĄĆĘŁŃÓŚŹŻ][\wąćęłńóśźż]+(?: [A-ZĄĆĘŁŃÓŚŹŻ][\wąćęłńóśźż]+)?)/g, '$1<span class="md-p">$2</span>');
      h = h.replace(/(^|[\s(>])(#[a-ząćęłńóśźż][\wąćęłńóśźż-]*)/g, '$1<span class="md-t">$2</span>');
      return h;
    }).join('\n');
  }
  function renderNote(el, id) {
    el.classList.add('nt-prose');
    el.innerHTML = D.contentOf(id);
    decorateLinks(el);
  }
  function decorateLinks(el) {
    $$('.nt-wikilink', el).forEach(function (a) { var n = D.note(a.getAttribute('data-note')); a.classList.toggle('is-missing', !n || !!n.trashed); });
  }
  function snippetAt(text, start, end, cls) {
    var from = Math.max(0, start - 70), to = Math.min(text.length, end + 80);
    if (from > 0) { var sp = text.indexOf(' ', from); if (sp > 0 && sp < start) from = sp + 1; }
    if (to < text.length) { var sp2 = text.lastIndexOf(' ', to); if (sp2 > end) to = sp2; }
    return (from > 0 ? '… ' : '') + esc(text.slice(from, start)) + '<mark' + (cls ? ' class="' + cls + '"' : '') + '>' + esc(text.slice(start, end)) + '</mark>' + esc(text.slice(end, to)) + (to < text.length ? ' …' : '');
  }
  function textNodes(root, skip) {
    var out = [], w = doc.createTreeWalker(root, NodeFilter.SHOW_TEXT, null), n;
    while ((n = w.nextNode())) { if (!skip || !n.parentNode.closest(skip)) out.push(n); }
    return out;
  }

  // ----- Placement of a floating element inside a layer: below (default), above or to the right of an anchor rect,
  //       flipped when it would leave the layer and always clamped to it -----
  function placeIn(layer, el, a, o) {
    o = o || {};
    var L = layer.getBoundingClientRect(), w = el.offsetWidth, h = el.offsetHeight, gap = o.gap === undefined ? 6 : o.gap, pos = o.side || 'bottom', x, y;
    var top = Math.max(L.top + 8, o.minTop === undefined ? -Infinity : o.minTop);
    if (pos === 'right' && a.right + gap + w > L.right - 8) pos = 'bottom';
    if (pos === 'right') { x = a.right + gap; y = a.top + a.height / 2 - h / 2; }
    else {
      x = o.align === 'center' ? a.left + a.width / 2 - w / 2 : o.align === 'end' ? a.right - w : a.left;
      y = pos === 'top' ? a.top - gap - h : a.bottom + gap;
      if (pos === 'bottom' && y + h > L.bottom - 8 && a.top - gap - h >= top) y = a.top - gap - h;
      if (pos === 'top' && y < top) y = a.bottom + gap;
    }
    el.style.left = Math.round(clamp(x, L.left + 8, Math.max(L.left + 8, L.right - 8 - w)) - L.left) + 'px';
    el.style.top = Math.round(clamp(y, top, Math.max(top, L.bottom - 8 - h)) - L.top) + 'px';
  }

  // ----- Commands: one registry feeds [data-cmd] buttons, menus and the palette -----
  var commands = {}, commandOrder = [];
  function registerCommand(id, def) { if (!commands[id]) commandOrder.push(id); def.id = id; commands[id] = def; }
  function run(id, arg, ev, shell) {
    var c = commands[id], S = shell || NT.active;
    if (!c || !S) return false;
    if (c.href) { location.href = c.href + (S.frame && S.frame.classList.contains('phone') ? '?view=phone' : ''); return true; }
    c.run(S, arg, ev);
    return true;
  }

  // =============================================================================
  // Shell controller
  // =============================================================================
  function createShell(root, index) {
    var app = root.closest('.app') || root.parentNode;
    var frame = root.closest('.screen-frame');
    var S = { root: root, app: app, frame: frame, tabs: [], active: null, dirty: {}, scrolls: {}, lists: [], listByName: {}, bp: 'wide', offline: false };
    var KEY = 'ui.' + SCREEN + (index ? '.' + index : '');
    var saved = store.get(KEY, {});
    function persist(patch) { for (var k in patch) saved[k] = patch[k]; store.set(KEY, saved); }

    var side = $('.nt-side', root), work = $('.nt-work', root), ctx = $('.nt-ctx', root);
    var editor = $('.nt-editor', root), docEl = $('.nt-doc', root);
    var body = $('[data-nt="body"]', root), titleEl = $('[data-nt="title"]', root), sourceEl = $('[data-nt="source"]', root);
    function hooks(name) { return $$('[data-nt="' + name + '"]', root); }

    var layer = doc.createElement('div');
    layer.className = 'nt-layer';
    app.appendChild(layer);
    if (!$(':scope > .nt-scrim', root)) { var sc = doc.createElement('div'); sc.className = 'nt-scrim'; root.appendChild(sc); }
    S.layer = layer;

    function place(el, a, o) { placeIn(layer, el, a, o); }

    // ----- Tooltip -----
    var tipEl = null, tipFor = null, tipHiddenAt = 0, tipMuted = null;
    function navCollapsed() { return app.getAttribute('data-nt-nav') === 'collapsed' && S.frameW >= 1023; }
    function showTip(target) {
      hideTip();
      var text = target.getAttribute('data-tip'), k = target.getAttribute('data-kbd'), inNav = !!target.closest('.sidebar');
      // the labels of the platform sidebar are tooltips only while it is an icon strip
      if (!text || (inNav && target.classList.contains('nav-item') && !navCollapsed())) return;
      tipEl = doc.createElement('div');
      tipEl.className = 'nt-tip' + (performance.now() - tipHiddenAt < 400 ? ' is-instant' : '') + (target.hasAttribute('data-tip-wide') ? ' is-wide' : '');
      tipEl.setAttribute('role', 'tooltip');
      tipEl.innerHTML = '<span>' + esc(text) + '</span>' + (k ? '<kbd>' + esc(kbd(k)) + '</kbd>' : '');
      layer.appendChild(tipEl);
      place(tipEl, target.getBoundingClientRect(), { side: target.getAttribute('data-tip-pos') || (inNav && navCollapsed() ? 'right' : 'bottom'), align: 'center', gap: 7 });
      tipFor = target;
    }
    function hideTip() { if (tipEl) { tipEl.remove(); tipEl = null; tipFor = null; tipHiddenAt = performance.now(); } }

    // ----- Layout: breakpoints, panels, platform sidebar, side-panel layout, focus, zones -----
    var pref = { side: saved.side || root.getAttribute('data-side') || 'open', ctx: saved.ctx || root.getAttribute('data-ctx') || 'open' };
    var layoutPref = store.get('sideLayout', null) || root.getAttribute('data-side-layout') || 'stacked';
    var widths = store.get('widths', {});
    var DEFAULTS = { side: 288, ctx: 312, tree: 220, list: 300 }, LIMITS = { side: [220, 460], ctx: [260, 520], tree: [160, 340], list: [240, 460] };
    var MIN_WORK = 360, MIN_WORK_COLUMNS = 520;
    S.frameW = frame ? frame.getBoundingClientRect().width : 1440;
    if (!root.getAttribute('data-mode')) root.setAttribute('data-mode', 'notatki');
    // the platform sidebar is one preference for the whole set, not a per-screen state
    app.setAttribute('data-nt-nav', navStore.get() || app.getAttribute('data-nt-nav') || 'expanded');
    function bpOf(w) { return w < 720 ? 'phone' : w < 860 ? 'narrow' : w < 1320 ? 'mid' : 'wide'; }
    function applyBp(bp) {
      S.bp = bp;
      root.setAttribute('data-bp', bp);
      if (bp === 'wide') { root.setAttribute('data-side', pref.side); root.setAttribute('data-ctx', pref.ctx); }
      else if (bp === 'mid') { root.setAttribute('data-side', pref.side); root.setAttribute('data-ctx', 'closed'); }
      else if (bp === 'narrow') { root.setAttribute('data-side', 'closed'); root.setAttribute('data-ctx', 'closed'); }
      else if (!root.getAttribute('data-zone')) root.setAttribute('data-zone', 'work');
      if (bp !== 'phone') app.classList.remove('nav-open');
      fitLayout();
      syncToggles();
    }
    function ctxRoom() { return S.bp === 'wide' && root.getAttribute('data-ctx') === 'open' && ctx ? (widths.ctx || DEFAULTS.ctx) : 0; }
    function columnsWidth() { return (widths.tree || DEFAULTS.tree) + (widths.list || DEFAULTS.list); }
    // "Lista obok drzewka" needs room: when the editor would drop under 520 px the panel falls back to the stacked layout
    function fitLayout() {
      var layout = layoutPref === 'columns' && (S.bp === 'wide' || S.bp === 'mid') && root.clientWidth - columnsWidth() - ctxRoom() >= MIN_WORK_COLUMNS ? 'columns' : 'stacked';
      if (root.getAttribute('data-side-layout') !== layout) root.setAttribute('data-side-layout', layout);
      return layout;
    }
    function syncToggles() {
      var st = { side: root.getAttribute('data-side') === 'open', ctx: root.getAttribute('data-ctx') === 'open', focus: root.getAttribute('data-focus') === 'on', nav: app.getAttribute('data-nt-nav') !== 'collapsed' };
      if (S.bp === 'phone') { st.side = root.getAttribute('data-zone') === 'side'; st.ctx = root.getAttribute('data-zone') === 'ctx'; }
      $$('[data-nt-toggle]', app).forEach(function (b) {
        var which = b.getAttribute('data-nt-toggle');
        b.setAttribute('aria-pressed', st[which] ? 'true' : 'false');
        if (which !== 'nav') return;
        b.setAttribute('data-tip', st.nav ? 'Zwiń pasek TentaFlow' : 'Rozwiń pasek TentaFlow');
        b.setAttribute('aria-label', b.getAttribute('data-tip'));
        var use = $('use', b);
        if (use) use.setAttribute('href', st.nav ? '#i-nav-close' : '#i-nav-open');
      });
      $$('[data-cmd="side.layout"]', root).forEach(function (b) {
        var columns = layoutPref === 'columns', use = $('use', b);
        b.setAttribute('data-tip', columns ? 'Lista pod drzewkiem' : 'Lista obok drzewka');
        b.setAttribute('aria-label', b.getAttribute('data-tip'));
        b.setAttribute('aria-pressed', columns ? 'true' : 'false');
        if (use) use.setAttribute('href', columns ? '#i-layout-rows' : '#i-layout-columns');
      });
      // on phones the side zone of Szukaj and Graf is their filter sheet, not a list to go back to
      var sheet = root.getAttribute('data-mode') === 'graf' || root.getAttribute('data-mode') === 'szukaj';
      $$('.nt-tabs [data-nt-zone="side"]', root).forEach(function (b) {
        var use = $('use', b);
        b.setAttribute('aria-label', sheet ? 'Filtry' : 'Wróć do listy');
        if (use) use.setAttribute('href', sheet ? '#i-filter' : '#i-arrow-l');
      });
      app.setAttribute('data-nt-focus', st.focus ? 'on' : 'off');
      app.setAttribute('data-nt-mode', root.getAttribute('data-mode'));
    }
    function afterLayout() { fitLayout(); syncToggles(); syncFades(); fitMeta(); renderCtx(); S.lists.forEach(function (l) { if (l.stale) l.compute(); else l.v.update(); }); emit('layout', { side: root.getAttribute('data-side'), ctx: root.getAttribute('data-ctx'), bp: S.bp, sideLayout: root.getAttribute('data-side-layout'), nav: app.getAttribute('data-nt-nav') }, S); }
    // Scrolling zones fade at the bottom while there is more below (see .nt-nav[data-more] in notatki.css).
    var fadeZones = $$('.nt-nav, .nt-side-scroll', root);
    function syncFades() { fadeZones.forEach(function (el) { el.setAttribute('data-more', el.scrollTop + el.clientHeight < el.scrollHeight - 3 ? 'true' : 'false'); }); }
    fadeZones.forEach(function (el) {
      el.addEventListener('scroll', syncFades, { passive: true });
      if (window.ResizeObserver) new ResizeObserver(syncFades).observe(el);
    });
    S.toggleSide = function (force) {
      if (S.bp === 'phone') { S.setZone(force === false || (force === undefined && root.getAttribute('data-zone') === 'side') ? 'work' : 'side'); return; }
      var open = force === undefined ? root.getAttribute('data-side') !== 'open' : !!force;
      if (open && root.getAttribute('data-focus') === 'on') root.setAttribute('data-focus', 'off');
      root.setAttribute('data-side', open ? 'open' : 'closed');
      if (S.bp === 'narrow' && open) root.setAttribute('data-ctx', 'closed');
      if (S.bp === 'wide' || S.bp === 'mid') { pref.side = open ? 'open' : 'closed'; persist({ side: pref.side }); }
      afterLayout();
    };
    S.toggleCtx = function (force) {
      if (!ctx) return;
      if (S.bp === 'phone') { S.setZone(force === false || (force === undefined && root.getAttribute('data-zone') === 'ctx') ? 'work' : 'ctx'); return; }
      var open = force === undefined ? root.getAttribute('data-ctx') !== 'open' : !!force;
      if (open && root.getAttribute('data-focus') === 'on') root.setAttribute('data-focus', 'off');
      root.setAttribute('data-ctx', open ? 'open' : 'closed');
      if (S.bp === 'narrow' && open) root.setAttribute('data-side', 'closed');
      if (S.bp === 'wide') { pref.ctx = open ? 'open' : 'closed'; persist({ ctx: pref.ctx }); }
      afterLayout();
    };
    // force: true = expanded, false = icon strip. Stored under the platform-level key (NAV_KEY), shared by every screen.
    S.toggleNav = function (force) {
      var expanded = force === undefined ? app.getAttribute('data-nt-nav') === 'collapsed' : !!force;
      app.setAttribute('data-nt-nav', expanded ? 'expanded' : 'collapsed');
      navStore.set(expanded ? 'expanded' : 'collapsed');
      hideTip();
      afterLayout();
    };
    // layout: 'stacked' (list under the tree) | 'columns' (list beside the tree). One preference for every screen.
    S.setSideLayout = function (layout) {
      layoutPref = layout === 'columns' ? 'columns' : 'stacked';
      store.set('sideLayout', layoutPref);
      afterLayout();
      return root.getAttribute('data-side-layout');
    };
    S.sideLayout = function () { return layoutPref; };
    S.setFocus = function (on) {
      on = on === undefined ? root.getAttribute('data-focus') !== 'on' : !!on;
      if (S.bp === 'phone') on = false;
      if (on && SPECIAL[S.tab]) S.setMode('notatki');
      root.setAttribute('data-focus', on ? 'on' : 'off');
      afterLayout();
      if (on && body && body.isContentEditable) body.focus();
    };
    S.setZone = function (zone) {
      root.setAttribute('data-zone', zone);
      afterLayout();
    };
    // The mode attribute and its side effects; tabs are kept in step by setMode and by the tab functions.
    function applyMode(mode) {
      var changed = root.getAttribute('data-mode') !== mode;
      root.setAttribute('data-mode', mode);
      if (S.bp === 'phone') root.setAttribute('data-zone', HOME_ZONE[mode]);
      if (S.bp === 'narrow' && HOME_ZONE[mode] === 'side' && changed) root.setAttribute('data-side', 'open');
      if (root.getAttribute('data-focus') === 'on') root.setAttribute('data-focus', 'off');
      afterLayout();
      if (mode === 'graf') ensureMap();
      if (mode === 'szukaj' && changed && S.bp !== 'phone') { var si = $('[data-pane~="szukaj"] [data-nt-filter]', work || root); if (si) si.focus(); }
      if (changed) emit('mode', mode, S);
    }
    // Szukaj and Graf live in the tab strip as special tabs (at most one of each); every other mode shows the open note.
    S.setMode = function (mode) {
      if (MODES.indexOf(mode) < 0) return;
      var special = '@' + mode;
      if (SPECIAL[special]) {
        // going to the Szukaj or Graf tab is leaving the note's tab: its editing session ends there
        if (S.active && !SPECIAL[S.tab]) { if (S.dirty[S.active]) commit(); endSession(S.active); }
        if (S.tabs.indexOf(special) < 0) S.tabs.push(special);
        S.tab = special;
      }
      else if (SPECIAL[S.tab] || !S.tab) S.tab = S.active && S.tabs.indexOf(S.active) >= 0 ? S.active : null;
      renderTabs();
      persistTabs();
      applyMode(mode);
    };

    // ----- Drag-resize; every width is shared by all screens, collapse state is per screen -----
    function setVar(el, name, value) { if (!el) return; if (value) el.style.setProperty(name, value + 'px'); else el.style.removeProperty(name); }
    function applyWidths() {
      setVar(root, '--nt-side', widths.side); setVar(root, '--nt-ctx', widths.ctx);
      setVar(root, '--nt-tree', widths.tree); setVar(root, '--nt-list', widths.list);
      setVar(side, '--nt-nav-h', widths.nav);
    }
    function span(kind, value, room) { return Math.round(clamp(value, LIMITS[kind][0], Math.max(LIMITS[kind][0], Math.min(LIMITS[kind][1], room)))); }
    function resizeTo(kind, value) {
      var columns = root.getAttribute('data-side-layout') === 'columns';
      if (kind === 'nav') {
        var pane = $('.nt-nav', side), host = pane && pane.parentNode;
        if (!host) return;
        widths.nav = Math.round(clamp(value, 84, host.clientHeight - 230));
      } else if (kind === 'tree') {
        widths.tree = span('tree', value, root.clientWidth - ctxRoom() - MIN_WORK_COLUMNS - (widths.list || DEFAULTS.list));
      } else if (kind === 'side' && columns) {
        // in the two-column layout the outer edge of the panel sizes the list column
        var tree = widths.tree || DEFAULTS.tree;
        widths.list = span('list', value - tree, root.clientWidth - ctxRoom() - MIN_WORK_COLUMNS - tree);
      } else if (kind === 'side') {
        widths.side = span('side', value, root.clientWidth - ctxRoom() - MIN_WORK);
      } else {
        var sideW = root.getAttribute('data-side') === 'open' && side && S.bp === 'wide' ? side.offsetWidth : 0;
        widths.ctx = span('ctx', value, root.clientWidth - sideW - (columns ? MIN_WORK_COLUMNS : MIN_WORK));
      }
      applyWidths();
      syncFades();
      S.lists.forEach(function (l) { l.v.update(); });
    }
    $$('.nt-resize', root).forEach(function (h) {
      var kind = h.getAttribute('data-resize');
      h.setAttribute('role', 'separator');
      h.setAttribute('tabindex', '0');
      h.setAttribute('aria-orientation', kind === 'nav' ? 'horizontal' : 'vertical');
      h.setAttribute('aria-label', { side: 'Szerokość panelu bocznego', ctx: 'Szerokość panelu kontekstu', nav: 'Podział drzewka i listy', tree: 'Szerokość drzewka' }[kind]);
      function valueAt(e) {
        if (kind === 'side' || kind === 'tree') return e.clientX - side.getBoundingClientRect().left;
        if (kind === 'ctx') return ctx.getBoundingClientRect().right - e.clientX;
        return e.clientY - $('.nt-nav', side).getBoundingClientRect().top;
      }
      function current() {
        if (kind === 'nav') return $('.nt-nav', side).offsetHeight;
        if (kind === 'tree') return $('.nt-nav', side).offsetWidth;
        return (kind === 'side' ? side : ctx).offsetWidth;
      }
      h.addEventListener('pointerdown', function (e) {
        if (e.button !== 0) return;
        e.preventDefault();
        h.setPointerCapture(e.pointerId);
        h.classList.add('is-active');
        root.classList.add('is-resizing');
        root.setAttribute('data-drag', kind);
        function move(ev) { resizeTo(kind, valueAt(ev)); }
        function up() {
          h.classList.remove('is-active'); root.classList.remove('is-resizing'); root.removeAttribute('data-drag');
          h.removeEventListener('pointermove', move); h.removeEventListener('pointerup', up); h.removeEventListener('pointercancel', up);
          store.set('widths', widths);
          afterLayout();
        }
        h.addEventListener('pointermove', move); h.addEventListener('pointerup', up); h.addEventListener('pointercancel', up);
      });
      h.addEventListener('dblclick', function () {
        delete widths[kind === 'side' && root.getAttribute('data-side-layout') === 'columns' ? 'list' : kind];
        applyWidths();
        store.set('widths', widths);
        afterLayout();
      });
      h.addEventListener('keydown', function (e) {
        var step = { ArrowLeft: -16, ArrowRight: 16, ArrowUp: -16, ArrowDown: 16 }[e.key];
        if (!step) return;
        e.preventDefault();
        resizeTo(kind, current() + (kind === 'ctx' ? -step : step));
        store.set('widths', widths);
        afterLayout();
      });
    });

    // ----- Toasts -----
    var toastHost = null;
    S.toast = function (message, o) {
      o = o || {};
      if (!toastHost) { toastHost = doc.createElement('div'); toastHost.className = 'nt-toasts'; toastHost.setAttribute('role', 'status'); toastHost.setAttribute('aria-live', 'polite'); layer.appendChild(toastHost); }
      var el = doc.createElement('div'), timer = 0;
      el.className = 'nt-toast';
      if (o.tone) el.setAttribute('data-tone', o.tone);
      el.innerHTML = icon(o.icon || (o.tone === 'warn' || o.tone === 'danger' ? 'alert' : 'check-circle')) + '<span class="nt-toast-msg">' + esc(message) + '</span>' +
        (o.undo ? '<button class="nt-toast-undo" type="button">Cofnij</button>' : '') +
        '<button class="nt-icon-btn" type="button" aria-label="Zamknij">' + icon('x') + '</button>';
      function close() {
        clearTimeout(timer);
        if (reduce) { el.remove(); return; }
        el.classList.add('is-out');
        el.addEventListener('animationend', function () { el.remove(); }, { once: true });
      }
      el.addEventListener('click', function (e) {
        if (e.target.closest('.nt-toast-undo')) { o.undo(); close(); } else if (e.target.closest('.nt-icon-btn')) close();
      });
      toastHost.appendChild(el);
      while (toastHost.children.length > 3) toastHost.firstChild.remove();
      timer = setTimeout(close, o.duration || (o.undo ? 8000 : 4200));
      return { close: close };
    };

    // ----- Menus: a .tf-menu is moved into the floating layer and placed under its anchor -----
    var menu = null;
    S.closeMenu = function (refocus) {
      if (!menu) return false;
      var m = menu;
      menu = null;
      if (m.transient) m.el.remove(); else { m.el.hidden = true; }
      if (m.anchor) { m.anchor.setAttribute('aria-expanded', 'false'); if (refocus) m.anchor.focus(); }
      return true;
    };
    function showMenu(el, anchor, o) {
      o = o || {};
      S.closeMenu();
      hideTip();
      layer.appendChild(el);
      el.hidden = false;
      el.setAttribute('role', 'menu');
      syncMenu(el);
      place(el, anchor.getBoundingClientRect(), { align: o.align || 'start', gap: 4 });
      anchor.setAttribute('aria-expanded', 'true');
      menu = { el: el, anchor: anchor, transient: !!o.transient };
      if (o.focus) { var first = $('button, a', el); if (first) first.focus(); }
    }
    S.openMenu = function (name, anchor, o) {
      var el = $('.tf-menu[data-menu="' + name + '"]', app);
      if (!el || !anchor) return;
      showMenu(el, anchor, o);
    };
    function syncMenu(el) {
      var n = S.active && D.note(S.active), main = S.listByName.main;
      $$('[data-sort-set]', el).forEach(function (b) { var l = S.listByName[b.getAttribute('data-list') || 'main']; b.setAttribute('aria-checked', l && l.sort === b.getAttribute('data-sort-set') ? 'true' : 'false'); });
      $$('[data-cmd="list.pinnedFirst"]', el).forEach(function (b) { b.setAttribute('aria-checked', main && main.pinnedFirst ? 'true' : 'false'); });
      $$('[data-cmd="note.pin"] [data-label]', el).forEach(function (s) { s.textContent = n && n.pinned ? 'Odepnij' : 'Przypnij'; });
      $$('[data-cmd="note.move"]', el).forEach(function (b) { b.setAttribute('aria-checked', n && n.folder === b.getAttribute('data-arg') ? 'true' : 'false'); });
      $$('[data-cmd="fmt.block"]', el).forEach(function (b) { b.setAttribute('aria-checked', b.getAttribute('data-arg') === currentBlock() ? 'true' : 'false'); });
      $$('[data-cmd="fmt.size"]', el).forEach(function (b) { b.setAttribute('aria-checked', b.getAttribute('data-arg') === currentSize() ? 'true' : 'false'); });
    }
    // The "more" popover shows whatever the row is hiding right now: whole groups and single low-priority buttons.
    function openOverflow(btn) {
      var tb = btn.closest('.nt-toolbar'), pop = doc.createElement('div');
      pop.className = 'nt-tb-pop';
      $$('.nt-tb-group', tb).forEach(function (g) {
        if (getComputedStyle(g).display === 'none') { var whole = g.cloneNode(true); whole.removeAttribute('data-pri'); pop.appendChild(whole); return; }
        var hidden = $$(':scope > [data-pri]', g).filter(function (b) { return getComputedStyle(b).display === 'none'; });
        if (!hidden.length) return;
        var row = doc.createElement('div');
        row.className = 'nt-tb-group';
        hidden.forEach(function (b) { row.appendChild(b.cloneNode(true)); });
        pop.appendChild(row);
      });
      if (!pop.children.length) return;
      // in the popover every tool is a labelled row; the label is the accessible name the icon button already carries
      $$('.nt-tb-btn', pop).forEach(function (b) {
        b.removeAttribute('data-tip'); b.removeAttribute('data-pri');
        if (!b.textContent.trim() && b.getAttribute('aria-label')) { var label = doc.createElement('span'); label.textContent = b.getAttribute('aria-label'); b.appendChild(label); }
      });
      showMenu(pop, btn, { align: 'end', transient: true });
      syncToolbar();
    }

    // ----- Windows -----
    var win = null;
    S.openWindow = function (name) {
      var el = $('.window-backdrop[data-window="' + name + '"]', app);
      if (!el) return;
      S.closeWindow();
      win = { el: el, restore: doc.activeElement };
      el.hidden = false;
      // a field asking for focus wins over the primary action, the close button is the last resort
      var f = $('[autofocus]', el) || $('.window-foot .btn-primary', el) || $('.window-close', el);
      if (f) f.focus({ preventScroll: true });
    };
    S.closeWindow = function () {
      if (!win) return false;
      var w = win;
      win = null;
      if (w.transient) w.el.remove(); else w.el.hidden = true;
      if (w.restore && w.restore.focus) w.restore.focus();
      return true;
    };
    S.confirm = function (o) {
      S.closeWindow();
      var bd = doc.createElement('div');
      bd.className = 'window-backdrop';
      bd.innerHTML = '<div class="window is-sm" role="alertdialog" aria-modal="true"><div class="window-head"><div class="window-title">' + icon(o.icon || 'alert') + esc(o.title) + '</div>' +
        '<button class="window-close" type="button" aria-label="Zamknij">' + icon('x') + '</button></div><div class="window-body"><p>' + esc(o.text) + '</p>' +
        (o.list && o.list.length ? '<ul class="nt-confirm-list">' + o.list.map(function (t) { return '<li>' + esc(t) + '</li>'; }).join('') + '</ul>' : '') + '</div>' +
        '<div class="window-foot"><button class="btn btn-ghost" type="button" data-nt-window-close>Anuluj</button><button class="btn ' + (o.danger ? 'btn-danger' : 'btn-primary') + '" type="button" data-confirm>' + esc(o.ok || 'Potwierdź') + '</button></div></div>';
      app.insertBefore(bd, layer);
      win = { el: bd, restore: doc.activeElement, transient: true };
      $('[data-confirm]', bd).addEventListener('click', function () { S.closeWindow(); o.onOk(); });
      $('[data-confirm]', bd).focus();
    };

    // ----- Note lists -----
    var collator = new Intl.Collator('pl', { sensitivity: 'base', numeric: true });
    function createList(el) {
      var box = el.closest('.nt-listbox') || el.parentNode;
      var L = { el: el, name: el.getAttribute('data-nt-list') || 'main', scope: el.getAttribute('data-scope') || 'view:all', sort: el.getAttribute('data-sort') || 'modified',
        pinnedFirst: el.getAttribute('data-pinned-first') !== 'false', kind: el.getAttribute('data-row') || 'note', needQuery: el.hasAttribute('data-require-query'),
        query: '', tokens: [], filters: [], items: [], cursor: -1, stale: false, shell: S };
      var input = $('[data-nt-filter]', box), titleEl2 = $('[data-nt="list-title"]', box), countEl = $('[data-nt="list-count"]', box);
      var empty = doc.createElement('div');
      empty.className = 'nt-empty';
      empty.hidden = true;
      el.setAttribute('tabindex', '0');
      el.setAttribute('role', 'listbox');
      L.v = new VList(el, { render: function (i) {
        var n = L.items[i], row = doc.createElement('div');
        row.className = 'nt-row' + (n.id === S.active ? ' active' : '') + (i === L.cursor ? ' cursor' : '');
        row.setAttribute('role', 'option');
        row.setAttribute('data-note', n.id);
        row.draggable = true;
        row.innerHTML = (ROWS[L.kind] || ROWS.note).render(n, L);
        return row;
      } });
      el.appendChild(empty);
      function pass(n) {
        for (var i = 0; i < L.filters.length; i++) {
          var f = L.filters[i], c = f.indexOf(':'), kind = f.slice(0, c), val = f.slice(c + 1);
          if (kind === 'tag' && n.tags.indexOf(val) < 0) return false;
          if (kind === 'flag' && val === 'shared' && !(n.sharedWithMe || (n.shared && n.shared.length))) return false;
          if (kind === 'flag' && val === 'image' && !n.hasImage) return false;
          if (kind === 'flag' && val === 'project' && !n.project) return false;
        }
        var folders = L.filters.filter(function (f) { return f.indexOf('folder:') === 0; });
        return !folders.length || folders.some(function (f) { return D.inScope(n, f); });
      }
      L.compute = function (keepScroll) {
        if (!el.getClientRects().length) { L.stale = true; return; }
        L.stale = false;
        var tokens = fold(L.query.trim()).split(/\s+/).filter(Boolean), out = [], notes = D.notes, i, n;
        L.tokens = tokens;
        // inside a folder or a project the header offers the tags used there as quick filters
        var tagsEl = $('[data-nt="list-tags"]', box), kind = L.scope.slice(0, L.scope.indexOf(':')), chips = tagsEl && (kind === 'folder' || kind === 'project') ? {} : null;
        if (!(L.needQuery && !tokens.length)) {
          for (i = 0; i < notes.length; i++) {
            n = notes[i];
            if (!D.inScope(n, L.scope)) continue;
            if (chips) for (var c = 0; c < n.tags.length; c++) chips[n.tags[c]] = (chips[n.tags[c]] || 0) + 1;
            if (L.filters.length && !pass(n)) continue;
            if (tokens.length) { var h = hay(n), ok = true; for (var t = 0; t < tokens.length; t++) if (h.indexOf(tokens[t]) < 0) { ok = false; break; } if (!ok) continue; }
            out.push(n);
          }
          if (L.sort === 'title') out.sort(function (a, b) { return collator.compare(a.title, b.title); });
          else if (L.sort === 'title-desc') out.sort(function (a, b) { return collator.compare(b.title, a.title); });
          else if (L.sort === 'created') out.sort(function (a, b) { return a.created < b.created ? 1 : a.created > b.created ? -1 : 0; });
          else out.sort(function (a, b) { return a.modified < b.modified ? 1 : a.modified > b.modified ? -1 : 0; });
          if (L.sort === 'relevance' && tokens.length) {
            var inTitle = function (x) { var tf = titleFold(x); return tokens.every(function (tk) { return tf.indexOf(tk) >= 0; }) ? 0 : 1; };
            out = out.map(function (x, k) { return { x: x, r: inTitle(x), k: k }; }).sort(function (a, b) { return a.r - b.r || a.k - b.k; }).map(function (o) { return o.x; });
          }
          if (L.pinnedFirst && L.name === 'main' && L.scope !== 'view:pinned') out = out.filter(function (x) { return x.pinned; }).concat(out.filter(function (x) { return !x.pinned; }));
        }
        L.items = out;
        L.cursor = -1;
        if (titleEl2) titleEl2.textContent = D.scopeLabel(L.scope);
        if (countEl) countEl.textContent = tokens.length || L.filters.length ? D.fmtInt(out.length) + ' z ' + D.fmtInt(D.count(L.scope)) : D.fmtInt(out.length);
        if (input) input.closest('.nt-filter, .nt-search-field') && input.parentNode.classList.toggle('has-value', !!L.query);
        if (tagsEl) {
          var names = chips ? Object.keys(chips).sort(function (a, b) { return chips[b] - chips[a] || collator.compare(a, b); }).slice(0, 8) : [];
          tagsEl.innerHTML = names.map(function (t) { var on = L.filters.indexOf('tag:' + t) >= 0; return '<button class="nt-tagchip' + (on ? ' active' : '') + '" type="button" data-list="' + L.name + '" data-list-filter="tag:' + esc(t) + '" aria-pressed="' + on + '">' + esc(t) + '<span class="n">' + D.fmtInt(chips[t]) + '</span></button>'; }).join('');
          tagsEl.hidden = !names.length;
        }
        empty.hidden = out.length > 0;
        if (!out.length) {
          empty.innerHTML = L.needQuery && !tokens.length ? icon('search') + '<b>Zacznij pisać</b><span>Tytuły, tagi i pierwsze zdania ' + D.fmtInt(D.count('view:all')) + ' notatek są przeszukiwane lokalnie.</span>'
            : tokens.length || L.filters.length ? icon('search') + '<b>Brak wyników' + (L.query ? ' dla „' + esc(L.query.trim()) + '”' : '') + '</b><span>Zmień zapytanie albo wyczyść filtry.</span><button class="btn btn-sm" type="button" data-list-clear>Wyczyść filtr</button>'
            : L.scope === 'view:trash' ? icon('trash') + '<b>Kosz jest pusty</b><span>Usunięte notatki trafiają tutaj na 30 dni.</span>'
            : icon('file-text') + '<b>Brak notatek w tym widoku</b><span>Nowa notatka pojawi się tutaj od razu.</span>';
        }
        L.v.refresh(out.length, keepScroll);
        emit('list', { name: L.name, count: out.length }, S);
      };
      L.setQuery = function (q) { L.query = q; if (input && input.value !== q) input.value = q; L.compute(); };
      L.setScope = function (scope) {
        if (scope !== L.scope) { L.filters = []; $$('[data-list-filter]', root).forEach(function (b) { if ((b.getAttribute('data-list') || 'main') === L.name) { b.classList.remove('active'); b.setAttribute('aria-checked', 'false'); } }); }
        L.scope = scope;
        L.compute();
      };
      L.markActive = function () { L.v.rows.forEach(function (row, i) { row.classList.toggle('active', L.items[i].id === S.active); row.classList.toggle('cursor', i === L.cursor); }); };
      function move(d) {
        if (!L.items.length) return;
        L.cursor = clamp(L.cursor < 0 ? (d > 0 ? 0 : L.items.length - 1) : L.cursor + d, 0, L.items.length - 1);
        L.v.reveal(L.cursor);
        L.markActive();
      }
      function onKey(e) {
        if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
        else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
        else if (e.key === 'PageDown') { e.preventDefault(); move(8); }
        else if (e.key === 'PageUp') { e.preventDefault(); move(-8); }
        else if (e.key === 'Home' && e.target === el) { e.preventDefault(); L.cursor = -1; move(1); }
        else if (e.key === 'End' && e.target === el) { e.preventDefault(); L.cursor = -1; move(-1); }
        else if (e.key === 'Enter') {
          var n = L.items[L.cursor < 0 ? 0 : L.cursor];
          if (n) { e.preventDefault(); S.openNote(n.id, { newTab: e.ctrlKey || e.metaKey }); }
        }
      }
      el.addEventListener('keydown', onKey);
      if (input) {
        input.addEventListener('input', function () { L.query = input.value; L.compute(); });
        input.addEventListener('keydown', function (e) {
          if (e.key === 'Escape' && input.value) { e.stopPropagation(); L.setQuery(''); return; }
          onKey(e);
        });
      }
      box.addEventListener('click', function (e) {
        if (e.target.closest('.nt-filter-clear, [data-list-clear]')) {
          L.filters = [];
          $$('[data-list-filter]', root).forEach(function (b) { if ((b.getAttribute('data-list') || 'main') === L.name) { b.classList.remove('active'); b.setAttribute('aria-checked', 'false'); } });
          L.setQuery('');
          if (input) input.focus();
        }
      });
      function rowNote(e) { var row = e.target.closest('.nt-row'); return row ? D.note(row.getAttribute('data-note')) : null; }
      el.addEventListener('click', function (e) {
        var n = rowNote(e), act = e.target.closest('[data-row-act]');
        if (!n) return;
        if (act) { e.stopPropagation(); if (act.getAttribute('data-row-act') === 'restore') restoreNote(n); else purgeNote(n); return; }
        S.openNote(n.id, { newTab: e.ctrlKey || e.metaKey });
      });
      el.addEventListener('mousedown', function (e) { if (e.button === 1) e.preventDefault(); });
      el.addEventListener('auxclick', function (e) { var n = rowNote(e); if (n && e.button === 1) { e.preventDefault(); S.openNote(n.id, { newTab: true, background: true }); } });
      el.addEventListener('dragstart', function (e) {
        var n = rowNote(e);
        if (!n) return;
        dragNote = n.id;
        e.dataTransfer.effectAllowed = 'move';
        e.dataTransfer.setData('text/plain', titleOf(n));
        root.classList.add('is-dragging-note');
      });
      el.addEventListener('dragend', function () { dragNote = null; markDrop(null); root.classList.remove('is-dragging-note'); });
      S.lists.push(L);
      S.listByName[L.name] = L;
      return L;
    }
    function recomputeLists(keepScroll) { S.lists.forEach(function (l) { l.compute(keepScroll); }); }
    S.refreshCounts = function () {
      $$('[data-count]', app).forEach(function (el) { el.textContent = D.fmtInt(D.count(el.getAttribute('data-count'))); });
    };
    S.setScope = function (scope) {
      var main = S.listByName.main;
      if (!main) return;
      if (root.getAttribute('data-mode') !== 'notatki') S.setMode('notatki');
      if (S.bp === 'phone') S.setZone('side'); else if (root.getAttribute('data-side') !== 'open') S.toggleSide(true);
      main.setScope(scope);
      markScope();
      revealScope(scope);
      persist({ scope: scope });
    };
    // Open the section and the tree branches above the selected row and bring it into view.
    function revealScope(scope) {
      var row = $('.nt-nav-item[data-scope="' + scope + '"], .nt-tagchip[data-scope="' + scope + '"]', side || root);
      if (!row) return;
      var sec = row.closest('.nt-sec'), tree = saved.tree || {}, changed = false;
      if (sec) openSection(sec.getAttribute('data-sec'));
      for (var nd = row.parentNode.closest('.nt-tree-node'); nd; nd = nd.parentNode.closest('.nt-tree-node')) {
        if (nd.contains(row) && nd.firstElementChild !== row && nd.getAttribute('data-open') === 'false') { nd.setAttribute('data-open', 'true'); delete tree[nd.getAttribute('data-folder')]; changed = true; }
      }
      if (changed) persist({ tree: tree });
      if (row.scrollIntoView && row.getClientRects().length) row.scrollIntoView({ block: 'nearest' });
      syncFades();
      S.lists.forEach(function (l) { l.v.update(); });
    }
    function markScope() {
      var main = S.listByName.main;
      if (!main) return;
      $$('.nt-nav-item[data-scope], .nt-tagchip[data-scope]', side || root).forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-scope') === main.scope); });
    }

    // ----- Navigation rendered from data: folder tree, tags, projects -----
    var folderEdit = null;   // { mode: 'new', parent } | { mode: 'rename', id }: the tree row that is being typed in
    function treeOpen(id) { return (saved.tree || {})[id] !== false; }
    function folderKids(id) { return D.folders.filter(function (f) { return f.parent === id; }); }
    function folderLabel(id) { return D.folderPath(id).join(' / ') || 'Bez folderu'; }
    function renderFolders() {
      $$('[data-nt-render="folders"]', app).forEach(function (host) {
        function editRow(lvl, value) {
          return '<div class="nt-nav-item is-editing" style="--lvl:' + lvl + '"><span class="nt-tree-leaf"></span>' + icon('folder') +
            '<input class="nt-nav-input" type="text" value="' + esc(value) + '" maxlength="40" placeholder="Nazwa folderu" aria-label="Nazwa folderu" spellcheck="false" autocomplete="off"></div>';
        }
        function node(f, lvl) {
          var kids = folderKids(f.id), adding = !!folderEdit && folderEdit.mode === 'new' && folderEdit.parent === f.id, branch = kids.length || adding;
          var row = folderEdit && folderEdit.mode === 'rename' && folderEdit.id === f.id ? editRow(lvl, f.name)
            : '<button class="nt-nav-item" type="button" data-scope="folder:' + f.id + '" style="--lvl:' + lvl + '">' +
              (branch ? '<svg class="icon nt-tree-toggle" role="button" aria-label="Zwiń lub rozwiń"><use href="#i-chevron-d"/></svg>' : '<span class="nt-tree-leaf"></span>') +
              icon(branch ? 'folder-open' : 'folder') + '<span class="nt-nav-label">' + esc(f.name) + '</span><span class="nt-nav-count" data-count="folder:' + f.id + '"></span>' +
              '<span class="nt-nav-more" role="button" aria-label="Akcje folderu ' + esc(f.name) + '" data-tip="Akcje folderu" data-folder-menu="' + f.id + '">' + icon('more') + '</span></button>';
          return '<div class="nt-tree-node" data-folder="' + f.id + '" data-open="' + (adding || treeOpen(f.id) ? 'true' : 'false') + '">' + row +
            (branch ? '<div class="nt-tree-children">' + kids.map(function (k) { return node(k, lvl + 1); }).join('') + (adding ? editRow(lvl + 1, '') : '') + '</div>' : '') + '</div>';
        }
        var adding = !!folderEdit && folderEdit.mode === 'new' && !folderEdit.parent;
        host.innerHTML = (D.folders.filter(function (f) { return !f.parent; }).map(function (f) { return node(f, 0); }).join('') + (adding ? editRow(0, '') : '')) ||
          '<span class="nt-ctx-none">Brak folderów. Dodaj pierwszy przyciskiem +.</span>';
      });
      $$('[data-nt-render="move-folders"]', app).forEach(function (host) {
        host.innerHTML = D.folders.map(function (f) { return '<button type="button" role="menuitemradio" data-cmd="note.move" data-arg="' + f.id + '">' + icon('folder') + esc(folderLabel(f.id)) + icon('check', 'mn-check') + '</button>'; }).join('');
      });
      var input = $('.nt-nav-input', side || root);
      if (input) { input.focus(); input.select(); }
    }
    // only tags that some note carries are listed: a tag without notes disappears by itself
    function renderTags() {
      $$('[data-nt-render="tags"]', app).forEach(function (host) {
        var live = D.tags.filter(function (t) { return D.count('tag:' + t.id) > 0; });
        host.innerHTML = live.length ? live.map(function (t) {
          return '<button class="nt-tagchip" type="button" data-scope="tag:' + esc(t.id) + '">' + esc(t.id) + '<span class="n" data-count="tag:' + esc(t.id) + '"></span>' +
            '<span class="nt-chip-more" role="button" aria-label="Akcje tagu ' + esc(t.id) + '" data-tag-menu="' + esc(t.id) + '">' + icon('more-v') + '</span></button>';
        }).join('') : '<span class="nt-ctx-none">Brak tagów. Wpisz #nazwa w notatce.</span>';
      });
    }
    function renderNav() {
      renderFolders();
      renderTags();
      $$('[data-nt-render="projects"]', app).forEach(function (host) {
        host.innerHTML = D.projects.map(function (p) {
          return '<button class="nt-nav-item" type="button" data-scope="project:' + p.id + '" data-tip="Twoja rola: ' + p.role + '" data-tip-pos="right"><span class="nt-kdot" data-kind="project"></span><span class="nt-nav-label">' + esc(p.name) + '</span><span class="chip">' + p.code + '</span><span class="nt-nav-count" data-count="project:' + p.id + '"></span></button>';
        }).join('');
      });
      $$('[data-sec]', root).forEach(function (sec) { var st = (saved.sections || {})[sec.getAttribute('data-sec')]; if (st !== undefined) sec.setAttribute('data-open', st ? 'true' : 'false'); });
    }
    function openSection(name) {
      var sec = $('.nt-sec[data-sec="' + name + '"]', root);
      if (sec && sec.getAttribute('data-open') === 'false') { sec.setAttribute('data-open', 'true'); var secs = saved.sections || {}; secs[name] = true; persist({ sections: secs }); }
    }
    function redrawRows() { S.lists.forEach(function (l) { l.v.redraw(); }); }
    function afterMeta() {
      D.touch(); recomputeLists(true); S.refreshCounts(); markScope(); syncFades();
      if (S.active && editor && D.note(S.active)) redrawHead(D.note(S.active));
      if (ctxTab() === 'info') renderCtx();
    }
    function afterFolders() { renderFolders(); afterMeta(); }
    function afterTags() { renderTags(); afterMeta(); }
    function pointAnchor(x, y) {
      return { getBoundingClientRect: function () { return { left: x, right: x, top: y, bottom: y, width: 0, height: 0 }; }, setAttribute: function () {}, focus: function () {}, closest: function () { return null; }, classList: { contains: function () { return false; } } };
    }
    function buildMenu(html, cls) { var el = doc.createElement('div'); el.className = 'tf-menu' + (cls ? ' ' + cls : ''); el.innerHTML = html; return el; }
    function menuItem(attrs, ic, label, cls) { return '<button type="button" role="menuitem"' + (cls ? ' class="' + cls + '"' : '') + ' ' + attrs + '>' + icon(ic) + '<span>' + esc(label) + '</span></button>'; }

    // ----- Folders: inline create and rename, move, delete with undo -----
    S.newFolder = function (parent) {
      var main = S.listByName.main;
      if (parent === undefined) parent = main && main.scope.indexOf('folder:') === 0 ? main.scope.slice(7) : null;
      if (root.getAttribute('data-mode') !== 'notatki') S.setMode('notatki');
      if (S.bp !== 'phone' && root.getAttribute('data-side') !== 'open') S.toggleSide(true);
      openSection('folders');
      folderEdit = { mode: 'new', parent: parent && D.folder(parent) ? parent : null };
      renderFolders(); S.refreshCounts(); markScope(); syncFades();
      var input = $('.nt-nav-input', side || root);
      if (input && input.scrollIntoView) input.scrollIntoView({ block: 'nearest' });
    };
    function renameFolder(id) { folderEdit = { mode: 'rename', id: id }; renderFolders(); S.refreshCounts(); markScope(); }
    function commitFolderEdit(value) {
      var e = folderEdit, name = String(value || '').replace(/\s+/g, ' ').trim();
      if (!e) return;
      folderEdit = null;
      if (!name) { afterFolders(); return; }
      if (e.mode === 'rename') {
        var f = D.folder(e.id), was = f.name;
        f.name = name;
        afterFolders();
        if (was !== name) S.toast('Zmieniono nazwę folderu na: ' + name, { icon: 'folder', undo: function () { f.name = was; afterFolders(); } });
        return;
      }
      var base = (e.parent ? e.parent + '/' : '') + (fold(name).replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'folder'), id = base, k = 2;
      while (D.folder(id)) id = base + '-' + k++;
      var created = { id: id, name: name, parent: e.parent || null };
      D.folders.push(created);
      afterFolders();
      S.setScope('folder:' + id);
      S.toast('Utworzono folder: ' + folderLabel(id), { icon: 'folder', undo: function () { dropFolder(created); } });
    }
    // Removes a folder: its notes and subfolders move one level up. Returns the function that puts everything back.
    function dropFolder(f) {
      var at = D.folders.indexOf(f), kids = folderKids(f.id), moved = D.notes.filter(function (n) { return n.folder === f.id; }), main = S.listByName.main, was = main && main.scope;
      if (at < 0) return function () {};
      kids.forEach(function (k) { k.parent = f.parent; });
      moved.forEach(function (n) { n.folder = f.parent || ''; });
      D.folders.splice(at, 1);
      if (main && was === 'folder:' + f.id) { main.scope = f.parent ? 'folder:' + f.parent : 'view:all'; persist({ scope: main.scope }); }
      afterFolders();
      return function () {
        D.folders.splice(Math.min(at, D.folders.length), 0, f);
        kids.forEach(function (k) { k.parent = f.id; });
        moved.forEach(function (n) { n.folder = f.id; });
        if (main && was === 'folder:' + f.id) { main.scope = was; persist({ scope: was }); }
        afterFolders();
      };
    }
    function deleteFolder(id) {
      var f = D.folder(id);
      if (!f) return;
      var direct = D.notes.filter(function (n) { return n.folder === id && !n.trashed; }).length, kids = folderKids(id).length, to = f.parent ? folderLabel(f.parent) : 'Bez folderu';
      S.confirm({ title: 'Usunąć folder?', icon: 'trash', danger: true, ok: 'Usuń folder', text: 'Folder „' + f.name + '” zniknie z drzewka. Notatki zostają:',
        list: [D.fmtInt(direct) + ' ' + plural(direct, 'notatka przejdzie', 'notatki przejdą', 'notatek przejdzie') + ' do: ' + to].concat(kids ? [kids + ' ' + plural(kids, 'podfolder przejdzie', 'podfoldery przejdą', 'podfolderów przejdzie') + ' poziom wyżej'] : []),
        onOk: function () { var undo = dropFolder(f); S.toast('Usunięto folder: ' + f.name, { icon: 'trash', undo: undo }); } });
    }
    function isUnder(id, ancestor) { for (var f = D.folder(id); f; f = f.parent ? D.folder(f.parent) : null) if (f.id === ancestor) return true; return false; }
    function moveFolder(id, parent) {
      var f = D.folder(id), was = f && f.parent;
      parent = parent || null;
      if (!f || was === parent || (parent && isUnder(parent, id))) return;
      f.parent = parent;
      afterFolders();
      S.toast('Przeniesiono folder ' + f.name + ' do: ' + (parent ? folderLabel(parent) : 'najwyższy poziom'), { icon: 'folder', undo: function () { f.parent = was; afterFolders(); } });
    }
    function openFolderMenu(id, anchor, moveOnly) {
      var f = D.folder(id), a = 'data-folder="' + id + '" data-folder-act=';
      if (!f) return;
      if (moveOnly) {
        var targets = D.folders.filter(function (t) { return t.id !== f.parent && !isUnder(t.id, id); });
        showMenu(buildMenu('<div class="mn-label">Przenieś folder do</div>' + (f.parent ? menuItem(a + '"move" data-to=""', 'chevron-u', 'Najwyższy poziom') : '') +
          targets.map(function (t) { return menuItem(a + '"move" data-to="' + t.id + '"', 'folder', folderLabel(t.id)); }).join('')), anchor, { transient: true });
        return;
      }
      showMenu(buildMenu('<div class="mn-label">' + esc(f.name) + '</div>' + menuItem(a + '"sub"', 'plus', 'Nowy podfolder') + menuItem(a + '"rename"', 'edit', 'Zmień nazwę') +
        menuItem(a + '"move-menu"', 'folder-open', 'Przenieś…') + '<div class="mn-sep"></div>' + menuItem(a + '"delete"', 'trash', 'Usuń', 'danger')), anchor, { transient: true });
    }

    // ----- Notes: move, attach to a project (menu, drag and drop) -----
    S.moveNote = function (n, folder) {
      var prev = n && n.folder;
      if (!n || prev === folder) return;
      function apply(f) { n.folder = f; afterMeta(); }
      apply(folder);
      S.toast('Przeniesiono do: ' + folderLabel(folder) + ' · ' + titleOf(n), { icon: 'folder', undo: function () { apply(prev); } });
    };
    function attachProject(n, id) {
      var p = D.project(id), was = n.project;
      if (!p || S.projectsOff()) return;
      if (was === id) { S.toast('Ta notatka jest już podpięta do ' + p.code + '.', { tone: 'info', icon: 'info' }); return; }
      n.project = id;
      afterMeta(); redrawRows();
      S.toast('Podpięto do projektu ' + p.code + ': ' + titleOf(n), { icon: 'folder', undo: function () { if (was) n.project = was; else delete n.project; afterMeta(); redrawRows(); } });
    }

    // ----- Tags: add to the open note, rename everywhere, merge, delete; all with undo -----
    function cleanTag(text) { return String(text || '').toLowerCase().replace(/^#+/, '').trim().replace(/\s+/g, '-').replace(/[^a-z0-9ąćęłńóśźż_-]/g, '').slice(0, 30); }
    function hasTag(tag) { return D.tags.some(function (t) { return t.id === tag; }); }
    function tagScope(from, to) {
      var main = S.listByName.main;
      if (main && main.scope === 'tag:' + from) { main.scope = to ? 'tag:' + to : 'view:all'; persist({ scope: main.scope }); }
    }
    // Tags live in two places: the tags array of a note and #tag marks in its body. Both are rewritten together.
    function retag(from, to) {
      var list = D.notes.filter(function (n) { return n.tags.indexOf(from) >= 0; }), reg = D.tags.slice(), main = S.listByName.main, scope = main && main.scope;
      var tagsWere = list.map(function (n) { return n.tags.slice(); }), bodies = [];
      var mark = new RegExp('<span class="nt-tag" data-tag="' + from.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '">#[^<]*</span>', 'g');
      if (S.active && S.dirty[S.active]) commit();
      list.forEach(function (n) {
        n.tags = n.tags.filter(function (t) { return t !== from; });
        if (to && n.tags.indexOf(to) < 0) n.tags.push(to);
        invalidate(n);
        var html = D.contentOf(n.id);
        if (html.indexOf('data-tag="' + from + '"') < 0) return;
        bodies.push([n.id, html]);
        D.setContent(n.id, html.replace(mark, to ? '<span class="nt-tag" data-tag="' + to + '">#' + to + '</span>' : from));
      });
      for (var i = D.tags.length - 1; i >= 0; i--) if (D.tags[i].id === from) D.tags.splice(i, 1);
      if (to && !hasTag(to)) D.tags.push({ id: to });
      tagScope(from, to);
      afterTags(); redrawRows();
      if (S.active && bodies.some(function (b) { return b[0] === S.active; })) showNote();
      return function () {
        list.forEach(function (n, k) { n.tags = tagsWere[k]; invalidate(n); });
        bodies.forEach(function (b) { D.setContent(b[0], b[1]); });
        D.tags.length = 0;
        reg.forEach(function (t) { D.tags.push(t); });
        if (main && scope !== main.scope) { main.scope = scope; persist({ scope: scope }); }
        afterTags(); redrawRows();
        if (S.active && bodies.some(function (b) { return b[0] === S.active; })) showNote();
      };
    }
    function renameTag(from, to) {
      to = cleanTag(to);
      if (!to || to === from) return;
      var merge = hasTag(to) && D.count('tag:' + to) > 0, n = D.count('tag:' + from), undo = retag(from, to);
      S.toast((merge ? 'Scalono #' + from + ' z #' + to : 'Zmieniono #' + from + ' na #' + to) + ' w ' + D.fmtInt(n) + ' ' + plural(n, 'notatce', 'notatkach', 'notatkach'), { icon: 'hash', undo: undo });
    }
    function deleteTag(tag) {
      var n = D.count('tag:' + tag), undo = retag(tag, null);
      S.toast('Usunięto tag #' + tag + ' z ' + D.fmtInt(n) + ' ' + plural(n, 'notatki', 'notatek', 'notatek'), { icon: 'trash', undo: undo });
    }
    S.addTag = function (n, tag) {
      tag = cleanTag(tag);
      if (!n || !tag) return;
      if (n.tags.indexOf(tag) >= 0) { S.toast('Ta notatka ma już tag #' + tag + '.', { tone: 'info', icon: 'info' }); return; }
      var fresh = !hasTag(tag);
      if (fresh) D.tags.push({ id: tag });
      n.tags.push(tag);
      invalidate(n);
      afterTags(); redrawRows();
      S.toast('Dodano #' + tag + ' do: ' + titleOf(n), { icon: 'hash', undo: function () {
        n.tags = n.tags.filter(function (t) { return t !== tag; });
        if (fresh) for (var i = D.tags.length - 1; i >= 0; i--) if (D.tags[i].id === tag) D.tags.splice(i, 1);
        invalidate(n);
        afterTags(); redrawRows();
      } });
    };
    // A small popover with one field and a list under it: adding a tag, renaming a tag.
    function openTagPop(anchor, o) {
      var el = buildMenu('<div class="mn-label">' + esc(o.title) + '</div><label class="nt-pop-field"><span>#</span><input type="text" maxlength="30" value="' + esc(o.value || '') + '" placeholder="nazwa-tagu" aria-label="' + esc(o.title) + '" spellcheck="false" autocomplete="off"></label>' +
        '<div class="nt-pop-list" role="listbox"></div>' + (o.hint ? '<div class="nt-pop-hint">' + esc(o.hint) + '</div>' : ''), 'nt-pop');
      var input = $('input', el), list = $('.nt-pop-list', el), items = [], sel = 0;
      function mark() { $$('button', list).forEach(function (b, i) { b.classList.toggle('sel', i === sel); b.setAttribute('aria-selected', i === sel ? 'true' : 'false'); }); }
      function draw() {
        items = o.suggest(cleanTag(input.value));
        sel = 0;
        list.innerHTML = items.map(function (it, i) { return '<button type="button" role="option" data-i="' + i + '">' + icon(it.create ? 'plus' : 'hash') + '<span>' + esc(it.label) + '</span>' + (it.meta ? '<span class="mn-end">' + esc(it.meta) + '</span>' : '') + '</button>'; }).join('');
        mark();
      }
      function pick(i) { var it = items[i]; if (!it) return; S.closeMenu(); o.pick(it.tag); }
      input.addEventListener('input', draw);
      input.addEventListener('keydown', function (e) {
        if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (items.length) { sel = (sel + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length; mark(); } }
        else if (e.key === 'Enter') { e.preventDefault(); pick(sel); }
      });
      list.addEventListener('click', function (e) { var b = e.target.closest('[data-i]'); if (b) pick(+b.getAttribute('data-i')); });
      draw();
      showMenu(el, anchor, { transient: true });
      input.focus({ preventScroll: true });
      input.select();
    }
    S.addTagPop = function (anchor) {
      var n = S.active && D.note(S.active);
      if (!n) { S.toast('Otwórz notatkę, aby dodać do niej tag.', { tone: 'info', icon: 'info' }); return; }
      openSection('tags');
      openTagPop(anchor || $('.nt-sec[data-sec="tags"] .nt-sec-act', root) || $('.nt-tabs', root), { title: 'Dodaj tag do notatki',
        hint: 'Wpisanie #nazwa w treści notatki tworzy tag automatycznie. Tag bez notatek znika z listy.',
        suggest: function (text) {
          var out = D.tags.filter(function (t) { return n.tags.indexOf(t.id) < 0 && D.count('tag:' + t.id) > 0 && (!text || fold(t.id).indexOf(fold(text)) >= 0); }).slice(0, 6)
            .map(function (t) { var c = D.count('tag:' + t.id); return { tag: t.id, label: t.id, meta: D.fmtInt(c) }; });
          if (text && n.tags.indexOf(text) < 0 && !out.some(function (x) { return x.tag === text; })) out.push({ tag: text, label: 'Utwórz #' + text, create: true });
          return out;
        },
        pick: function (tag) { S.addTag(n, tag); } });
    };
    function openTagMenu(tag, anchor, mergeOnly) {
      var a = 'data-tag="' + esc(tag) + '" data-tag-act=';
      if (mergeOnly) {
        showMenu(buildMenu('<div class="mn-label">Scal #' + esc(tag) + ' z</div>' + D.tags.filter(function (t) { return t.id !== tag && D.count('tag:' + t.id) > 0; })
          .map(function (t) { return menuItem(a + '"merge" data-to="' + esc(t.id) + '"', 'hash', t.id); }).join('')), anchor, { transient: true });
        return;
      }
      showMenu(buildMenu('<div class="mn-label">#' + esc(tag) + '</div>' + menuItem(a + '"rename"', 'edit', 'Zmień nazwę we wszystkich notatkach') + menuItem(a + '"merge-menu"', 'merge', 'Scal z…') +
        '<div class="mn-sep"></div>' + menuItem(a + '"delete"', 'trash', 'Usuń tag', 'danger')), anchor, { transient: true });
    }
    // typing #nazwa in a note is enough to tag it: found on every save, never removed by it
    function syncInlineTags(n, text) {
      var re = /(^|[\s(])#([a-ząćęłńóśźż][a-z0-9ąćęłńóśźż_-]{1,29})/gi, m, added = false;
      while ((m = re.exec(text))) {
        var tag = cleanTag(m[2]);
        if (!tag || n.tags.indexOf(tag) >= 0) continue;
        if (!hasTag(tag)) D.tags.push({ id: tag });
        n.tags.push(tag);
        added = true;
      }
      return added;
    }

    // ----- Drag a note from a list onto a folder (move), a tag (add) or a project (attach) -----
    var dragNote = null, dropEl = null;
    function dropTarget(e) { var t = e.target.closest && e.target.closest('[data-scope^="folder:"], [data-scope^="tag:"], [data-scope^="project:"]'); return t && side && side.contains(t) ? t : null; }
    function markDrop(el) { if (dropEl === el) return; if (dropEl) dropEl.classList.remove('is-drop'); dropEl = el; if (el) el.classList.add('is-drop'); }
    if (side) {
      side.addEventListener('dragover', function (e) {
        var t = dragNote && dropTarget(e);
        markDrop(t);
        if (t) { e.preventDefault(); e.dataTransfer.dropEffect = 'move'; }
      });
      side.addEventListener('dragleave', function (e) { if (!side.contains(e.relatedTarget)) markDrop(null); });
      side.addEventListener('drop', function (e) {
        var t = dragNote && dropTarget(e), n = dragNote && D.note(dragNote);
        markDrop(null);
        if (!t || !n) return;
        e.preventDefault();
        var scope = t.getAttribute('data-scope'), val = scope.slice(scope.indexOf(':') + 1);
        if (scope.indexOf('folder:') === 0) { if (n.folder === val) S.toast('Notatka jest już w tym folderze.', { tone: 'info', icon: 'info' }); else S.moveNote(n, val); }
        else if (scope.indexOf('tag:') === 0) S.addTag(n, val);
        else attachProject(n, val);
      });
      side.addEventListener('contextmenu', function (e) {
        var f = e.target.closest('.nt-nav-item[data-scope^="folder:"]'), t = e.target.closest('.nt-tagchip[data-scope^="tag:"]');
        if (!f && !t) return;
        e.preventDefault();
        if (f) openFolderMenu(f.getAttribute('data-scope').slice(7), pointAnchor(e.clientX, e.clientY)); else openTagMenu(t.getAttribute('data-scope').slice(4), pointAnchor(e.clientX, e.clientY));
      });
      side.addEventListener('keydown', function (e) {
        if (!e.target.classList || !e.target.classList.contains('nt-nav-input')) return;
        if (e.key === 'Enter') { e.preventDefault(); commitFolderEdit(e.target.value); }
        else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); folderEdit = null; afterFolders(); }
      });
      side.addEventListener('focusout', function (e) {
        if (e.target.classList && e.target.classList.contains('nt-nav-input') && folderEdit) commitFolderEdit(e.target.value);
      });
    }

    // ----- Tabs and the open note -----
    var saveTimer = 0, indexTimer = 0, saves = 0, wordsQueued = false, sessions = {};
    // S.tabs holds note ids and special ids; S.tab is the tab on screen, S.active the open note (kept while Szukaj or Graf is shown).
    function renderTabs() {
      var host = $('.nt-tabs-list', root);
      if (!host) return;
      host.innerHTML = S.tabs.map(function (id) {
        var sp = SPECIAL[id], n = sp ? null : D.note(id), on = id === S.tab;
        if (!sp && !n) return '';
        return '<div class="nt-tab' + (on ? ' active' : '') + (sp ? ' is-special' : '') + '" role="tab" tabindex="' + (on ? 0 : -1) + '" aria-selected="' + on + '" data-tab="' + id + '"' + (S.dirty[id] ? ' data-dirty="true"' : '') + '>' +
          icon(sp ? sp.icon : n.trashed ? 'trash' : 'file-text') + '<span class="nt-tab-title">' + esc(sp ? sp.title : titleOf(n)) + '</span>' +
          '<button class="nt-tab-close" type="button" tabindex="-1" aria-label="Zamknij kartę" data-tip="Zamknij kartę">' + icon('x') + '</button></div>';
      }).join('');
      var cur = $('.nt-tab.active', host);
      if (cur && cur.scrollIntoView) cur.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
    function persistTabs() { persist({ tabs: S.tabs.slice(), active: S.active, tab: S.tab }); }
    // One editing session is one point of the history (plan 5.2): the version number goes up when the session ENDS - the
    // note is left (another note in its tab, another tab, the tab closed) or nothing was typed for ten minutes - and never
    // at a save. Until then the status bar keeps showing the latest history point. A screen that keeps a history of its
    // own answers 'note:session' by putting its number into detail.version.
    var SESSION_IDLE = 600000;
    function endSession(id) {
      var open = sessions[id], n = D.note(id);
      if (!open) return;
      clearTimeout(open.timer);
      delete sessions[id];
      if (!n) return;
      var d = { id: id, version: n.version + 1 };
      emit('note:session', d, S);
      n.version = d.version;
      if (S.active === id) { updateStatus(); if (ctxTab() === 'info') renderCtx(); }
    }
    function leaveNote() {
      if (!S.active) return;
      if (S.dirty[S.active]) commit();
      endSession(S.active);
      if (docEl) S.scrolls[S.active] = docEl.scrollTop;
    }
    function nearestNote(at) {
      var i;
      for (i = at; i < S.tabs.length; i++) if (!SPECIAL[S.tabs[i]]) return S.tabs[i];
      for (i = Math.min(at, S.tabs.length) - 1; i >= 0; i--) if (!SPECIAL[S.tabs[i]]) return S.tabs[i];
      return null;
    }
    // After tabs were removed or restored: the tab on screen must exist, and the mode must match it.
    function settleTab() {
      if (S.tabs.indexOf(S.tab) < 0 || (!SPECIAL[S.tab] && S.tab !== S.active)) S.tab = S.active || S.tabs.filter(function (id) { return SPECIAL[id]; })[0] || null;
      var mode = root.getAttribute('data-mode'), want = SPECIAL[S.tab] ? SPECIAL[S.tab].mode : (mode === 'szukaj' || mode === 'graf' ? 'notatki' : mode);
      if (want !== mode) applyMode(want);
    }
    S.openNote = function (id, o) {
      o = o || {};
      var n = D.note(id);
      if (!n) return false;
      hideCard();
      var at = S.tabs.indexOf(id), cur = S.tabs.indexOf(S.active);
      if (at < 0) {
        // a note never replaces the Szukaj or Graf tab: from there it always gets a tab of its own
        if (o.newTab || cur < 0 || SPECIAL[S.tab]) S.tabs.splice(cur + 1, 0, id);
        else { leaveNote(); S.tabs[cur] = id; S.active = id; }
      }
      if (!o.background) {
        if (S.active !== id) { leaveNote(); S.active = id; }
        if (!(o.keepMode && SPECIAL[S.tab])) S.tab = id;
      }
      if (!S.active) { S.active = id; if (!S.tab) S.tab = id; }
      renderTabs();
      persistTabs();
      if (S.active === id) {
        showNote();
        if (!o.background) {
          var mode = root.getAttribute('data-mode');
          if (!o.keepMode && (mode === 'szukaj' || mode === 'graf' || (editor && !editor.getClientRects().length && S.bp !== 'phone'))) applyMode(n.trashed ? 'kosz' : 'notatki');
          if (S.bp === 'phone') S.setZone('work');
          if (S.bp === 'narrow') { root.setAttribute('data-side', 'closed'); syncToggles(); }
        }
      }
      return true;
    };
    // Tab strip click: a note tab shows the note, a special tab switches the mode.
    S.activateTab = function (id) {
      if (SPECIAL[id]) S.setMode(SPECIAL[id].mode); else S.openNote(id);
    };
    S.closeTab = function (id) {
      id = id || S.tab || S.active;
      var at = S.tabs.indexOf(id);
      if (at < 0) return;
      if (id === S.active) leaveNote();
      S.tabs.splice(at, 1);
      if (id === S.active) S.active = nearestNote(at);
      settleTab();
      renderTabs();
      persistTabs();
      showNote();
    };
    S.newNote = function () {
      var main = S.listByName.main, folder = main && main.scope.indexOf('folder:') === 0 ? main.scope.slice(7) : 'pomysly', seq = 1;
      while (D.note('new-' + seq)) seq++;
      var stamp = D.today + ' ' + clockAt(saves);
      var n = { id: 'new-' + seq, title: '', folder: folder, tags: main && main.scope.indexOf('tag:') === 0 ? [main.scope.slice(4)] : [], created: stamp, modified: stamp, author: D.me, version: 1, words: 0, excerpt: '', links: [] };
      D.addNote(n);
      D.setContent(n.id, '<p><br></p>');
      recomputeLists(true);
      S.refreshCounts();
      S.openNote(n.id, { newTab: true });
      if (titleEl) titleEl.focus();
      return n.id;
    };

    function setHtml(name, html) { hooks(name).forEach(function (el) { el.innerHTML = html; }); }
    function setText(name, text) { hooks(name).forEach(function (el) { el.textContent = text; }); }
    function canEdit(n) { return !!n && !n.trashed && !(n.sharedWithMe && n.sharedWithMe.role === 'read'); }
    function showNote() {
      if (!editor) { renderCtx(); return; }
      var n = S.active && D.note(S.active);
      editor.toggleAttribute('data-empty', !n);
      S.lists.forEach(function (l) { l.markActive(); });
      collabLeaveDom();
      if (!n) { renderCtx(); emit('note:open', null, S); return; }
      if (body) { body.innerHTML = D.contentOf(n.id); decorateLinks(body); }
      if (titleEl) titleEl.textContent = n.title;
      renderHead(n);
      S.setSaveState(S.dirty[n.id] ? 'saving' : S.offline && S.pending ? 'offline' : 'saved');
      if (docEl) {
        docEl.scrollTop = S.scrolls[n.id] || 0;
        docEl.classList.remove('is-swapping');
        void docEl.offsetWidth;
        docEl.classList.add('is-swapping');
      }
      if (sourceEl && editor.getAttribute('data-view') === 'source') sourceEl.innerHTML = sourceHtml(toMarkdown(body));
      S.range = null;
      syncToolbar();
      renderCtx();
      emit('note:open', n, S);
      fitMeta();
      collabEnterDom();
    }
    // Every redraw of the header outside showNote: screens hear 'note:head' and may change the meta groups, so the
    // one-line fit runs after them.
    function redrawHead(n) { renderHead(n); emit('note:head', n, S); fitMeta(); }
    function folderChipLabel(id) {
      var path = D.folderPath(id);
      return (path.length > 1 ? '<span class="nt-chip-path">' + esc(path.slice(0, -1).join(' / ')) + ' / </span>' : '') + esc(path[path.length - 1]);
    }
    // The meta row stays ONE line: when the work area is too narrow it gives up, in this order, the author's name (the
    // avatar stays), the folder's parent path, tags from the end (they move under "+N"), the people present beyond the first
    // (they move under "+N" too), the label of the share button, the wording of the save state and the recipients' avatars.
    // Only when even that does not fit (a very narrow editor, phones) the row wraps.
    // While the save state says something the user must see (offline, saving) its wording never gives way: everything
    // else goes first, and if the row is still too narrow it wraps. A plain "Zapisano" gives way before the recipients do.
    var FIT_SAVED = ['author', 'folder', 'tags', 'presence', 'share', 'save', 'recipients'], FIT_BUSY = ['author', 'folder', 'tags', 'presence', 'share', 'recipients'];
    function fitMeta() {
      $$('.nt-meta', root).forEach(function (meta) {
        var tagBox = $('[data-nt="tags"]', meta), more = tagBox && $('.nt-tag-more', tagBox);
        var chips = tagBox ? $$('.nt-tagchip:not(.nt-tag-more)', tagBox) : [];
        chips.forEach(function (c) { c.hidden = false; });
        if (more) more.hidden = true;
        meta.removeAttribute('data-fit');
        if (!meta.clientWidth) return;
        var over = function () { return meta.scrollWidth > meta.clientWidth + 1; }, on = [];
        var steps = S.saveState === 'offline' || S.saveState === 'saving' ? FIT_BUSY : FIT_SAVED;
        if (S.bp !== 'phone') for (var i = 0; i < steps.length && over(); i++) {
          if (steps[i] === 'tags') {
            if (!more || !chips.length) continue;
            more.hidden = false;
            for (var k = chips.length - 1; k >= 0 && over(); k--) { chips[k].hidden = true; more.textContent = '+' + (chips.length - k); }
            if (!chips[chips.length - 1].hidden) more.hidden = true;
          } else { on.push(steps[i]); meta.setAttribute('data-fit', on.join(' ')); }
        }
        if (S.bp !== 'phone' && steps === FIT_BUSY && over()) meta.setAttribute('data-fit', on.concat('wrap').join(' '));   // compact AND on two lines
        else if (S.bp === 'phone' || over()) {
          chips.forEach(function (c) { c.hidden = false; });
          if (more) more.hidden = true;
          meta.setAttribute('data-fit', 'wrap');
        }
      });
    }
    function shares(n) { return recipients(n).filter(function (r) { return !(S.projectsOff() && r.kind === 'project'); }); }
    function renderHead(n) {
      setText('focus-title', titleOf(n));
      // the folder is a chip in the meta row; a click selects it in the tree (a note without a folder offers the move menu)
      setHtml('folder', D.folder(n.folder) ? '<button class="chip nt-chip-btn nt-chip-folder" type="button" data-scope="folder:' + n.folder + '" data-tip="' + esc('Folder: ' + folderLabel(n.folder) + ' · pokaż w drzewku') + '">' + icon('folder') + folderChipLabel(n.folder) + '</button>'
        : '<button class="chip nt-chip-btn nt-chip-folder" type="button" data-nt-menu="move" data-tip="Przenieś do folderu">' + icon('folder') + 'Bez folderu</button>');
      var author = personOf(n.author);
      setHtml('author', avatar(author) + '<span class="nt-author">' + esc(author.name) + '</span>');
      var rec = shares(n);
      setHtml('sharing', n.sharedWithMe ? '<span class="chip info">' + icon('users') + (n.sharedWithMe.role === 'edit' ? 'Możesz edytować' : 'Tylko odczyt') + '</span>'
        : (rec.length ? '<span class="nt-avs">' + rec.map(function (r) { return '<span class="nt-av' + (r.kind !== 'person' ? ' is-group' : '') + '"' + (r.tone ? ' data-tone="' + r.tone + '"' : '') + (r.kind === 'project' ? ' data-kind="project"' : '') + ' data-tip="' + esc(r.name + (r.members ? ' (' + r.members + ')' : '') + ' · ' + (r.role === 'edit' ? 'Edycja' : 'Odczyt')) + '">' + esc(r.initials) + '</span>'; }).join('') + '</span>' : '') +
          '<a class="btn btn-sm nt-share-btn" href="n06-udostepnianie.html" data-tip="' + (rec.length ? 'Udostępnij' : 'Prywatna · udostępnij') + '">' + icon(rec.length ? 'share' : 'lock') + '<span class="nt-share-text">' + (rec.length ? 'Udostępnij' : 'Prywatna · udostępnij') + '</span></a>');
      var prj = n.project && D.project(n.project);
      setHtml('project', S.projectsOff() ? '' : prj ? '<a class="chip nt-chip-project nt-chip-btn" href="n07-projekt.html" data-tip="Projekt: ' + esc(prj.name) + ' · Twoja rola: ' + prj.role + '">' + icon('folder') + prj.code + '</a>'
        : '<a class="chip nt-chip-btn" href="n07-projekt.html">' + icon('plus') + 'Projekt</a>');
      setHtml('tags', n.tags.map(function (t) { return '<button class="nt-tagchip" type="button" data-scope="tag:' + esc(t) + '">' + esc(t) + '</button>'; }).join('') +
        (n.tags.length ? '<button class="nt-tagchip nt-tag-more" type="button" data-nt-tags-more aria-haspopup="menu" aria-label="Pozostałe tagi" hidden></button>' : ''));
      renderPresence();
      fitMeta();
      hooks('banner').forEach(function (b) {
        var html = '';
        if (n.trashed) html = icon('trash') + '<span><b>Ta notatka jest w koszu</b> od ' + n.trashed + '. Zostanie usunięta po 30 dniach.</span><button class="btn btn-sm" type="button" data-cmd="note.restore">' + icon('restore') + 'Przywróć</button>';
        else if (n.sharedWithMe) html = avatar(author) + '<span><b>Notatka: ' + esc(author.name) + '</b> · ' + (n.sharedWithMe.role === 'edit' ? 'możesz edytować' : 'masz dostęp tylko do odczytu') + ' · udostępniona ' + n.sharedWithMe.at + '</span>';
        b.innerHTML = html;
        b.hidden = !html;
        b.setAttribute('data-tone', n.trashed ? 'warn' : 'info');
      });
      $$('[data-cmd="note.pin"]', root).forEach(function (b) { b.classList.toggle('on', !!n.pinned); b.setAttribute('data-tip', n.pinned ? 'Odepnij' : 'Przypnij'); });
      applyEditable();
      updateStatus();
    }
    // Metadata changed from outside (sharing, project, tags, title): redraw the header and the Info pane, keep body and caret.
    S.refreshNoteHead = function () {
      var n = S.active && D.note(S.active);
      if (!n || !editor) return;
      if (titleEl && doc.activeElement !== titleEl && titleEl.textContent !== n.title) titleEl.textContent = n.title;
      var tab = $('.nt-tab[data-tab="' + n.id + '"] .nt-tab-title', root);
      if (tab) tab.textContent = titleOf(n);
      renderHead(n);
      S.lists.forEach(function (l) { l.v.redraw(); });
      if (ctxTab() === 'info') renderCtx();
      emit('note:head', n, S);
      fitMeta();
    };
    S.fitMeta = fitMeta;
    // data-projects="off" on the shell: the Projekty addon is absent, so nothing the shell renders may mention a project.
    S.projectsOff = function () { return root.getAttribute('data-projects') === 'off'; };
    S.setProjects = function (on) {
      if (on) root.removeAttribute('data-projects'); else root.setAttribute('data-projects', 'off');
      hideCard();
      recomputeLists(true);
      if (S.active && editor && D.note(S.active)) redrawHead(D.note(S.active));
      if (graphCtl) { graphCtl.destroy(); graphCtl = null; }
      renderCtx();
      if (mapCtl) mapCtl.setNote(S.active);
      emit('layout', { projects: on ? 'on' : 'off' }, S);
    };
    function applyEditable() {
      var n = S.active && D.note(S.active), on = canEdit(n) && (!editor || (editor.getAttribute('data-view') || 'visual') === 'visual');
      if (body && body.hasAttribute('contenteditable')) body.setAttribute('contenteditable', on ? 'true' : 'false');
      if (titleEl && titleEl.hasAttribute('contenteditable')) titleEl.setAttribute('contenteditable', on ? 'true' : 'false');
      if (editor) editor.toggleAttribute('data-readonly', !!n && !canEdit(n));
    }
    function updateStatus() {
      var n = S.active && D.note(S.active);
      if (!n) return;
      var words = body ? D.wordCount(body.innerHTML) : n.words;
      setText('words', D.fmtInt(words) + ' ' + plural(words, 'słowo', 'słowa', 'słów'));
      setText('readtime', Math.max(1, Math.round(words / 200)) + ' min czytania');
      setText('version', 'Wersja ' + n.version);
    }
    S.setView = function (view) {
      if (!editor) return;
      editor.setAttribute('data-view', view);
      $$('[data-nt-view-set]', root).forEach(function (b) { var on = b.getAttribute('data-nt-view-set') === view; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
      if (view === 'source' && sourceEl && body) sourceEl.innerHTML = sourceHtml(toMarkdown(body));
      applyEditable();
      emit('view', view, S);
    };

    // ----- Save state: typing flips to "Zapisywanie", 800 ms of silence commits (plan 7.7) -----
    S.setSaveState = function (state, o) {
      S.saveState = state;
      if (state !== 'offline') S.pendingCount = 0; else if (o && o.pending !== undefined) S.pendingCount = o.pending;
      var n = S.active && D.note(S.active), waiting = S.pendingCount;
      var text = state === 'saving' ? 'Zapisywanie'
        : state === 'offline' ? 'Offline - ' + (waiting ? waiting + ' ' + plural(waiting, 'zmiana czeka', 'zmiany czekają', 'zmian czeka') : 'zmiany czekają') + ' w tej karcie'
        : 'Zapisano ' + (n ? D.fmtDate(n.modified) : clockAt(saves));
      hooks('save').forEach(function (el) {
        el.setAttribute('data-state', state);
        el.innerHTML = icon(state === 'offline' ? 'cloud-off' : 'check') + '<span class="nt-save-dot"></span><span class="nt-save-text">' + text + '</span>';
        el.setAttribute('data-tip', text);
      });
      fitMeta();
      emit('save', state, S);
    };
    var indexState = 'ok', indexText = null;
    function setIndex(state) {
      indexState = state;
      hooks('index').forEach(function (el) {
        el.innerHTML = indexText ? '<span class="nt-dot" data-state="' + indexText.state + '"></span><span>' + esc(indexText.text) + '</span>'
          : '<span class="nt-dot"' + (state === 'busy' ? ' data-state="busy"' : state === 'off' ? ' data-state="warn"' : '') + '></span>' +
          (state === 'busy' ? '<span>Indeksowanie zmian</span>' : state === 'off' ? '<span>Indeks czeka na połączenie</span>' : '<span>Zaindeksowano</span><span data-opt>· graf aktualny</span>');
      });
    }
    // A screen may hold its own wording in the status bar (import, missing model); null hands the indicator back.
    S.setIndexState = function (text, state) {
      indexText = text ? { text: text, state: state || 'busy' } : null;
      setIndex(indexState);
    };
    function cleanHtml() {
      var c = body.cloneNode(true);
      $$('.is-flash, .is-missing, .is-hover', c).forEach(function (el) { el.classList.remove('is-flash', 'is-missing', 'is-hover'); if (!el.className) el.removeAttribute('class'); });
      return c.innerHTML;
    }
    function commit() {
      clearTimeout(saveTimer);
      saveTimer = 0;
      var id = S.active, n = id && D.note(id);
      if (!n || !S.dirty[id] || !body) return;
      // listeners of 'note:save' may strip their own decorations from the markup before it is stored
      var out = { id: id, html: cleanHtml() };
      emit('note:save', out, S);
      D.setContent(id, out.html);
      // innerText keeps block boundaries as line breaks; textContent would glue the last word of a paragraph to the next one
      var text = (body.innerText || body.textContent).replace(/\s+/g, ' ').trim();
      n.excerpt = text.slice(0, 180);
      var tagged = syncInlineTags(n, text);
      invalidate(n);
      if (S.offline) { S.pending = true; S.setSaveState('offline'); setIndex('off'); return; }
      delete S.dirty[id];
      saves++;
      // the save belongs to the running editing session; the session gets its version when it ends (endSession)
      if (sessions[id]) clearTimeout(sessions[id].timer);
      sessions[id] = { timer: setTimeout(function () { endSession(id); }, SESSION_IDLE) };
      n.modified = D.today + ' ' + clockAt(saves);
      D.touch();
      var tab = $('.nt-tab[data-tab="' + id + '"]', root);
      if (tab) tab.removeAttribute('data-dirty');
      S.setSaveState('saved');
      updateStatus();
      if (tagged) { renderTags(); S.refreshCounts(); markScope(); redrawHead(n); }
      recomputeLists(true);
      renderCtx();
      // indexing is a backend process: the indicator follows a fixed, short scenario after each save
      setIndex('busy');
      clearTimeout(indexTimer);
      indexTimer = setTimeout(function () { setIndex('ok'); }, 1200);
      emit('note:change', n, S);
    }
    S.touch = function () {
      var id = S.active;
      if (!id) return;
      if (!S.dirty[id]) { S.dirty[id] = true; var tab = $('.nt-tab[data-tab="' + id + '"]', root); if (tab) tab.setAttribute('data-dirty', 'true'); }
      if (S.saveState !== 'saving' && !S.offline) S.setSaveState('saving');
      clearTimeout(saveTimer);
      saveTimer = setTimeout(commit, 800);
      if (!wordsQueued) { wordsQueued = true; requestAnimationFrame(function () { wordsQueued = false; updateStatus(); if (ctxTab() === 'outline') renderCtx(); }); }
    };
    S.setOnline = function (flag) {
      S.offline = !flag;
      root.setAttribute('data-net', flag ? 'online' : 'offline');
      if (flag && S.pending) { S.pending = false; S.dirty[S.active] = true; S.setSaveState('saving'); clearTimeout(saveTimer); saveTimer = setTimeout(commit, 800); }
      else if (!flag) { setIndex('off'); if (S.dirty[S.active]) commit(); }
      else { S.setSaveState('saved'); setIndex('ok'); }
    };

    // ----- Live co-editing (demo layer, plan 4.8 and 5.2): presence, remote carets and selections, a scripted scenario -----
    // Remote people never touch the editable markup with helper nodes: their carets and selections are drawn in an overlay
    // (.nt-collab-layer in .nt-doc) from live DOM ranges, and their typing goes straight into the text nodes. Live ranges
    // (the local selection included) follow such edits by themselves, so local and remote typing do not disturb each other,
    // and nothing here runs through execCommand, so the browser's undo stack only ever holds the local edits.
    var collab = null, collabRaf = 0, collabPaintRaf = 0, collabStoreTimer = 0, collabRo = null;
    var COLLAB_COLORS = 6, FLAG_MS = 2000, IDLE_MS = 1500;
    function collabColor(id) {
      var others = D.people.filter(function (p) { return p.id !== D.me; }).map(function (p) { return p.id; }), at = others.indexOf(id);
      return (at < 0 ? others.length : at) % COLLAB_COLORS + 1;
    }
    function presenceList(n) {
      if (!n) return [];
      if (collab && collab.noteId === n.id) return collab.order.filter(function (id) { return collab.who[id].here; }).map(function (id) { var p = collab.who[id]; return { id: id, state: p.state, color: p.color }; });
      return D.presenceOf(n.id).map(function (p) { return { id: p.id, state: p.state === 'typing' ? 'typing' : 'reading', color: collabColor(p.id) }; });
    }
    function renderPresence() {
      var list = presenceList(S.active && D.note(S.active));
      setHtml('presence', list.length ? '<span class="nt-presence" role="group" aria-label="Osoby w tej notatce">' + list.map(function (p) {
        var who = personOf(p.id), label = who.name + ' - ' + (p.state === 'typing' ? 'pisze teraz' : 'czyta');
        return '<span class="nt-av nt-pres" data-nt-c="' + p.color + '" data-state="' + p.state + '" data-person="' + esc(p.id) + '" data-tip="' + esc(label) + '" aria-label="' + esc(label) + '">' + esc(who.initials) + '<i class="nt-pres-dot"></i></span>';
      }).join('') + (list.length > 1 ? '<span class="nt-pres-more" data-tip="' + esc(list.slice(1).map(function (p) { return personOf(p.id).name; }).join(', ')) + '">+' + (list.length - 1) + '</span>' : '') + '</span>' : '');
    }
    function presenceChanged() { renderPresence(); fitMeta(); }

    // Positions in the prose are counted in characters of its text, in reading order: that survives a redraw of the body.
    // Text nodes that sit directly in a table, a row or a list (white space of the markup) are no place for text and do
    // not count.
    var NO_TEXT = { TABLE: 1, THEAD: 1, TBODY: 1, TFOOT: 1, TR: 1, COLGROUP: 1, UL: 1, OL: 1 };
    function proseTexts() { var w = doc.createTreeWalker(body, NodeFilter.SHOW_TEXT), out = [], t; while ((t = w.nextNode())) if (!NO_TEXT[t.parentNode.nodeName]) out.push(t); return out; }
    function proseText() { return proseTexts().map(function (t) { return t.data; }).join(''); }
    function inAtom(t) { var el = t.parentNode; return !!(el && el !== body && el.closest && el.closest('a, .nt-mention, .nt-tag, code')); }
    function blockOf(t) { var el = t.nodeType === 3 ? t.parentNode : t; return el && el.closest ? el.closest('p, li, td, th, h1, h2, h3, h4, h5, h6, blockquote, pre, figcaption, div') : null; }
    // Between two text nodes a position belongs to the earlier one (bias 'back', the default) or to the later one ('fwd').
    function pointAt(index, bias) {
      var nodes = proseTexts(), left = Math.max(0, index);
      for (var i = 0; i < nodes.length; i++) {
        var len = nodes[i].length;
        if (left < len || (left === len && (bias !== 'fwd' || i === nodes.length - 1))) return { node: nodes[i], offset: left };
        left -= len;
      }
      var last = nodes[nodes.length - 1];
      return last ? { node: last, offset: last.length } : { node: body, offset: 0 };
    }
    // A caret goes where the text it refers to is (prefer), but not into a link, mention or tag when the neighbouring
    // text node of the same block is plain text.
    function caretAt(index, prefer) {
      var a = pointAt(index, prefer), b = pointAt(index, prefer === 'fwd' ? 'back' : 'fwd');
      return a.node !== b.node && a.node.nodeType === 3 && b.node.nodeType === 3 && inAtom(a.node) && !inAtom(b.node) && blockOf(a.node) === blockOf(b.node) ? b : a;
    }
    function offsetOf(node, offset) {
      var nodes = proseTexts(), r = doc.createRange(), sum = 0;
      r.setStart(node, offset); r.collapse(true);
      for (var i = 0; i < nodes.length; i++) {
        var t = nodes[i];
        if (t === node) return sum + offset;
        if (r.comparePoint(t, t.length) > 0) break;
        sum += t.length;
      }
      return sum;
    }
    // anchor: 'start' | 'end' | {after: 'text', nth} | {before: 'text', nth} | {block: index, edge: 'start' | 'end'}
    // edge 'from' / 'to': the anchor is an end of a selection, which sits exactly on the text it names
    function resolveAnchor(a, edge) {
      if (!a || a === 'start') return pointAt(0, 'fwd');
      if (a === 'end') return pointAt(proseText().length);
      if (a.block !== undefined) {
        var el = body.children[a.block], r = doc.createRange();
        if (!el) return null;
        r.selectNodeContents(el); r.collapse(a.edge !== 'end');
        return pointAt(offsetOf(r.startContainer, r.startOffset), a.edge === 'end' ? 'back' : 'fwd');
      }
      var needle = a.after !== undefined ? a.after : a.before, text = proseText(), at = -1, left = a.nth || 1;
      if (!needle) return null;
      while (left-- > 0) { at = text.indexOf(needle, at + 1); if (at < 0) return null; }
      if (a.after !== undefined) return edge ? pointAt(at + needle.length) : caretAt(at + needle.length, 'back');
      return edge ? pointAt(at, 'fwd') : caretAt(at, 'fwd');
    }
    function rangeOf(from, to) { var r = doc.createRange(); r.setStart(from.node, from.offset); if (to) r.setEnd(to.node, to.offset); else r.collapse(true); return r; }

    // The script becomes one list of timed atomic operations. Every person has a track of their own, so people act in
    // parallel; a step without `who` is a barrier that waits for everybody. Typing is cut into characters with a fixed,
    // index-derived rhythm, which keeps a run identical every time.
    function compileCollab(cfg) {
      var ops = [], clock = {}, order = 0;
      function push(t, op) { op.t = t; op.n = order++; ops.push(op); }
      function latest() { var m = 0; cfg.people.forEach(function (p) { m = Math.max(m, clock[p.id] || 0); }); return m; }
      cfg.script.forEach(function (st, i) {
        var who = st.who, t = Math.max(who ? clock[who] || 0 : latest(), st.at || 0) + (st.wait || 0);
        if (st.join) { push(t, { who: who, kind: 'join' }); t += 200; }
        else if (st.leave) push(t, { who: who, kind: 'leave' });
        else if (st.caret !== undefined) { push(t, { who: who, kind: 'caret', anchor: st.caret }); t += 350; }
        else if (st.select !== undefined) { push(t, { who: who, kind: 'select', sel: st.select }); t += 500; }
        else if (st.type !== undefined) {
          var cps = st.cps === undefined ? 14 : st.cps;
          if (!cps) push(t, { who: who, kind: 'insert', text: String(st.type) });
          else Array.from(String(st.type)).forEach(function (ch, k) { push(t, { who: who, kind: 'insert', text: ch }); t += 1000 / cps * (1 + ((i * 37 + k * 17) % 9 - 4) / 16); });
          push(t + IDLE_MS, { who: who, kind: 'idle' });
        } else if (st.del) {
          for (var k = 0; k < st.del; k++) { push(t, { who: who, kind: 'delete' }); t += 70; }
          push(t + IDLE_MS, { who: who, kind: 'idle' });
        } else if (st.run) push(t, { who: who, kind: 'run', fn: st.run });
        if (who) clock[who] = t; else cfg.people.forEach(function (p) { clock[p.id] = t; });
      });
      return ops.sort(function (a, b) { return a.t - b.t || a.n - b.n; });
    }
    // A selection that is typed over or deleted loses its TEXT only, and the caret stays where the selection started.
    // Range.deleteContents would also remove every element that lies wholly inside (a table cell between two others) and
    // leave the caret in the common ancestor of the two ends (the table row), outside the cell or block the text is in.
    function cutSelection(r) {
      var start = r.startContainer, at = r.startOffset, end = r.endContainer, endAt = r.endOffset;
      var from = offsetOf(start, at), to = offsetOf(end, endAt), sum = 0;
      proseTexts().forEach(function (t) {
        var len = t.length, a = Math.max(from - sum, 0), b = Math.min(to - sum, len);
        sum += len;
        if (b > a) t.deleteData(a, b - a);
      });
      var pt = start.nodeType === 3 && body.contains(start) && !NO_TEXT[start.parentNode.nodeName] ? { node: start, offset: Math.min(at, start.length) } : pointAt(from, 'fwd');
      r.setStart(pt.node, pt.offset);
      r.collapse(true);
    }
    function collabEvent(type, who, extra) { var d = extra || {}; d.type = type; d.who = who || null; d.noteId = collab ? collab.noteId : null; emit('collab', d, S); }
    function applyCollab(op) {
      var c = collab, p = op.who && c.who[op.who];
      if (op.kind === 'run') { op.fn(S.collab, S); return; }
      if (!p) return;
      if (op.kind === 'join') { p.here = true; p.state = 'reading'; presenceChanged(); collabEvent('join', p.id); return; }
      if (op.kind === 'leave') { p.here = false; p.range = null; p.mark = null; presenceChanged(); collabEvent('leave', p.id); return; }
      if (op.kind === 'idle') { if (op.t - p.edited >= IDLE_MS - 1 && p.state !== 'reading') { p.state = 'reading'; presenceChanged(); collabEvent('idle', p.id); } return; }
      if (!c.attached) return;
      if (op.kind === 'caret') { var pt = resolveAnchor(op.anchor); if (pt) { p.range = rangeOf(pt); p.moved = op.t; collabEvent('caret', p.id); } return; }
      if (op.kind === 'select') {
        var sel = op.sel, from = resolveAnchor(typeof sel === 'string' ? { before: sel } : sel.from, 'from'), to = resolveAnchor(typeof sel === 'string' ? { after: sel } : sel.to, 'to');
        if (from && to) { p.range = rangeOf(from, to); p.moved = op.t; collabEvent('select', p.id); }
        return;
      }
      if (!p.range) return;
      var r = p.range;
      if (op.kind === 'insert') {
        if (!r.collapsed) cutSelection(r);
        var node = r.startContainer, at = r.startOffset;
        if (node.nodeType !== 3) { var fresh = doc.createTextNode(''); r.insertNode(fresh); node = fresh; at = 0; }
        node.insertData(at, op.text);
        r.setStart(node, at + op.text.length); r.collapse(true);
      } else if (op.kind === 'delete') {
        if (!r.collapsed) cutSelection(r);
        else {
          var back = r.startContainer.nodeType === 3 && r.startOffset > 0 ? { node: r.startContainer, offset: r.startOffset } : (function () { var g = offsetOf(r.startContainer, r.startOffset); return g > 0 ? pointAt(g) : null; })();
          if (back && back.node.nodeType === 3 && back.offset > 0) back.node.deleteData(back.offset - 1, 1);
        }
      } else return;
      p.moved = p.edited = op.t;
      if (p.state !== 'typing') { p.state = 'typing'; presenceChanged(); }
      c.unsaved = true;
      clearTimeout(collabStoreTimer);
      collabStoreTimer = setTimeout(storeCollab, 300);
      collabEvent('edit', p.id, { kind: op.kind });
    }
    // Remote text is content like any other: it goes to the data set (never through the local save indicator).
    function storeCollab() {
      clearTimeout(collabStoreTimer);
      var c = collab, n = c && D.note(c.noteId);
      if (!c || !c.unsaved || !c.attached || !n || !body) return;
      c.unsaved = false;
      var out = { id: n.id, html: cleanHtml() };
      emit('note:save', out, S);
      D.setContent(n.id, out.html);
      c.stored = out.html;
      n.excerpt = (body.innerText || body.textContent).replace(/\s+/g, ' ').trim().slice(0, 180);
      invalidate(n);
      updateStatus();
      S.lists.forEach(function (l) { l.v.redraw(); });
      if (ctxTab() === 'outline') renderCtx();
    }
    function caretBox(range) {
      var r = range.cloneRange(), rects, b;
      r.collapse(false);
      rects = r.getClientRects();
      b = rects.length ? rects[rects.length - 1] : null;
      if (b && b.height) return { left: b.left, top: b.top, height: b.height };
      var node = r.startContainer, at = r.startOffset, probe = doc.createRange();
      if (node.nodeType === 3 && at > 0) { probe.setStart(node, at - 1); probe.setEnd(node, at); rects = probe.getClientRects(); if (rects.length) { b = rects[rects.length - 1]; return { left: b.right, top: b.top, height: b.height }; } }
      if (node.nodeType === 3 && at < node.length) { probe.setStart(node, at); probe.setEnd(node, at + 1); rects = probe.getClientRects(); if (rects.length) { b = rects[0]; return { left: b.left, top: b.top, height: b.height }; } }
      var el = node.nodeType === 1 ? node : node.parentNode, box = el.getBoundingClientRect();
      return box.height ? { left: box.left, top: box.top, height: Math.min(box.height, parseFloat(getComputedStyle(el).lineHeight) || 24) } : null;
    }
    function selectionBoxes(range) {
      var out = [], top = range.commonAncestorContainer, w = doc.createTreeWalker(top.nodeType === 3 ? top.parentNode : top, NodeFilter.SHOW_TEXT), r = doc.createRange(), t;
      while ((t = w.nextNode())) {
        if (!range.intersectsNode(t)) continue;
        r.setStart(t, t === range.startContainer ? range.startOffset : 0);
        r.setEnd(t, t === range.endContainer ? range.endOffset : t.length);
        Array.prototype.forEach.call(r.getClientRects(), function (b) { if (b.width > 0 && b.height > 0) out.push(b); });
      }
      return out;
    }
    function paintCollab() {
      collabPaintRaf = 0;
      var c = collab;
      if (!c || !c.layer) return;
      var base = docEl.getBoundingClientRect(), dx = docEl.scrollLeft - base.left, dy = docEl.scrollTop - base.top, shown = c.attached && body.getClientRects().length > 0;
      c.order.forEach(function (id) {
        var p = c.who[id], box = shown && p.here && p.range ? caretBox(p.range) : null;
        if (!box) { if (p.caretEl) { p.caretEl.remove(); p.caretEl = null; } if (p.selEl) { p.selEl.remove(); p.selEl = null; } return; }
        if (!p.caretEl) {
          p.caretEl = doc.createElement('div');
          p.caretEl.className = 'nt-rcaret';
          p.caretEl.setAttribute('data-nt-c', p.color);
          p.caretEl.setAttribute('data-person', id);
          p.caretEl.innerHTML = '<span class="nt-rcaret-flag">' + esc(personOf(id).first || personOf(id).name) + '</span>';
          c.layer.appendChild(p.caretEl);
        }
        p.caretEl.style.transform = 'translate(' + Math.round(box.left + dx) + 'px,' + Math.round(box.top + dy) + 'px)';
        p.caretEl.style.height = Math.round(box.height) + 'px';
        p.caretEl.classList.toggle('is-flip', box.left - base.left > docEl.clientWidth - 130);
        p.caretEl.classList.toggle('is-low', box.top - base.top < 64);
        var boxes = p.range.collapsed ? [] : selectionBoxes(p.range);
        if (!boxes.length) { if (p.selEl) { p.selEl.remove(); p.selEl = null; } return; }
        if (!p.selEl) { p.selEl = doc.createElement('div'); p.selEl.className = 'nt-rsel'; p.selEl.setAttribute('data-nt-c', p.color); p.selEl.setAttribute('data-person', id); c.layer.insertBefore(p.selEl, c.layer.firstChild); }
        p.selEl.innerHTML = boxes.map(function (b) { return '<i style="transform:translate(' + Math.round(b.left + dx) + 'px,' + Math.round(b.top + dy) + 'px);width:' + Math.round(b.width) + 'px;height:' + Math.round(b.height) + 'px"></i>'; }).join('');
      });
    }
    function paintCollabSoon() { if (collab && !collabPaintRaf) collabPaintRaf = requestAnimationFrame(paintCollab); }
    function tickCollab(now) {
      collabRaf = 0;
      var c = collab;
      if (!c || !c.attached) return;
      // a frame never counts for more than 100 ms: a tab left in the background resumes where it was instead of bursting
      c.clock += Math.min(now - (c.last || now), 100);
      c.last = now;
      var ran = false, busy = c.at < c.ops.length;
      while (c.at < c.ops.length && c.ops[c.at].t <= c.clock) { applyCollab(c.ops[c.at++]); ran = true; if (collab !== c) return; }
      if (ran) paintCollab();
      c.order.forEach(function (id) { var p = c.who[id], on = c.clock - p.moved < FLAG_MS; if (p.caretEl) p.caretEl.classList.toggle('is-active', on); if (on && p.caretEl) busy = true; });
      if (c.at >= c.ops.length && !c.ended) { c.ended = true; storeCollab(); collabEvent('end'); }
      if (busy) collabRaf = requestAnimationFrame(tickCollab);
    }
    function runCollab() { if (collab && collab.attached && !collabRaf) { collab.last = 0; collabRaf = requestAnimationFrame(tickCollab); } }
    // showNote calls these around a redraw of the body: positions are kept as text offsets while the markup is replaced
    function collabLeaveDom() {
      var c = collab;
      if (!c || !c.attached) return;
      // unsaved remote text goes to the data set first, unless somebody replaced the stored content in the meantime (restore)
      if (c.unsaved && D.contentOf(c.noteId) === c.stored) storeCollab();
      clearTimeout(collabStoreTimer);
      c.order.forEach(function (id) {
        var p = c.who[id];
        p.mark = p.range && body.contains(p.range.startContainer) ? { s: offsetOf(p.range.startContainer, p.range.startOffset), e: offsetOf(p.range.endContainer, p.range.endOffset) } : null;
        p.range = null;
      });
      c.attached = false;
      cancelAnimationFrame(collabRaf); collabRaf = 0;
      paintCollab();
    }
    function collabEnterDom() {
      var c = collab;
      if (!c || c.attached || !body || !docEl || S.active !== c.noteId) return;
      c.attached = true;
      c.stored = D.contentOf(c.noteId);
      if (!c.layer) { c.layer = doc.createElement('div'); c.layer.className = 'nt-collab-layer'; c.layer.setAttribute('aria-hidden', 'true'); }
      docEl.appendChild(c.layer);
      c.order.forEach(function (id) { var p = c.who[id]; if (p.mark) p.range = p.mark.e > p.mark.s ? rangeOf(pointAt(p.mark.s, 'fwd'), pointAt(p.mark.e)) : rangeOf(pointAt(p.mark.s)); });
      if (reduce) { while (c.at < c.ops.length && collab === c) applyCollab(c.ops[c.at++]); if (collab !== c) return; c.clock = 1e9; if (!c.ended) { c.ended = true; storeCollab(); collabEvent('end'); } paintCollab(); return; }
      paintCollab();
      runCollab();
    }
    S.collab = {
      // {noteId, people: ['pj', {id: 'mz', color: 3}], script: [...]}; the script format is described in the file header
      start: function (cfg) {
        S.collab.stop();
        cfg = cfg || {};
        var noteId = cfg.noteId || S.active, people = (cfg.people || []).map(function (p) { return typeof p === 'string' ? { id: p } : p; });
        if (!noteId || !D.note(noteId)) return false;
        collab = { cfg: cfg, noteId: noteId, original: D.contentOf(noteId), who: {}, order: people.map(function (p) { return p.id; }), ops: null, at: 0, clock: 0, last: 0, attached: false, ended: false, unsaved: false, stored: null, layer: null };
        people.forEach(function (p) { collab.who[p.id] = { id: p.id, color: p.color || collabColor(p.id), here: false, state: 'reading', range: null, mark: null, moved: -1e9, edited: -1e9, caretEl: null, selEl: null }; });
        collab.ops = compileCollab({ people: people, script: cfg.script || [] });
        if (window.ResizeObserver && body) { collabRo = new ResizeObserver(paintCollabSoon); collabRo.observe(body); }
        collabEvent('start');
        presenceChanged();
        collabEnterDom();
        return true;
      },
      // carets and presence go away; the text typed so far stays in the note
      stop: function () {
        var c = collab;
        if (!c) return;
        if (c.attached && c.unsaved) storeCollab();
        clearTimeout(collabStoreTimer);
        cancelAnimationFrame(collabRaf); cancelAnimationFrame(collabPaintRaf);
        collabRaf = collabPaintRaf = 0;
        if (collabRo) { collabRo.disconnect(); collabRo = null; }
        if (c.layer) c.layer.remove();
        // listeners of 'stop' already see the shell without a scenario: people() is empty, noteId() is null
        collab = null;
        presenceChanged();
        emit('collab', { type: 'stop', who: null, noteId: c.noteId }, S);
      },
      // back to the text the note had when the scenario started, then the same scenario again
      restart: function () {
        var c = collab;
        if (!c) return false;
        var cfg = c.cfg, noteId = c.noteId, original = c.original;
        S.collab.stop();
        D.setContent(noteId, original);
        if (S.active === noteId) showNote();
        cfg.noteId = noteId;
        return S.collab.start(cfg);
      },
      running: function () { return !!collab && !collab.ended; },
      noteId: function () { return collab ? collab.noteId : null; },
      people: function () { return collab ? collab.order.map(function (id) { var p = collab.who[id]; return { id: id, color: p.color, here: p.here, state: p.state }; }) : []; },
      colorOf: collabColor,
      repaint: paintCollabSoon
    };

    // ----- Unsent changes (decision D3: the content lives only in the memory of this browser tab) -----
    // A slim, non-blocking bar under the top bar says what closing the tab would cost. count 0 or nothing removes it.
    S.setUnsentNotice = function (count) {
      var bar = $('.nt-unsent', root);
      if (!count || !work) { if (bar) bar.remove(); return null; }
      if (!bar) {
        bar = doc.createElement('div');
        bar.className = 'nt-unsent';
        bar.setAttribute('role', 'status');
        var tabs = $('.nt-tabs', work);
        work.insertBefore(bar, tabs ? tabs.nextSibling : work.firstChild);
      }
      bar.innerHTML = icon('alert') + '<span class="nt-unsent-text"><b>' + D.fmtInt(count) + ' ' + plural(count, 'niewysłana zmiana jest', 'niewysłane zmiany są', 'niewysłanych zmian jest') + ' tylko w tej karcie.</b> Nie zamykaj jej przed powrotem połączenia.</span>' +
        '<button class="nt-icon-btn" type="button" data-nt-unsent-close aria-label="Ukryj ostrzeżenie" data-tip="Ukryj">' + icon('x') + '</button>';
      return bar;
    };

    // ----- Note actions -----
    function afterDataChange() { D.touch(); recomputeLists(true); S.refreshCounts(); settleTab(); renderTabs(); if (S.active) showNote(); }
    function trashNote(n) {
      if (!n || n.trashed) return;
      var wasOpen = S.tabs.indexOf(n.id), wasActive = S.active === n.id;
      if (wasActive) leaveNote();
      n.trashed = D.today;
      if (wasOpen >= 0) { S.tabs.splice(wasOpen, 1); if (wasActive) S.active = nearestNote(wasOpen); }
      afterDataChange();
      if (!S.active) showNote();
      persistTabs();
      S.toast('Przeniesiono do kosza: ' + titleOf(n), { icon: 'trash', undo: function () {
        delete n.trashed;
        if (wasOpen >= 0 && S.tabs.indexOf(n.id) < 0) { S.tabs.splice(Math.min(wasOpen, S.tabs.length), 0, n.id); if (wasActive) S.active = n.id; }
        afterDataChange(); persistTabs();
      } });
    }
    function restoreNote(n) {
      var when = n.trashed;
      if (!when) return;
      delete n.trashed;
      afterDataChange();
      S.toast('Przywrócono: ' + titleOf(n), { icon: 'restore', undo: function () { n.trashed = when; afterDataChange(); } });
    }
    function removeForever(list) {
      list.forEach(function (n) {
        var i = D.notes.indexOf(n), t = S.tabs.indexOf(n.id);
        if (i >= 0) D.notes.splice(i, 1);
        if (t >= 0) { S.tabs.splice(t, 1); if (S.active === n.id) S.active = nearestNote(t); }
      });
      D.touch(); recomputeLists(true); S.refreshCounts(); settleTab(); renderTabs(); showNote(); persistTabs();
    }
    function purgeNote(n) {
      S.confirm({ title: 'Usunąć trwale?', text: 'Notatka „' + titleOf(n) + '” zniknie razem z historią wersji i załącznikami. Tej operacji nie można cofnąć.', ok: 'Usuń trwale', danger: true, icon: 'trash',
        onOk: function () { removeForever([n]); S.toast('Usunięto trwale: ' + titleOf(n), { icon: 'trash', tone: 'warn' }); } });
    }

    S.trashNote = trashNote; S.restoreNote = restoreNote; S.purgeNotes = removeForever;

    // ----- Editor basics (the full toolbar logic lives on N02; these are the shared, working defaults) -----
    function selNode(sel) {
      var s = window.getSelection();
      if (!s.rangeCount || !body) return null;
      var nd = s.anchorNode;
      if (!nd || !body.contains(nd)) return null;
      if (nd.nodeType === 3) nd = nd.parentNode;
      var hit = nd.closest(sel);
      return hit && body.contains(hit) && hit !== body ? hit : null;
    }
    function currentBlock() {
      var el = selNode('blockquote, pre') || selNode('h1, h2, h3, p, li');
      if (!el) return 'p';
      return { H1: 'h1', H2: 'h2', H3: 'h3', BLOCKQUOTE: 'quote', PRE: 'code' }[el.tagName] || 'p';
    }
    function currentSize() { var el = selNode('[data-size]'); return el ? el.getAttribute('data-size') : 'm'; }
    var BLOCK_LABEL = { p: 'Tekst', h1: 'Nagłówek 1', h2: 'Nagłówek 2', h3: 'Nagłówek 3', quote: 'Cytat', code: 'Kod' };
    var tbQueued = false;
    function syncToolbar() {
      tbQueued = false;
      if (!body) return;
      var tasks = !!selNode('ul.nt-tasks');
      $$('[data-state]', app).forEach(function (b) {
        var st = b.getAttribute('data-state'), on = false;
        if (st === 'mark') on = !!selNode('mark');
        else if (st === 'tasks') on = tasks;
        else { try { on = doc.queryCommandState(st) && !(st === 'insertUnorderedList' && tasks); } catch (e) { on = false; } }
        b.classList.toggle('on', on && !!selNode('*'));
      });
      setText('size-label', currentSize().toUpperCase());
      setText('block-label', BLOCK_LABEL[currentBlock()]);
    }
    S.onSelection = function () {
      var s = window.getSelection();
      if (!body || !s.rangeCount) return;
      var r = s.getRangeAt(0);
      if (!body.contains(r.commonAncestorContainer)) return;
      S.range = r.cloneRange();
      if (!tbQueued) { tbQueued = true; requestAnimationFrame(syncToolbar); }
    };
    function restoreSel() {
      if (!body || !body.isContentEditable) return false;
      if (doc.activeElement !== body) body.focus({ preventScroll: true });
      if (S.range) { var s = window.getSelection(); s.removeAllRanges(); s.addRange(S.range); }
      return true;
    }
    S.exec = function (cmd, value) {
      if (!restoreSel()) return false;
      doc.execCommand(cmd, false, value === undefined ? null : value);
      S.onSelection();
      return true;
    };
    S.wrapSelection = function (tag, attrs, unwrapSel) {
      if (!restoreSel()) return;
      var s = window.getSelection(), r = s.rangeCount && s.getRangeAt(0), inside = unwrapSel && selNode(unwrapSel);
      if (inside) {
        var parent = inside.parentNode;
        while (inside.firstChild) parent.insertBefore(inside.firstChild, inside);
        inside.remove();
        parent.normalize();
      }
      if (r && !r.collapsed && tag) {
        var el = doc.createElement(tag);
        for (var k in attrs || {}) el.setAttribute(k, attrs[k]);
        el.appendChild(r.extractContents());
        r.insertNode(el);
        s.removeAllRanges();
        var nr = doc.createRange();
        nr.selectNodeContents(el);
        s.addRange(nr);
      } else if (!inside && tag) { S.toast('Zaznacz tekst, aby zmienić jego wygląd.', { tone: 'info', icon: 'info' }); return; }
      S.onSelection();
      S.touch();
    };

    // ----- Context panel: built-in panes -----
    function ctxTab() { return ctx ? ctx.getAttribute('data-ctx-tab') : null; }
    S.setCtxTab = function (name) {
      if (!ctx) return;
      ctx.setAttribute('data-ctx-tab', name);
      $$('[data-ctx-tab-set]', ctx).forEach(function (b) { var on = b.getAttribute('data-ctx-tab-set') === name; b.classList.toggle('active', on); b.setAttribute('aria-selected', on ? 'true' : 'false'); });
      $$('[data-ctx-pane]', ctx).forEach(function (p) { p.hidden = p.getAttribute('data-ctx-pane') !== name; });
      persist({ ctxTab: name });
      renderCtx();
      emit('ctx', name, S);
    };
    var parsed = {};
    function parsedOf(id) {
      if (id === S.active && body) return body;
      var html = D.contentOf(id), c = parsed[id];
      if (!c || c.html !== html) { var el = doc.createElement('div'); el.innerHTML = html; c = parsed[id] = { html: html, el: el }; }
      return c.el;
    }
    function linkSnippet(srcId, curId) {
      var el = parsedOf(srcId), a = $('a.nt-wikilink[data-note="' + curId + '"]', el);
      if (!a) return esc(D.note(srcId).excerpt);
      var block = a.closest('p, li, td, blockquote, aside, h1, h2, h3') || el, text = '', start = -1, end = -1;
      textNodes(block, 'svg').forEach(function (t) {
        if (a.contains(t)) { if (start < 0) start = text.length; end = text.length + t.nodeValue.length; }
        text += t.nodeValue;
      });
      return snippetAt(text, start, end);
    }
    function isWritten(n) { return n.id.charCodeAt(0) !== 103; }  // generated ids start with "g"
    function findMentions(cur) {
      var aliases = [cur.title].concat(cur.aliases || []).map(fold).filter(function (a) { return a.length > 5; }), out = [];
      if (!aliases.length) return out;
      D.notes.forEach(function (src) {
        if (!isWritten(src) || src.id === cur.id || src.trashed) return;
        var nodes = textNodes(parsedOf(src.id), 'a, svg, figure');
        for (var i = 0; i < nodes.length; i++) {
          var f = fold(nodes[i].nodeValue);
          for (var a = 0; a < aliases.length; a++) {
            var at = f.indexOf(aliases[a]);
            if (at < 0) continue;
            var block = nodes[i].parentNode.closest('p, li, td, blockquote, aside') || nodes[i].parentNode, text = '', off = 0;
            textNodes(block, 'svg').forEach(function (t) { if (t === nodes[i]) off = text.length; text += t.nodeValue; });
            out.push({ src: src, alias: aliases[a], snippet: snippetAt(text, off + at, off + at + aliases[a].length, 'is-plain') });
            return;
          }
        }
      });
      return out;
    }
    function linkMention(srcId, alias) {
      var cur = S.active, prev = D.contentOf(srcId), el = doc.createElement('div'), done = false;
      el.innerHTML = prev;
      textNodes(el, 'a, svg, figure').some(function (t) {
        var at = fold(t.nodeValue).indexOf(alias);
        if (at < 0) return false;
        var r = doc.createRange(), a = doc.createElement('a');
        r.setStart(t, at); r.setEnd(t, at + alias.length);
        a.className = 'nt-wikilink';
        a.setAttribute('data-note', cur);
        r.surroundContents(a);
        return (done = true);
      });
      if (!done) return;
      D.setContent(srcId, el.innerHTML);
      renderCtx();
      S.toast('Połączono: ' + titleOf(D.note(srcId)) + ' → ' + titleOf(D.note(cur)), { icon: 'link', undo: function () { D.setContent(srcId, prev); renderCtx(); } });
    }
    function similarTo(cur) {
      var near = {}, out = [];
      D.outgoing(cur.id).concat(D.incoming(cur.id)).forEach(function (id) { near[id] = true; });
      D.notes.forEach(function (n) {
        if (!isWritten(n) || n.id === cur.id || n.trashed || near[n.id]) return;
        var tags = n.tags.filter(function (t) { return cur.tags.indexOf(t) >= 0; });
        var common = D.outgoing(n.id).concat(D.incoming(n.id)).filter(function (id, i, arr) { return near[id] && arr.indexOf(id) === i; }).length;
        var score = tags.length * 2 + common * 3 + (n.project && n.project === cur.project ? 2 : 0) + (n.folder === cur.folder ? 1 : 0);
        if (score < 3) return;
        var sameProject = !S.projectsOff() && n.project && n.project === cur.project && D.project(n.project);
        var why = common >= tags.length && common ? common + ' ' + plural(common, 'wspólne powiązanie', 'wspólne powiązania', 'wspólnych powiązań')
          : tags.length ? 'wspólne tagi: ' + tags.map(function (t) { return '#' + t; }).join(', ')
          : sameProject ? 'ten sam projekt ' + sameProject.code : 'ten sam folder';
        out.push({ n: n, score: score, why: why });
      });
      return out.sort(function (a, b) { return b.score - a.score || (a.n.modified < b.n.modified ? 1 : -1); }).slice(0, 3);
    }
    function cardMeta(n) { return esc(folderLabel(n.folder)) + ' · ' + D.fmtDate(n.modified) + (n.author !== D.me ? ' · ' + esc(personOf(n.author).name) : ''); }
    function secTitle(label, count, ic) { return '<div class="nt-ctx-sec-title">' + (ic ? icon(ic) : '') + label + (count === null ? '' : '<span class="n">' + count + '</span>') + '</div>'; }
    var graphCtl = null, outlineEls = [];
    var PANES = {
      links: function (pane, n) {
        var inc = D.incoming(n.id).map(D.note).filter(function (x) { return x && !x.trashed; });
        var out = D.outgoing(n.id).map(D.note).filter(function (x) { return x && !x.trashed; });
        var mentions = findMentions(n), similar = similarTo(n);
        pane.innerHTML =
          '<section>' + secTitle('Linki przychodzące', inc.length, 'arrow-l') + (inc.length ? '<div class="nt-ctx-list">' + inc.map(function (s) {
            return '<button class="nt-card" type="button" data-note-open="' + s.id + '"><div class="nt-card-title">' + icon('file-text') + '<span>' + esc(titleOf(s)) + '</span></div><div class="nt-card-meta">' + cardMeta(s) + '</div><div class="nt-card-snip">' + linkSnippet(s.id, n.id) + '</div></button>';
          }).join('') + '</div>' : '<div class="nt-ctx-none">Żadna notatka nie prowadzi jeszcze do tej.</div>') + '</section>' +
          '<section>' + secTitle('Linki wychodzące', out.length, 'arrow-r') + (out.length ? '<div>' + out.map(function (s) {
            return '<button class="nt-linkrow" type="button" data-note-open="' + s.id + '">' + icon('file-text') + '<span>' + esc(titleOf(s)) + '</span><span class="m">' + D.fmtDate(s.modified) + '</span></button>';
          }).join('') + '</div>' : '<div class="nt-ctx-none">Ta notatka nie ma linków. Wpisz [[, aby dodać pierwszy.</div>') + '</section>' +
          '<section>' + secTitle('Wzmianki bez linku', mentions.length, 'at') + (mentions.length ? '<div class="nt-ctx-list">' + mentions.map(function (m) {
            return '<div class="nt-card" data-note-open="' + m.src.id + '"><div class="nt-card-title">' + icon('file-text') + '<span>' + esc(titleOf(m.src)) + '</span></div><div class="nt-card-snip">' + m.snippet + '</div>' +
              '<div class="nt-card-foot"><span>tekst bez linku</span><button class="btn btn-sm" type="button" data-link-mention="' + m.src.id + '" data-alias="' + esc(m.alias) + '">' + icon('link') + 'Połącz</button></div></div>';
          }).join('') + '</div>' : '<div class="nt-ctx-none">Brak wzmianek o tej notatce w innych tekstach.</div>') + '</section>' +
          '<section>' + secTitle('Podobne', similar.length, 'sparkles') + (similar.length ? '<div class="nt-ctx-list">' + similar.map(function (s) {
            return '<button class="nt-card" type="button" data-note-open="' + s.n.id + '"><div class="nt-card-title">' + icon('file-text') + '<span>' + esc(titleOf(s.n)) + '</span></div><div class="nt-card-meta">' + cardMeta(s.n) + '</div><div class="nt-card-foot"><span class="chip">' + esc(s.why) + '</span></div></button>';
          }).join('') + '</div>' : '<div class="nt-ctx-none">Za mało wspólnych tagów i powiązań, żeby coś podpowiedzieć.</div>') + '</section>';
      },
      outline: function (pane, n) {
        outlineEls = body ? $$('h1, h2, h3', body) : [];
        var min = outlineEls.reduce(function (m, h) { return Math.min(m, +h.tagName[1]); }, 3);
        pane.innerHTML = '<section>' + secTitle('Spis treści', outlineEls.length, 'list') + '<div class="nt-outline"><button type="button" data-outline="-1" data-level="0" style="--lvl:1">' + esc(titleOf(n)) + '</button>' +
          outlineEls.map(function (h, i) { return '<button type="button" data-outline="' + i + '" data-level="' + h.tagName[1] + '" style="--lvl:' + (+h.tagName[1] - min + 2) + '">' + esc(h.textContent.trim() || 'Bez tytułu') + '</button>'; }).join('') + '</div>' +
          (outlineEls.length ? '' : '<div class="nt-ctx-none" style="margin-top:8px">Nagłówki w treści pojawią się tutaj.</div>') + '</section>';
        spy();
      },
      graph: function (pane, n) {
        if (!graphCtl || !pane.contains(graphCtl.canvas)) {
          pane.innerHTML = '<section>' + secTitle('Sąsiedztwo notatki', 0, 'graph') + '<div class="nt-minigraph" data-mini></div></section>' +
            '<div class="nt-legend"><span><i class="nt-kdot" data-kind="note"></i>notatka</span><span><i class="nt-kdot" data-kind="person"></i>osoba</span><span><i class="nt-kdot" data-kind="project"></i>projekt</span><span><i class="nt-kdot" data-kind="tag"></i>tag</span></div>' +
            '<div class="nt-ctx-none">Najedź na węzeł, aby podświetlić połączenia. Kliknięcie otwiera notatkę albo zawęża listę.</div>' +
            '<a class="btn btn-sm" href="n04-graf.html" style="align-self:flex-start">' + icon('maximize') + 'Otwórz w grafie</a>';
          graphCtl = miniGraph($('[data-mini]', pane), { shell: S });
        }
        graphCtl.setNote(n.id);
        $('.nt-ctx-sec-title .n', pane).textContent = graphCtl.size();
      },
      info: function (pane, n) {
        var html = body ? body.innerHTML : D.contentOf(n.id), words = D.wordCount(html), author = personOf(n.author), prj = n.project && D.project(n.project), rec = shares(n);
        var kb = (new Blob([toMarkdown(parsedOf(n.id))]).size / 1024).toFixed(1).replace('.', ',');
        function row(k, v) { return '<dt>' + k + '</dt><dd>' + v + '</dd>'; }
        pane.innerHTML = '<section>' + secTitle('Właściwości', null, 'info') + '<dl class="nt-props">' +
          row('Folder', esc(folderLabel(n.folder))) +
          row('Autor', avatar(author) + esc(author.name)) +
          row('Utworzono', n.created) + row('Zmieniono', n.modified) + row('Wersja', n.version + ' · <a href="n08-historia.html" style="color:var(--k-note)">historia</a>') +
          row('Tagi', n.tags.length ? n.tags.map(function (t) { return '<span class="nt-tag" data-scope="tag:' + esc(t) + '">#' + esc(t) + '</span>'; }).join(' ') : '<span class="text-3">brak</span>') +
          (S.projectsOff() ? '' : row('Projekt', prj ? '<span class="chip nt-chip-project">' + prj.code + '</span>' + esc(prj.name) : '<span class="text-3">niepodpięta</span>')) +
          row('Dostęp', n.sharedWithMe ? 'udostępniona Tobie · ' + (n.sharedWithMe.role === 'edit' ? 'edycja' : 'odczyt') : rec.length ? rec.map(function (r) { return esc(r.name) + ' (' + (r.role === 'edit' ? 'edycja' : 'odczyt') + ')'; }).join(', ') : 'tylko Ty') +
          '</dl></section><section>' + secTitle('Rozmiar', null, 'file-text') + '<dl class="nt-props">' +
          row('Słowa', D.fmtInt(words)) + row('Znaki', D.fmtInt((body || parsedOf(n.id)).textContent.length)) + row('Czytanie', Math.max(1, Math.round(words / 200)) + ' min') +
          row('Plik', kb + ' KB · markdown') + row('Obrazy', $$('figure', parsedOf(n.id)).length) + row('Linki', D.outgoing(n.id).length + ' wych. · ' + D.incoming(n.id).length + ' przych.') +
          '</dl></section><section>' + secTitle('Adres', null, 'link') + '<dl class="nt-props">' + row('Stały link', '<span class="mono">notatki/' + esc(n.id) + '</span>') + '</dl>' +
          '<button class="btn btn-sm" type="button" data-cmd="note.copylink" style="margin-top:10px">' + icon('copy') + 'Kopiuj link</button></section>';
      }
    };
    function renderCtx() {
      if (!ctx || !ctx.getClientRects().length) return;
      var tab = ctxTab(), pane = tab && $('[data-ctx-pane="' + tab + '"]', ctx);
      if (!pane || !pane.hasAttribute('data-nt-auto') || !PANES[tab]) return;
      var n = S.active && D.note(S.active);
      if (!n) { pane.innerHTML = '<div class="nt-empty is-static">' + icon('file-text') + '<b>Brak otwartej notatki</b><span>Kontekst pokaże powiązania, spis treści i graf otwartej notatki.</span></div>'; if (graphCtl) { graphCtl.destroy(); graphCtl = null; } return; }
      PANES[tab](pane, n);
    }
    S.renderCtx = renderCtx;
    function spy() {
      if (!docEl || ctxTab() !== 'outline' || !ctx) return;
      var top = docEl.scrollTop + 80, cur = -1;
      for (var i = 0; i < outlineEls.length; i++) { if (outlineEls[i].offsetTop <= top) cur = i; else break; }
      $$('[data-outline]', ctx).forEach(function (b) { b.classList.toggle('active', +b.getAttribute('data-outline') === cur); });
    }
    function scrollToHeading(i) {
      if (!docEl) return;
      var h = outlineEls[i], top = h ? h.offsetTop - 56 : 0;
      docEl.scrollTo({ top: top, behavior: reduce ? 'auto' : 'smooth' });
      if (h) { h.classList.remove('is-flash'); void h.offsetWidth; h.classList.add('is-flash'); }
      if (S.bp === 'phone') S.setZone('work');
    }
    var mapCtl = null;
    function ensureMap() {
      var host = $('[data-nt-graphmap]', root);
      if (!host || !host.getClientRects().length) return;
      var noteCard = $('.nt-graph-note', host);
      if (!mapCtl) mapCtl = miniGraph(host, { shell: S, scope: 'all', padBottom: noteCard ? noteCard.offsetHeight + 20 : 0 });
      mapCtl.setNote(S.active);
    }

    // ----- Preview card on wiki-links (150 ms after the pointer settles) -----
    var card = { el: null, link: null, show: 0, hide: 0 };
    function hideCard() {
      clearTimeout(card.show); clearTimeout(card.hide);
      if (card.el) card.el.remove();
      card.el = null; card.link = null;
    }
    function showCard(a) {
      var n = D.note(a.getAttribute('data-note'));
      if (!n || menu || pal.open || !a.isConnected) return;
      if (card.el) card.el.remove();
      var el = doc.createElement('div');
      el.className = 'nt-hovercard';
      el.setAttribute('data-note-open', n.id);
      el.innerHTML = '<div class="nt-hovercard-title">' + icon(n.trashed ? 'trash' : 'file-text') + '<span>' + esc(titleOf(n)) + '</span></div><div class="nt-hovercard-meta">' + cardMeta(n) + (n.trashed ? ' · w koszu' : '') + '</div>' +
        '<div class="nt-hovercard-ex">' + esc(n.excerpt || 'Pusta notatka') + '</div><div class="nt-hovercard-tags">' + n.tags.map(function (t) { return '<span class="nt-tag">#' + esc(t) + '</span>'; }).join('') +
        (n.project && D.project(n.project) && !S.projectsOff() ? '<span class="chip nt-chip-project">' + D.project(n.project).code + '</span>' : '') + '<span class="hint">Otwórz w nowej karcie</span></div>';
      layer.appendChild(el);
      place(el, a.getBoundingClientRect(), { gap: 8 });
      card.el = el; card.link = a;
    }

    // ----- Command palette -----
    var pal = { open: false, el: null, input: null, list: null, items: [], sel: 0 };
    function buildPalette() {
      var bd = doc.createElement('div');
      bd.className = 'nt-palette-backdrop';
      bd.hidden = true;
      bd.innerHTML = '<div class="nt-palette" role="dialog" aria-modal="true" aria-label="Paleta komend"><div class="nt-pal-input">' + icon('search') +
        '<input type="text" placeholder="Szukaj notatek, tagów i komend…" aria-label="Szukaj notatek, tagów i komend" autocomplete="off" spellcheck="false"><kbd>Esc</kbd></div>' +
        '<div class="nt-pal-list" role="listbox"></div><div class="nt-pal-foot"><span><kbd>↑</kbd><kbd>↓</kbd> wybierz</span><span><kbd>Enter</kbd> otwórz</span><span><kbd>' + esc(kbd('Mod+Enter')) + '</kbd> w nowej karcie</span><span><kbd>#</kbd> tagi</span><span><kbd>&gt;</kbd> komendy</span></div></div>';
      app.insertBefore(bd, layer);
      pal.el = bd; pal.input = $('input', bd); pal.list = $('.nt-pal-list', bd);
      pal.input.addEventListener('input', renderPalette);
      pal.input.addEventListener('keydown', function (e) {
        var d = { ArrowDown: 1, ArrowUp: -1, PageDown: 6, PageUp: -6 }[e.key];
        if (d) { e.preventDefault(); selectPal(pal.items.length ? (pal.sel + d + pal.items.length * 6) % pal.items.length : 0, true); }
        else if (e.key === 'Home' && !pal.input.value) { e.preventDefault(); selectPal(0, true); }
        else if (e.key === 'Enter') { e.preventDefault(); runPal(pal.items[pal.sel], e); }
      });
      pal.list.addEventListener('mousemove', function (e) { var it = e.target.closest('.nt-pal-item'); if (it) selectPal(+it.getAttribute('data-i')); });
      pal.list.addEventListener('click', function (e) { var it = e.target.closest('.nt-pal-item'); if (it) runPal(pal.items[+it.getAttribute('data-i')], e); });
      bd.addEventListener('mousedown', function (e) { if (e.target === bd) S.closePalette(); });
    }
    function selectPal(i, reveal) {
      if (i === pal.sel && !reveal) return;
      pal.sel = i;
      $$('.nt-pal-item', pal.list).forEach(function (el) { var on = +el.getAttribute('data-i') === i; el.classList.toggle('sel', on); el.setAttribute('aria-selected', on ? 'true' : 'false'); if (on && reveal) el.scrollIntoView({ block: 'nearest' }); });
    }
    function renderPalette() {
      var raw = pal.input.value.trim(), mode = raw[0] === '>' ? 'cmd' : raw[0] === '#' ? 'tag' : 'all', term = fold(mode === 'all' ? raw : raw.slice(1).trim());
      var items = [], html = '';
      function sec(title, right) { html += '<div class="nt-pal-sec">' + title + (right ? '<span>' + right + '</span>' : '') + '</div>'; }
      function item(obj, ic, title, meta) { html += '<div class="nt-pal-item" role="option" data-i="' + (items.push(obj) - 1) + '">' + icon(ic) + '<span class="t">' + title + '</span>' + (meta ? '<span class="m">' + meta + '</span>' : '') + '</div>'; }
      function noteMeta(n) { return esc(D.folderPath(n.folder).join(' / ')) + ' · ' + D.fmtDate(n.modified); }
      if (mode === 'all' && !term) {
        var recent = S.tabs.map(D.note).concat(D.notes.filter(function (n) { return D.inScope(n, 'view:recent') && S.tabs.indexOf(n.id) < 0; })).filter(Boolean).slice(0, 6);
        sec('Ostatnie');
        recent.forEach(function (n) { item({ type: 'note', id: n.id }, 'file-text', esc(titleOf(n)), noteMeta(n)); });
      } else if (mode === 'all') {
        var scored = [], notes = D.notes;
        for (var i = 0; i < notes.length; i++) { if (notes[i].trashed) continue; var m = fuzzy(term, titleFold(notes[i])); if (m) scored.push({ n: notes[i], m: m }); }
        scored.sort(function (a, b) { return b.m.score - a.m.score || (a.n.modified < b.n.modified ? 1 : -1); });
        if (scored.length) {
          sec('Notatki', Math.min(8, scored.length) + ' z ' + D.fmtInt(scored.length));
          scored.slice(0, 8).forEach(function (s) { item({ type: 'note', id: s.n.id }, 'file-text', highlight(s.n.title, s.m.pos), noteMeta(s.n)); });
        }
      }
      if (term && mode !== 'cmd') {
        var tags = D.tags.map(function (t) { return { t: t, m: fuzzy(term, fold(t.id)) }; }).filter(function (x) { return x.m && D.count('tag:' + x.t.id) > 0; }).sort(function (a, b) { return b.m.score - a.m.score; }).slice(0, mode === 'tag' ? 8 : 3);
        if (tags.length) { sec('Tagi'); tags.forEach(function (x) { var c = D.count('tag:' + x.t.id); item({ type: 'tag', id: x.t.id }, 'hash', highlight(x.t.id, x.m.pos), D.fmtInt(c) + ' ' + plural(c, 'notatka', 'notatki', 'notatek')); }); }
      } else if (mode === 'tag') {
        sec('Tagi');
        D.tags.forEach(function (t) { var c = D.count('tag:' + t.id); if (c) item({ type: 'tag', id: t.id }, 'hash', esc(t.id), D.fmtInt(c) + ' ' + plural(c, 'notatka', 'notatki', 'notatek')); });
      }
      if (mode !== 'tag') {
        var cmds = commandOrder.map(function (id) { return commands[id]; }).filter(function (c) { return c.palette !== false; });
        if (term) cmds = cmds.map(function (c) { return { c: c, m: fuzzy(term, fold(c.title)) }; }).filter(function (x) { return x.m; }).sort(function (a, b) { return b.m.score - a.m.score; });
        else cmds = cmds.map(function (c) { return { c: c, m: null }; });
        cmds = cmds.slice(0, mode === 'cmd' ? 40 : term ? 5 : 6);
        if (cmds.length) { sec('Komendy'); cmds.forEach(function (x) { item({ type: 'cmd', id: x.c.id }, x.c.icon || 'zap', x.m ? highlight(x.c.title, x.m.pos) : esc(x.c.title), x.c.kbd ? '<kbd>' + esc(kbd(x.c.kbd)) + '</kbd>' : x.c.href ? icon('external') : ''); }); }
      }
      if (term && mode === 'all') { sec('Szukaj w treści'); item({ type: 'search', q: raw }, 'search', 'Szukaj „' + esc(raw) + '” w treści notatek', 'tryb Szukaj'); }
      pal.items = items;
      pal.list.innerHTML = items.length ? html : '<div class="nt-pal-empty">Nic nie pasuje do „' + esc(raw) + '”. Spróbuj krótszego fragmentu tytułu.</div>';
      pal.list.scrollTop = 0;
      pal.sel = -1;
      selectPal(0);
    }
    function runPal(it, e) {
      if (!it) return;
      S.closePalette(true);
      if (it.type === 'note') S.openNote(it.id, { newTab: !!(e && (e.ctrlKey || e.metaKey)) });
      else if (it.type === 'tag') S.setScope('tag:' + it.id);
      else if (it.type === 'cmd') run(it.id, undefined, e, S);
      else if (it.type === 'search') S.search(it.q);
    }
    S.openPalette = function (text) {
      if (!pal.el) buildPalette();
      hideTip(); hideCard(); S.closeMenu();
      pal.restore = doc.activeElement;
      pal.open = true;
      pal.el.hidden = false;
      pal.input.value = text || '';
      renderPalette();
      pal.input.focus({ preventScroll: true });
      emit('palette', true, S);
    };
    S.closePalette = function (skipFocus) {
      if (!pal.open) return false;
      pal.open = false;
      pal.el.hidden = true;
      if (!skipFocus && pal.restore && pal.restore.focus) pal.restore.focus();
      emit('palette', false, S);
      return true;
    };
    S.isPaletteOpen = function () { return pal.open; };
    S.search = function (text) {
      S.setMode('szukaj');
      // a screen with its own results sets detail.handled in an NT.on('search') listener
      var ask = { text: text || '', handled: false };
      emit('search', ask, S);
      if (ask.handled) return;
      var l = S.listByName.search;
      if (l) { l.setQuery(text || ''); var inp = $('[data-nt-filter]', l.el.closest('.nt-listbox') || root); if (inp && S.bp !== 'phone') inp.focus(); }
    };

    // ----- Esc closes the topmost layer -----
    S.escape = function () {
      if (menu) {
        // writing continues in the note after a toolbar menu; any other menu returns the focus to its button
        var anchor = menu.anchor, toolbarMenu = !!(anchor && anchor.closest('.nt-toolbar'));
        S.closeMenu(!toolbarMenu);
        if (toolbarMenu && !restoreSel()) anchor.focus();
        return true;
      }
      if (card.el) { hideCard(); return true; }
      if (pal.open) { S.closePalette(); return true; }
      if (win) { S.closeWindow(); return true; }
      if (app.classList.contains('nav-open')) { app.classList.remove('nav-open'); return true; }
      if (S.bp === 'narrow' && root.getAttribute('data-side') === 'open') { S.toggleSide(false); return true; }
      if ((S.bp === 'narrow' || S.bp === 'mid') && root.getAttribute('data-ctx') === 'open') { S.toggleCtx(false); return true; }
      if (root.getAttribute('data-focus') === 'on') { S.setFocus(false); return true; }
      return false;
    };

    // ----- Delegated events -----
    app.addEventListener('mouseover', function (e) {
      var t = e.target.closest('[data-tip]');
      if (t !== tipMuted) tipMuted = null;
      if (t !== tipFor && t !== tipMuted) { if (t) showTip(t); else hideTip(); }
      var a = e.target.closest('.nt-wikilink[data-note]');
      if (a) {
        clearTimeout(card.hide);
        if (card.link !== a) { clearTimeout(card.show); card.show = setTimeout(function () { showCard(a); }, 150); }
      } else if (card.el && card.el.contains(e.target)) clearTimeout(card.hide);
      else if (card.el || card.show) { clearTimeout(card.show); card.show = 0; clearTimeout(card.hide); card.hide = setTimeout(hideCard, 140); }
    });
    app.addEventListener('mouseleave', function () { hideTip(); hideCard(); });
    app.addEventListener('focusin', function (e) { var t = e.target.closest && e.target.closest('[data-tip]'); if (t && t.matches(':focus-visible')) showTip(t); });
    app.addEventListener('focusout', hideTip);
    app.addEventListener('mousedown', function (e) {
      // a pressed control keeps quiet until the pointer leaves it
      tipMuted = e.target.closest('[data-tip]');
      hideTip();
      // toolbar, menus and popovers must not take the selection away from the editor
      if (e.target.closest('.nt-toolbar, .nt-tb-pop, .tf-menu') && !e.target.closest('input, textarea, select')) e.preventDefault();
      if (e.button === 1 && e.target.closest('.nt-tab, [data-note-open], .nt-wikilink')) e.preventDefault();
    }, true);
    app.addEventListener('auxclick', function (e) {
      if (e.button !== 1) return;
      var tab = e.target.closest('.nt-tab'), open = e.target.closest('[data-note-open], .nt-wikilink[data-note]');
      if (tab) { e.preventDefault(); S.closeTab(tab.getAttribute('data-tab')); }
      else if (open && !e.target.closest('.nt-list')) { e.preventDefault(); S.openNote(open.getAttribute('data-note-open') || open.getAttribute('data-note'), { newTab: true, background: true }); }
    });
    app.addEventListener('click', function (e) {
      var t = e.target, el;
      if (!t.closest) return;
      if (t.closest('.nav-toggle')) { app.classList.toggle('nav-open'); return; }
      if (t.closest('.nav-scrim')) { app.classList.remove('nav-open'); return; }
      if (t.closest('.sidebar .nav-item')) { app.classList.remove('nav-open'); return; }
      if (t.classList.contains('nt-scrim')) { if (root.getAttribute('data-side') === 'open') S.toggleSide(false); if (root.getAttribute('data-ctx') === 'open') S.toggleCtx(false); return; }
      if ((el = t.closest('.nt-tab'))) { if (t.closest('.nt-tab-close')) S.closeTab(el.getAttribute('data-tab')); else S.activateTab(el.getAttribute('data-tab')); return; }
      if ((el = t.closest('[data-mode-set]'))) { S.setMode(el.getAttribute('data-mode-set')); return; }
      if ((el = t.closest('[data-nt-toggle]'))) { var which = el.getAttribute('data-nt-toggle'); if (which === 'side') S.toggleSide(); else if (which === 'ctx') S.toggleCtx(); else if (which === 'nav') S.toggleNav(); else S.setFocus(); return; }
      if ((el = t.closest('[data-folder-menu]'))) { e.stopPropagation(); if (menu && menu.anchor === el) S.closeMenu(); else openFolderMenu(el.getAttribute('data-folder-menu'), el); return; }
      if ((el = t.closest('[data-nt-tags-more]'))) {
        e.stopPropagation();
        if (menu && menu.anchor === el) { S.closeMenu(); return; }
        showMenu(buildMenu($$('.nt-tagchip[hidden]', el.parentNode).map(function (c) { return menuItem('data-scope="' + esc(c.getAttribute('data-scope')) + '"', 'hash', c.textContent); }).join('')), el, { transient: true });
        return;
      }
      if ((el = t.closest('[data-tag-menu]'))) { e.stopPropagation(); if (menu && menu.anchor === el) S.closeMenu(); else openTagMenu(el.getAttribute('data-tag-menu'), el); return; }
      if ((el = t.closest('[data-folder-act]'))) {
        var fid = el.getAttribute('data-folder'), fact = el.getAttribute('data-folder-act'), fanchor = menu && menu.anchor;
        if (fact === 'move-menu') { openFolderMenu(fid, fanchor, true); return; }
        S.closeMenu();
        if (fact === 'sub') S.newFolder(fid); else if (fact === 'rename') renameFolder(fid); else if (fact === 'move') moveFolder(fid, el.getAttribute('data-to')); else if (fact === 'delete') deleteFolder(fid);
        return;
      }
      if ((el = t.closest('[data-tag-act]'))) {
        var tg = el.getAttribute('data-tag'), tact = el.getAttribute('data-tag-act'), tanchor = menu && menu.anchor;
        if (tact === 'merge-menu') { openTagMenu(tg, tanchor, true); return; }
        if (tact === 'rename') {
          var affected = D.count('tag:' + tg);
          openTagPop(tanchor, { title: 'Zmień nazwę tagu #' + tg, value: tg, hint: 'Zmiana obejmie ' + D.fmtInt(affected) + ' ' + plural(affected, 'notatkę', 'notatki', 'notatek') + ', także znaczniki #' + tg + ' w treści.',
            suggest: function (text) { return text && text !== tg ? [{ tag: text, label: (D.count('tag:' + text) > 0 ? 'Scal z #' : 'Zmień na #') + text, create: true }] : []; },
            pick: function (to) { renameTag(tg, to); } });
          return;
        }
        S.closeMenu();
        if (tact === 'merge') renameTag(tg, el.getAttribute('data-to')); else if (tact === 'delete') deleteTag(tg);
        return;
      }
      if ((el = t.closest('[data-nt-zone]'))) { S.setZone(el.getAttribute('data-nt-zone')); return; }
      if (t.closest('[data-nt-unsent-close]')) { S.setUnsentNotice(0); return; }
      if (t.closest('[data-nt-palette-open]')) { S.openPalette(); return; }
      if ((el = t.closest('.nt-tb-more'))) { if (menu && menu.anchor === el) S.closeMenu(); else openOverflow(el); return; }
      if ((el = t.closest('[data-nt-menu]'))) {
        // a trigger that lives in a menu or in the toolbar overflow disappears with it, so its menu takes over that anchor
        var name = el.getAttribute('data-nt-menu'), inMenu = el.closest('.tf-menu, .nt-tb-pop'), anchor = inMenu && menu ? menu.anchor : el;
        if (menu && menu.anchor === el && !inMenu) S.closeMenu(); else S.openMenu(name, anchor, { focus: e.detail === 0, align: el.getAttribute('data-menu-align') || (anchor !== el && anchor.classList.contains('nt-tb-more') ? 'end' : 'start') });
        return;
      }
      if ((el = t.closest('[data-nt-window-open]'))) { S.closeMenu(); S.openWindow(el.getAttribute('data-nt-window-open')); return; }
      if (t.closest('.window-close, [data-nt-window-close]') || t.classList.contains('window-backdrop')) { S.closeWindow(); return; }
      if ((el = t.closest('[data-nt-view-set]'))) { S.setView(el.getAttribute('data-nt-view-set')); return; }
      if ((el = t.closest('[data-ctx-tab-set]'))) { S.setCtxTab(el.getAttribute('data-ctx-tab-set')); return; }
      if ((el = t.closest('.nt-sec-head'))) {
        var sec = el.closest('.nt-sec'), open = sec.getAttribute('data-open') === 'false';
        sec.setAttribute('data-open', open ? 'true' : 'false');
        el.setAttribute('aria-expanded', open ? 'true' : 'false');
        var secs = saved.sections || {};
        if (sec.getAttribute('data-sec')) { secs[sec.getAttribute('data-sec')] = open; persist({ sections: secs }); }
        syncFades();
        S.lists.forEach(function (l) { l.v.update(); });
        return;
      }
      if (t.closest('.nt-tree-toggle')) {
        var node = t.closest('.nt-tree-node'), nowOpen = node.getAttribute('data-open') === 'false', tree = saved.tree || {};
        node.setAttribute('data-open', nowOpen ? 'true' : 'false');
        if (nowOpen) delete tree[node.getAttribute('data-folder')]; else tree[node.getAttribute('data-folder')] = false;
        persist({ tree: tree });
        syncFades();
        S.lists.forEach(function (l) { l.v.update(); });
        return;
      }
      if ((el = t.closest('[data-list-filter]'))) {
        var l = S.listByName[el.getAttribute('data-list') || 'main'], f = el.getAttribute('data-list-filter');
        if (l) { var at = l.filters.indexOf(f); if (at >= 0) l.filters.splice(at, 1); else l.filters.push(f); el.classList.toggle('active', at < 0); el.setAttribute('aria-checked', at < 0 ? 'true' : 'false'); l.compute(); }
        return;
      }
      if ((el = t.closest('[data-sort-set]'))) {
        var sl = S.listByName[el.getAttribute('data-list') || 'main'];
        if (sl) { sl.sort = el.getAttribute('data-sort-set'); sl.compute(); persist({ sort: sl.sort }); }
        S.closeMenu();
        return;
      }
      if ((el = t.closest('[data-link-mention]'))) { e.stopPropagation(); linkMention(el.getAttribute('data-link-mention'), el.getAttribute('data-alias')); return; }
      if ((el = t.closest('[data-outline]'))) { scrollToHeading(+el.getAttribute('data-outline')); return; }
      if ((el = t.closest('[data-cmd]'))) {
        var keep = el.hasAttribute('data-keep-open');
        e.ntCommand = true;
        run(el.getAttribute('data-cmd'), el.getAttribute('data-arg') || undefined, e, S);
        if (!keep && el.closest('.tf-menu, .nt-tb-pop') && !el.closest('.nt-tb-pop')) S.closeMenu();
        else if (menu) syncMenu(menu.el);
        return;
      }
      if (t.closest('.nt-list')) return;  // rows are handled by their list
      if ((el = t.closest('[data-scope]'))) { S.closeMenu(); hideCard(); S.setScope(el.getAttribute('data-scope')); return; }
      // links never replace the note on screen: the target gets its own tab, or the tab it already has comes forward
      if ((el = t.closest('[data-note-open]'))) { S.openNote(el.getAttribute('data-note-open'), { newTab: true }); return; }
      if ((el = t.closest('.nt-wikilink'))) {
        e.preventDefault();
        var id = el.getAttribute('data-note');
        if (!S.openNote(id, { newTab: true })) S.toast('Ta notatka jeszcze nie istnieje.', { tone: 'info', icon: 'info' });
        return;
      }
      if ((el = t.closest('.nt-prose .nt-tag[data-tag]'))) { S.setScope('tag:' + el.getAttribute('data-tag')); return; }
      if (t.tagName === 'LI' && t.parentNode.classList.contains('nt-tasks') && body && body.contains(t) && body.isContentEditable && e.clientX - t.getBoundingClientRect().left < 24) {
        t.setAttribute('data-checked', t.getAttribute('data-checked') === 'true' ? 'false' : 'true');
        S.touch();
      }
    });
    var tabsHost = $('.nt-tabs-list', root);
    if (tabsHost) tabsHost.addEventListener('keydown', function (e) {
      var tab = e.target.closest('.nt-tab'), at = tab ? S.tabs.indexOf(tab.getAttribute('data-tab')) : -1;
      if (at < 0) return;
      var next = e.key === 'ArrowRight' ? at + 1 : e.key === 'ArrowLeft' ? at - 1 : -1;
      if (e.key === 'Delete') { e.preventDefault(); S.closeTab(S.tabs[at]); }
      else if (next >= 0 && next < S.tabs.length) { e.preventDefault(); S.activateTab(S.tabs[next]); var f = $('.nt-tab.active', tabsHost); if (f) f.focus(); }
    });
    if (body) {
      body.addEventListener('input', function () { S.touch(); paintCollabSoon(); });
      body.addEventListener('paste', function (e) {
        // plain text only: the sanitising paste pipeline belongs to the real editor
        var text = e.clipboardData && e.clipboardData.getData('text/plain');
        if (text === undefined || text === null) return;
        e.preventDefault();
        doc.execCommand('insertText', false, text);
      });
    }
    if (titleEl) {
      titleEl.addEventListener('input', function () {
        var n = S.active && D.note(S.active);
        if (!n) return;
        n.title = titleEl.textContent.replace(/\s+/g, ' ').trim();
        invalidate(n);
        var tab = $('.nt-tab[data-tab="' + n.id + '"] .nt-tab-title', root);
        if (tab) tab.textContent = titleOf(n);
        setText('focus-title', titleOf(n));
        S.lists.forEach(function (l) { l.v.redraw(); });
        S.touch();
      });
      titleEl.addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); if (body) body.focus(); } });
      titleEl.addEventListener('paste', function (e) { e.preventDefault(); doc.execCommand('insertText', false, ((e.clipboardData && e.clipboardData.getData('text/plain')) || '').replace(/\s+/g, ' ')); });
    }
    if (docEl) docEl.addEventListener('scroll', function () { hideCard(); spy(); }, { passive: true });

    // ----- Boot -----
    function init() {
      applyWidths();
      renderNav();
      applyBp(frame ? bpOf(S.frameW) : 'wide');
      if (frame && window.ResizeObserver) new ResizeObserver(function (entries) {
        var bp = bpOf(entries[0].contentRect.width), was = root.getAttribute('data-side-layout');
        S.frameW = entries[0].contentRect.width;
        if (bp !== S.bp) { applyBp(bp); afterLayout(); }
        else if (fitLayout() !== was) afterLayout();
      }).observe(frame);
      // the meta row refits whenever its width changes (panel resize, panel toggle, sidebar strip)
      if (window.ResizeObserver) $$('.nt-meta', root).forEach(function (meta) {
        var seen = 0;
        new ResizeObserver(function (entries) { var w = Math.round(entries[0].contentRect.width); if (w !== seen) { seen = w; fitMeta(); } }).observe(meta);
      });
      $$('[data-nt-list]', root).forEach(createList);
      if (S.listByName.main) { if (saved.scope) S.listByName.main.scope = saved.scope; if (saved.sort) S.listByName.main.sort = saved.sort; }
      S.lists.forEach(function (l) { l.compute(); });
      markScope();
      S.refreshCounts();
      $$('kbd[data-kbd]', app).forEach(function (k) { k.textContent = kbd(k.getAttribute('data-kbd')); });
      var strip = $('.nt-tabs', root), initial = (strip && strip.getAttribute('data-tabs') || '').split(',').filter(Boolean);
      var tabs = (saved.tabs || initial).filter(function (id) { return !!SPECIAL[id] || !!D.note(id); });
      var noteIds = tabs.filter(function (id) { return !SPECIAL[id]; }), startMode = root.getAttribute('data-mode');
      S.tabs = tabs;
      S.active = saved.tabs ? (noteIds.indexOf(saved.active) >= 0 ? saved.active : noteIds[0] || null) : ((strip && noteIds.indexOf(strip.getAttribute('data-active')) >= 0 && strip.getAttribute('data-active')) || noteIds[0] || null);
      // the mode written in the HTML wins; otherwise a remembered Szukaj or Graf tab comes back as it was left
      if (SPECIAL['@' + startMode]) { if (tabs.indexOf('@' + startMode) < 0) tabs.push('@' + startMode); S.tab = '@' + startMode; }
      else if (startMode === 'notatki' && SPECIAL[saved.tab] && tabs.indexOf(saved.tab) >= 0) { S.tab = saved.tab; root.setAttribute('data-mode', SPECIAL[saved.tab].mode); syncToggles(); }
      else S.tab = S.active;
      if (editor && !$(':scope > .nt-empty', editor)) {
        var em = doc.createElement('div');
        em.className = 'nt-empty';
        em.innerHTML = icon('note') + '<b>Żadna notatka nie jest otwarta</b><span>Wybierz notatkę z listy albo zacznij nową.</span><div style="display:flex;gap:8px;margin-top:8px"><button class="btn btn-primary btn-sm" type="button" data-cmd="note.new">' + icon('plus') + 'Nowa notatka</button><button class="btn btn-sm" type="button" data-nt-palette-open>' + icon('search') + 'Szukaj <kbd>' + esc(kbd('Mod+K')) + '</kbd></button></div>';
        editor.appendChild(em);
      }
      if (ctx) {
        var firstTab = $('[data-ctx-tab-set]', ctx), want = saved.ctxTab && $('[data-ctx-pane="' + saved.ctxTab + '"]', ctx) ? saved.ctxTab : ctx.getAttribute('data-ctx-tab') || (firstTab && firstTab.getAttribute('data-ctx-tab-set'));
        if (want) { ctx.setAttribute('data-ctx-tab', want); $$('[data-ctx-tab-set]', ctx).forEach(function (b) { var on = b.getAttribute('data-ctx-tab-set') === want; b.classList.toggle('active', on); b.setAttribute('aria-selected', on ? 'true' : 'false'); }); $$('[data-ctx-pane]', ctx).forEach(function (p) { p.hidden = p.getAttribute('data-ctx-pane') !== want; }); }
      }
      if (editor) { var v = editor.getAttribute('data-view') || 'visual'; editor.setAttribute('data-view', v); $$('[data-nt-view-set]', root).forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-nt-view-set') === v); }); }
      setIndex('ok');
      renderTabs();
      showNote();
      syncFades();
      if (root.getAttribute('data-mode') === 'graf') ensureMap();
    }
    init();
    return S;
  }

  // =============================================================================
  // Mini graph: a small 2D canvas with a deterministic force layout
  // =============================================================================
  function miniGraph(host, o) {
    o = o || {};
    var S = o.shell || NT.active, all = o.scope === 'all';
    var canvas = $('canvas', host) || host.insertBefore(doc.createElement('canvas'), host.firstChild);
    var g = canvas.getContext('2d'), nodes = [], edges = [], adj = [], hover = -1, W = 0, H = 0, dpr = 1, colors = null, noteId = null;
    // `hover` is the node drawn as highlighted: the one under the pointer, otherwise the one marked from code (highlight)
    var pointer = -1, marked = null;
    function markedIndex() {
      if (marked === null) return -1;
      var kind = null, ref = String(marked), m = /^(note|tag|project|person):(.+)$/.exec(ref);
      if (m) { kind = m[1]; ref = m[2]; }
      for (var i = 0; i < nodes.length; i++) if (nodes[i].ref === ref && (kind ? nodes[i].kind === kind : nodes[i].kind === 'note')) return i;
      if (!kind) for (var j = 0; j < nodes.length; j++) if (nodes[j].ref === ref) return j;
      return -1;
    }
    function syncHover() { var h = pointer >= 0 ? pointer : markedIndex(); if (h !== hover) { hover = h; draw(); } }
    function token(name) { return getComputedStyle(S ? S.root : doc.documentElement).getPropertyValue(name).trim(); }
    function build() {
      nodes = []; edges = []; adj = [];
      var idx = {}, seen = {};
      var noProjects = !!(S && S.projectsOff && S.projectsOff());
      function add(key, kind, label, ref) {
        if ((o.kinds && o.kinds.indexOf(kind) < 0) || (kind === 'project' && noProjects)) return -1;
        if (idx[key] !== undefined) return idx[key];
        nodes.push({ kind: kind, label: label, ref: ref, x: 0, y: 0, deg: 0 });
        adj.push({});
        return (idx[key] = nodes.length - 1);
      }
      function link(a, b, soft) {
        var k = a < b ? a + ':' + b : b + ':' + a;
        if (a === undefined || b === undefined || a < 0 || b < 0 || a === b || seen[k]) return;
        seen[k] = true;
        edges.push({ a: a, b: b, soft: !!soft });
        adj[a][b] = adj[b][a] = true;
        nodes[a].deg++; nodes[b].deg++;
      }
      function noteNode(id) { var n = D.note(id); return n && !n.trashed ? add('n:' + id, 'note', n.title || 'Bez tytułu', id) : -1; }
      if (all) {
        var hand = D.notes.filter(function (n) { return n.id.charCodeAt(0) !== 103 && !n.trashed; });
        hand.forEach(function (n) { noteNode(n.id); });
        hand.forEach(function (n) {
          D.outgoing(n.id).forEach(function (t) { var j = noteNode(t); if (j >= 0) link(idx['n:' + n.id], j); });
          if (n.project && D.project(n.project)) link(idx['n:' + n.id], add('p:' + n.project, 'project', D.project(n.project).code, n.project), true);
          n.tags.forEach(function (t) { link(idx['n:' + n.id], add('t:' + t, 'tag', '#' + t, t), true); });
        });
        if (noteId && idx['n:' + noteId] !== undefined) nodes[idx['n:' + noteId]].center = true;
      } else {
        var cur = D.note(noteId);
        if (!cur) return;
        var c = add('n:' + cur.id, 'note', cur.title || 'Bez tytułu', cur.id), near = [];
        if (c < 0) return;
        nodes[c].center = true;
        D.outgoing(cur.id).concat(D.incoming(cur.id)).forEach(function (id) { var j = noteNode(id); if (j >= 0) { link(c, j); if (near.indexOf(id) < 0) near.push(id); } });
        near.forEach(function (a) { D.outgoing(a).forEach(function (b) { if (near.indexOf(b) >= 0) link(idx['n:' + a], idx['n:' + b]); }); });
        cur.tags.forEach(function (t) { link(c, add('t:' + t, 'tag', '#' + t, t), true); });
        if (cur.project && D.project(cur.project)) link(c, add('p:' + cur.project, 'project', D.project(cur.project).code, cur.project), true);
        D.mentionsOf(cur.id).forEach(function (p) { if (p !== D.me) link(c, add('u:' + p, 'person', personOf(p).name, p), true); });
      }
      nodes.forEach(function (n) { n.r = n.center ? 8 : n.kind === 'note' ? 4 + Math.min(4, n.deg * 0.45) : 4; });
    }
    // Local scope: the open note in the middle, notes on an inner ring, tags, people and the project on an outer ring.
    function ring() {
      var notes = nodes.filter(function (n) { return !n.center && n.kind === 'note'; }), soft = nodes.filter(function (n) { return !n.center && n.kind !== 'note'; });
      var total = notes.length + soft.length, step = soft.length ? total / soft.length : 0, seq = [], si = 0, ni = 0;
      // tags, people and the project are spread evenly between the notes, so no side of the ring is empty
      for (var k = 0; k < total; k++) {
        if (si < soft.length && (ni >= notes.length || k === Math.floor(si * step + step / 2))) seq.push(soft[si++]); else seq.push(notes[ni++]);
      }
      nodes.forEach(function (n) { if (n.center) { n.x = 0; n.y = 0; } });
      seq.forEach(function (n, i) {
        var a = -Math.PI / 2 + i * 2 * Math.PI / total, r = n.kind === 'note' ? (i % 2 ? 0.6 : 0.94) : 0.8;
        n.x = Math.cos(a) * r; n.y = Math.sin(a) * r;
      });
    }
    // Whole map: no randomness either, nodes start on a golden-angle spiral and relax for a fixed number of steps.
    function layout() {
      if (!all) { ring(); return; }
      var n = nodes.length, i, j, it, ITER = 280;
      for (i = 0; i < n; i++) {
        var a = i * 2.399963, r = nodes[i].center && !all ? 0 : 0.25 + 0.75 * Math.sqrt((i + 1) / n);
        nodes[i].x = Math.cos(a) * r; nodes[i].y = Math.sin(a) * r;
      }
      var dx = new Float32Array(n), dy = new Float32Array(n);
      for (it = 0; it < ITER; it++) {
        var cool = 0.012 + 0.07 * (1 - it / ITER);
        dx.fill(0); dy.fill(0);
        for (i = 0; i < n; i++) for (j = i + 1; j < n; j++) {
          var ex = nodes[i].x - nodes[j].x, ey = nodes[i].y - nodes[j].y, d2 = ex * ex + ey * ey + 0.0006, f = 0.006 / d2;
          dx[i] += ex * f; dy[i] += ey * f; dx[j] -= ex * f; dy[j] -= ey * f;
        }
        edges.forEach(function (e) {
          var ex2 = nodes[e.b].x - nodes[e.a].x, ey2 = nodes[e.b].y - nodes[e.a].y, d = Math.sqrt(ex2 * ex2 + ey2 * ey2) + 0.0001, k = (d - (e.soft ? 0.5 : 0.36)) * 0.09 / d;
          dx[e.a] += ex2 * k; dy[e.a] += ey2 * k; dx[e.b] -= ex2 * k; dy[e.b] -= ey2 * k;
        });
        for (i = 0; i < n; i++) {
          if (nodes[i].center && !all) continue;
          nodes[i].x += clamp(dx[i] - nodes[i].x * 0.012, -cool, cool);
          nodes[i].y += clamp(dy[i] - nodes[i].y * 0.012, -cool, cool);
        }
      }
    }
    function fit() {
      if (!W || !nodes.length) return;
      var minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
      nodes.forEach(function (n) { minX = Math.min(minX, n.x); maxX = Math.max(maxX, n.x); minY = Math.min(minY, n.y); maxY = Math.max(maxY, n.y); });
      var padX = 44, padTop = 18, padBottom = 30 + (o.padBottom || 0), sx = (W - padX * 2) / Math.max(0.001, maxX - minX), sy = (H - padTop - padBottom) / Math.max(0.001, maxY - minY);
      // the ring fills its box; the force layout keeps its shape apart from a mild stretch
      var s = all ? Math.min(sx, sy * 1.25) : sx, sY = all ? Math.min(sy, s * 1.25) : sy;
      nodes.forEach(function (n) {
        n.px = W / 2 + (n.x - (minX + maxX) / 2) * s;
        n.py = padTop + (H - padTop - padBottom) / 2 + (n.y - (minY + maxY) / 2) * sY;
      });
    }
    function short(s, max) { return s.length > max ? s.slice(0, max - 1) + '…' : s; }
    function draw() {
      if (!W) return;
      if (!colors) colors = { note: token('--k-note'), person: token('--k-person'), org: token('--k-org'), topic: token('--k-topic'), project: token('--k-project'), tag: token('--k-tag'), text: token('--text'), text2: token('--text-2'), line: token('--border-hover'), accent: token('--accent-1'), bg: token('--bg') };
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, W, H);
      var hl = hover >= 0;
      g.lineWidth = 1;
      edges.forEach(function (e) {
        var on = hl && (e.a === hover || e.b === hover);
        g.globalAlpha = hl ? (on ? 1 : 0.1) : e.soft ? 0.4 : 0.75;
        g.strokeStyle = on ? colors.accent : colors.line;
        g.setLineDash(e.soft ? [3, 4] : []);
        g.beginPath(); g.moveTo(nodes[e.a].px, nodes[e.a].py); g.lineTo(nodes[e.b].px, nodes[e.b].py); g.stroke();
      });
      g.setLineDash([]);
      var showAll = !all;
      nodes.forEach(function (n, i) {
        var lit = !hl || i === hover || adj[hover][i];
        g.globalAlpha = lit ? 1 : 0.2;
        if (n.center) { g.fillStyle = colors[n.kind]; g.globalAlpha = lit ? 0.2 : 0.06; g.beginPath(); g.arc(n.px, n.py, n.r + 6, 0, 6.2832); g.fill(); g.globalAlpha = lit ? 1 : 0.2; }
        g.fillStyle = colors[n.kind];
        g.beginPath(); g.arc(n.px, n.py, n.r, 0, 6.2832); g.fill();
        if (n.center || i === hover) { g.strokeStyle = colors.text; g.lineWidth = 2; g.stroke(); g.lineWidth = 1; }
      });
      g.font = '600 11px Manrope, system-ui, sans-serif';
      g.textAlign = 'center'; g.textBaseline = 'top';
      // labels are placed greedily by importance; one that would cover a node or an earlier label waits for hover
      var placed = nodes.map(function (n) { return { l: n.px - n.r - 2, r: n.px + n.r + 2, t: n.py - n.r - 2, b: n.py + n.r + 2 }; }), order = nodes.map(function (n, i) { return i; }).sort(function (a, b) {
        function rank(i) { return (i === hover ? 1000 : 0) + (nodes[i].center ? 500 : 0) + (hl && adj[hover][i] ? 100 : 0) + (nodes[i].kind === 'note' ? 20 : 0) + nodes[i].deg; }
        return rank(b) - rank(a) || a - b;
      });
      order.forEach(function (i) {
        var n = nodes[i], near = hl && (i === hover || adj[hover][i]);
        if (hl ? !near : !(n.center || showAll || n.deg >= 5)) return;
        var label = short(n.label, i === hover ? 40 : 18), w = g.measureText(label).width + 6, x = clamp(n.px, w / 2 + 2, W - w / 2 - 2), y = Math.min(n.py + n.r + 4, H - 15);
        var box = { l: x - w / 2, r: x + w / 2, t: y - 1, b: y + 14 };
        if (i !== hover && !n.center && placed.some(function (p) { return box.l < p.r && box.r > p.l && box.t < p.b && box.b > p.t; })) return;
        placed.push(box);
        g.globalAlpha = 0.84;
        g.fillStyle = colors.bg;
        g.fillRect(box.l, box.t, w, 15);
        g.globalAlpha = 1;
        g.fillStyle = n.center || i === hover ? colors.text : colors.text2;
        g.fillText(label, x, y + 1);
      });
      g.globalAlpha = 1;
    }
    function size() {
      var r = host.getBoundingClientRect();
      if (!r.width || !r.height) return;
      W = r.width; H = r.height; dpr = window.devicePixelRatio || 1;
      canvas.width = Math.round(W * dpr); canvas.height = Math.round(H * dpr);
      fit(); draw();
    }
    function hit(e) {
      var r = canvas.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top, best = -1, bd = 1e9;
      nodes.forEach(function (n, i) { var d = Math.hypot(n.px - x, n.py - y); if (d < n.r + 8 && d < bd) { bd = d; best = i; } });
      return best;
    }
    canvas.addEventListener('mousemove', function (e) {
      var h = hit(e);
      if (h === pointer) return;
      pointer = h;
      canvas.style.cursor = h >= 0 && nodes[h].kind !== 'person' ? 'pointer' : 'default';
      syncHover();
    });
    canvas.addEventListener('mouseleave', function () { pointer = -1; syncHover(); });
    canvas.addEventListener('click', function (e) {
      var h = hit(e), n = h >= 0 && nodes[h], sh = o.shell || NT.active;
      if (!n || !sh) return;
      // onNode sees the click first; returning false keeps the default (open the note, narrow the list) from running
      if (o.onNode && o.onNode({ kind: n.kind, label: n.label, ref: n.ref, center: !!n.center, degree: n.deg }, e) === false) return;
      if (n.kind === 'note') sh.openNote(n.ref, { newTab: true });
      else if (n.kind === 'tag') sh.setScope('tag:' + n.ref);
      else if (n.kind === 'project') sh.setScope('project:' + n.ref);
    });
    canvas.setAttribute('role', 'img');
    var ro = window.ResizeObserver ? new ResizeObserver(size) : null;
    if (ro) ro.observe(host);
    return {
      canvas: canvas,
      setNote: function (id) { noteId = id; pointer = -1; build(); layout(); hover = markedIndex(); size(); canvas.setAttribute('aria-label', 'Graf powiązań: ' + nodes.length + ' węzłów, ' + edges.length + ' połączeń'); },
      redraw: function () { colors = null; size(); },
      // id: a note id, or 'tag:<id>' / 'project:<id>' / 'person:<id>'; null clears. Returns whether the node is on the map.
      highlight: function (id) { marked = id === undefined ? null : id; pointer = -1; syncHover(); return markedIndex() >= 0; },
      size: function () { return nodes.length; },
      nodes: function () { return nodes; },
      destroy: function () { if (ro) ro.disconnect(); canvas.remove(); }
    };
  }

  // =============================================================================
  // Frame size switch (mockup only): Desktop / Telefon 390, kept in ?view=
  // =============================================================================
  var frames = $$('.screen-frame').filter(function (f) { return !f.hasAttribute('data-view'); });
  function setFrameView(view, push) {
    view = view === 'phone' ? 'phone' : 'desktop';
    frames.forEach(function (f) { f.classList.toggle('phone', view === 'phone'); });
    $$('[data-view-set]').forEach(function (b) { var on = b.getAttribute('data-view-set') === view; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    if (push) {
      try {
        var url = new URL(location.href);
        if (view === 'phone') url.searchParams.set('view', 'phone'); else url.searchParams.delete('view');
        history.replaceState(null, '', url.pathname.split('/').pop() + url.search + url.hash);
      } catch (e) { /* history is unavailable for this origin */ }
    }
    emit('frame', view);
  }
  setFrameView(query.get('view') || (frames[0] && frames[0].getAttribute('data-default-view')) || 'desktop');
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-view-set]');
    if (b) { setFrameView(b.getAttribute('data-view-set'), true); return; }
    // commands placed outside the app (mockup controls in .screen-header) act on the active shell
    var c = e.target.closest && e.target.closest('[data-cmd]');
    // (a button a shell already served may be detached by now, e.g. when its command closed the popover it sat in)
    if (c && !e.ntCommand && c.isConnected && !c.closest('.app')) { run(c.getAttribute('data-cmd'), c.getAttribute('data-arg') || undefined, e); return; }
    // keep the frame size when moving between the screens of this set
    var a = e.target.closest && e.target.closest('a[href]');
    if (a && frames[0] && frames[0].classList.contains('phone') && /^n\d\d-[\w-]+\.html$/.test(a.getAttribute('href'))) a.setAttribute('href', a.getAttribute('href') + '?view=phone');
  });

  // =============================================================================
  // Public object, commands, global keys
  // =============================================================================
  var NT = window.NT = {
    shells: [], active: null,
    initShell: function (root) {
      if (root.__nt) return root.__nt;
      var S = createShell(root, NT.shells.length);
      root.__nt = S;
      NT.shells.push(S);
      if (!NT.active) NT.active = S;
      return S;
    },
    on: function (name, fn) { (listeners[name] = listeners[name] || []).push(fn); },
    off: function (name, fn) { listeners[name] = (listeners[name] || []).filter(function (f) { return f !== fn; }); },
    registerCommand: registerCommand, run: run,
    registerRow: function (type, def) { ROWS[type] = def; },
    renderNote: renderNote, toMarkdown: toMarkdown, sourceHtml: sourceHtml, miniGraph: miniGraph, setFrameView: function (v) { setFrameView(v, true); },
    place: function (el, anchor, opts) {
      var host = el.closest('.nt-layer') || el.offsetParent || doc.body;
      placeIn(host, el, anchor && anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : anchor, opts);
    },
    resetLayout: function () { store.clear(); location.reload(); },
    esc: esc, fold: fold, icon: icon, kbd: kbd, plural: plural, fuzzy: fuzzy, highlight: highlight, VList: VList
  };
  ['openNote', 'closeTab', 'newNote', 'setMode', 'toggleSide', 'toggleCtx', 'setFocus', 'setZone', 'setView', 'setCtxTab', 'setScope', 'search', 'openPalette', 'closePalette',
    'toast', 'confirm', 'openMenu', 'closeMenu', 'openWindow', 'closeWindow', 'setSaveState', 'setIndexState', 'setOnline', 'touch', 'renderCtx', 'refreshCounts', 'refreshNoteHead', 'setProjects', 'exec', 'wrapSelection',
    'activateTab', 'toggleNav', 'setSideLayout', 'newFolder', 'moveNote', 'addTag', 'fitMeta', 'setUnsentNotice'].forEach(function (name) {
    NT[name] = function () { return NT.active ? NT.active[name].apply(NT.active, arguments) : undefined; };
  });
  // Live co-editing demo of one shell: cfg.shell or the argument picks it, the active shell is the default.
  NT.collab = {
    start: function (cfg) { var S = (cfg && cfg.shell) || NT.active; return S ? S.collab.start(cfg) : false; },
    stop: function (shell) { var S = shell || NT.active; if (S) S.collab.stop(); },
    restart: function (shell) { var S = shell || NT.active; return S ? S.collab.restart() : false; },
    running: function (shell) { var S = shell || NT.active; return S ? S.collab.running() : false; },
    people: function (shell) { var S = shell || NT.active; return S ? S.collab.people() : []; },
    noteId: function (shell) { var S = shell || NT.active; return S ? S.collab.noteId() : null; },
    colorOf: function (id) { return NT.active ? NT.active.collab.colorOf(id) : 1; }
  };

  function note(S) { return S.active && D.note(S.active); }
  registerCommand('note.new', { title: 'Nowa notatka', icon: 'plus', run: function (S) { S.newNote(); } });
  registerCommand('panel.side', { title: 'Pokaż lub ukryj panel boczny', icon: 'panel-left', kbd: 'Mod+\\', run: function (S) { S.toggleSide(); } });
  registerCommand('panel.ctx', { title: 'Pokaż lub ukryj panel kontekstu', icon: 'panel-right', kbd: 'Mod+Shift+\\', run: function (S) { S.toggleCtx(); } });
  registerCommand('side.layout', { title: 'Lista notatek: obok drzewka albo pod drzewkiem', icon: 'layout-columns', run: function (S) {
    var to = S.sideLayout() === 'columns' ? 'stacked' : 'columns';
    if (S.setSideLayout(to) === to || to === 'stacked') return;
    // two columns were asked for but do not fit: the context panel gives way when that is enough
    var ctxOpen = S.root.getAttribute('data-ctx') === 'open' && S.bp === 'wide';
    if (ctxOpen) S.toggleCtx(false);
    if (S.root.getAttribute('data-side-layout') === 'columns') S.toast('Lista obok drzewka: panel kontekstu zwinięty, żeby edytor miał miejsce.', { icon: 'layout-columns', undo: function () { S.toggleCtx(true); } });
    else { if (ctxOpen) S.toggleCtx(true); S.toast('Za mało miejsca na listę obok drzewka. Układ włączy się sam, gdy okno będzie szersze.', { tone: 'info', icon: 'info' }); }
  } });
  registerCommand('folder.new', { title: 'Nowy folder', icon: 'folder', run: function (S) { S.newFolder(); } });
  registerCommand('tag.add', { title: 'Dodaj tag do notatki', icon: 'hash', run: function (S, arg, ev) { S.addTagPop(ev && ev.target && ev.target.closest ? ev.target.closest('[data-cmd="tag.add"]') : null); } });
  registerCommand('focus.toggle', { title: 'Tryb skupienia (Esc wychodzi)', icon: 'focus', run: function (S) { S.setFocus(); } });
  registerCommand('mode.notatki', { title: 'Przejdź do: Notatki', icon: 'note', run: function (S) { S.setMode('notatki'); } });
  registerCommand('mode.szukaj', { title: 'Przejdź do: Szukaj', icon: 'search', run: function (S) { S.setMode('szukaj'); } });
  registerCommand('mode.graf', { title: 'Przejdź do: Graf', icon: 'graph', run: function (S) { S.setMode('graf'); } });
  registerCommand('mode.udostepnione', { title: 'Przejdź do: Udostępnione mi', icon: 'inbox', run: function (S) { S.setMode('udostepnione'); } });
  registerCommand('mode.kosz', { title: 'Przejdź do: Kosz', icon: 'trash', run: function (S) { S.setMode('kosz'); } });
  registerCommand('note.pin', { title: 'Przypnij lub odepnij notatkę', icon: 'pin', run: function (S) {
    var n = note(S);
    if (!n) return;
    n.pinned = !n.pinned;
    S.lists.forEach(function (l) { l.compute(true); });
    S.refreshCounts();
    $$('[data-cmd="note.pin"]', S.root).forEach(function (b) { b.classList.toggle('on', n.pinned); b.setAttribute('data-tip', n.pinned ? 'Odepnij' : 'Przypnij'); });
    S.toast(n.pinned ? 'Przypięto: ' + titleOf(n) : 'Odpięto: ' + titleOf(n), { icon: 'pin', undo: function () { run('note.pin', undefined, null, S); } });
  } });
  registerCommand('note.copylink', { title: 'Kopiuj link do notatki', icon: 'link', run: function (S) {
    var n = note(S);
    if (!n) return;
    var url = 'notatki/' + n.id;
    if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(url).catch(function () { /* clipboard blocked on file:// */ });
    S.toast('Skopiowano link: ' + url, { icon: 'copy' });
  } });
  registerCommand('note.export', { title: 'Eksportuj notatkę do pliku .md', icon: 'download', run: function (S) {
    var n = note(S), bodyEl = $('[data-nt="body"]', S.root);
    if (!n || !bodyEl) return;
    var a = doc.createElement('a'), name = (fold(titleOf(n)).replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'notatka') + '.md';
    a.href = URL.createObjectURL(new Blob(['# ' + titleOf(n) + '\n\n' + toMarkdown(bodyEl) + '\n'], { type: 'text/markdown' }));
    a.download = name;
    a.click();
    URL.revokeObjectURL(a.href);
    S.toast('Wyeksportowano: ' + name, { icon: 'download' });
  } });
  registerCommand('note.move', { title: 'Przenieś notatkę do folderu', palette: false, run: function (S, folder) { var n = note(S); if (n && folder) S.moveNote(n, folder); } });
  registerCommand('note.trash', { title: 'Przenieś notatkę do kosza', icon: 'trash', run: function (S) { var n = note(S); if (n) S.trashNote(n); } });
  registerCommand('note.restore', { title: 'Przywróć notatkę z kosza', palette: false, run: function (S) { var n = note(S); if (n) S.restoreNote(n); } });
  registerCommand('trash.empty', { title: 'Opróżnij kosz', icon: 'trash', run: function (S) {
    var list = D.notes.filter(function (n) { return n.trashed; });
    if (!list.length) { S.toast('Kosz jest już pusty.', { tone: 'info', icon: 'info' }); return; }
    S.confirm({ title: 'Opróżnić kosz?', text: list.length + ' ' + plural(list.length, 'notatka zniknie', 'notatki znikną', 'notatek zniknie') + ' trwale, razem z historią wersji i załącznikami. Tej operacji nie można cofnąć.', ok: 'Opróżnij kosz', danger: true, icon: 'trash',
      onOk: function () { S.purgeNotes(list); S.toast('Kosz opróżniony.', { icon: 'trash', tone: 'warn' }); } });
  } });
  registerCommand('tab.close', { title: 'Zamknij kartę', icon: 'x', run: function (S) { S.closeTab(); } });
  registerCommand('view.visual', { title: 'Widok: wizualny', icon: 'type', run: function (S) { S.setView('visual'); } });
  registerCommand('view.source', { title: 'Widok: źródło markdown', icon: 'code', run: function (S) { S.setView('source'); } });
  registerCommand('view.read', { title: 'Widok: czytanie', icon: 'book', run: function (S) { S.setView('read'); } });
  registerCommand('list.pinnedFirst', { title: 'Lista: przypięte na górze', palette: false, run: function (S) { var l = S.listByName.main; if (l) { l.pinnedFirst = !l.pinnedFirst; l.compute(); } } });
  registerCommand('go.share', { title: 'Udostępnij notatkę', icon: 'share', href: 'n06-udostepnianie.html' });
  registerCommand('go.history', { title: 'Historia wersji', icon: 'history', href: 'n08-historia.html' });
  registerCommand('go.dictate', { title: 'Dyktuj do notatki', icon: 'mic', href: 'n03-dyktowanie.html' });
  registerCommand('go.graph', { title: 'Otwórz pełny graf', icon: 'graph', href: 'n04-graf.html' });
  registerCommand('frame.toggle', { title: 'Mockup: przełącz ramkę Desktop / Telefon 390', icon: 'phone', run: function (S) { setFrameView(S.frame && S.frame.classList.contains('phone') ? 'desktop' : 'phone', true); } });
  registerCommand('layout.reset', { title: 'Mockup: przywróć domyślny układ i karty', icon: 'refresh', run: function () { NT.resetLayout(); } });

  // Editor commands used by the toolbar; N02 may replace any of them with NT.registerCommand.
  var EXEC = { 'fmt.undo': 'undo', 'fmt.redo': 'redo', 'fmt.bold': 'bold', 'fmt.italic': 'italic', 'fmt.underline': 'underline', 'fmt.strike': 'strikeThrough', 'fmt.ul': 'insertUnorderedList', 'fmt.ol': 'insertOrderedList', 'fmt.indent': 'indent', 'fmt.outdent': 'outdent', 'ins.hr': 'insertHorizontalRule' };
  Object.keys(EXEC).forEach(function (id) { registerCommand(id, { title: id, palette: false, run: function (S) { S.exec(EXEC[id]); } }); });
  registerCommand('fmt.block', { title: 'Styl akapitu', palette: false, run: function (S, arg) { S.exec('formatBlock', '<' + ({ p: 'p', h1: 'h1', h2: 'h2', h3: 'h3', quote: 'blockquote', code: 'pre' }[arg] || 'p') + '>'); } });
  registerCommand('fmt.mark', { title: 'Wyróżnienie', palette: false, run: function (S) { S.wrapSelection('mark', null, 'mark'); } });
  registerCommand('fmt.size', { title: 'Rozmiar tekstu', palette: false, run: function (S, arg) { if (arg === 'm' || !arg) S.wrapSelection(null, null, '[data-size]'); else S.wrapSelection('span', { 'data-size': arg }, '[data-size]'); } });
  registerCommand('fmt.color', { title: 'Kolor tekstu', palette: false, run: function (S, arg) { if (!arg || arg === 'none') S.wrapSelection(null, null, '[data-color]'); else S.wrapSelection('span', { 'data-color': arg }, '[data-color]'); } });
  registerCommand('fmt.tasks', { title: 'Lista zadań', palette: false, run: function (S) {
    var bodyEl = $('[data-nt="body"]', S.root);
    function ul() { var s = window.getSelection(), nd = s.anchorNode; if (!nd) return null; if (nd.nodeType === 3) nd = nd.parentNode; var u = nd.closest('ul'); return u && bodyEl.contains(u) ? u : null; }
    if (!bodyEl || !bodyEl.isContentEditable) return;
    var list = ul();
    if (list && list.classList.contains('nt-tasks')) { list.classList.remove('nt-tasks'); $$('li', list).forEach(function (li) { li.removeAttribute('data-checked'); }); }
    else { if (!list) { S.exec('insertUnorderedList'); list = ul(); } if (list) { list.classList.add('nt-tasks'); $$(':scope > li', list).forEach(function (li) { if (!li.hasAttribute('data-checked')) li.setAttribute('data-checked', 'false'); }); } }
    S.onSelection();
    S.touch();
  } });
  registerCommand('ins.table', { title: 'Wstaw tabelę', palette: false, run: function (S) {
    S.exec('insertHTML', '<div class="nt-table-wrap"><table><thead><tr><th>Kolumna 1</th><th>Kolumna 2</th><th>Kolumna 3</th></tr></thead><tbody><tr><td><br></td><td><br></td><td><br></td></tr><tr><td><br></td><td><br></td><td><br></td></tr></tbody></table></div><p><br></p>');
  } });
  registerCommand('ins.callout', { title: 'Wstaw blok wyróżniony', palette: false, run: function (S) {
    S.exec('insertHTML', '<aside class="nt-callout" data-kind="info"><div class="nt-callout-title">Uwaga</div><p>Treść bloku wyróżnionego.</p></aside><p><br></p>');
  } });

  doc.addEventListener('selectionchange', function () { if (NT.active) NT.active.onSelection(); });
  doc.addEventListener('pointerdown', function (e) {
    NT.shells.forEach(function (S) {
      if (S.app.contains(e.target)) NT.active = S;
      if (!e.target.closest('.tf-menu, .nt-tb-pop, [data-nt-menu], .nt-tb-more')) S.closeMenu();
    });
  }, true);
  doc.addEventListener('keydown', function (e) {
    var S = NT.active;
    if (!S) return;
    var mod = e.metaKey || e.ctrlKey;
    if (mod && !e.altKey && !e.shiftKey && (e.key === 'k' || e.key === 'K')) { e.preventDefault(); if (S.isPaletteOpen()) S.closePalette(); else S.openPalette(); return; }
    if (mod && !e.altKey && (e.code === 'Backslash' || e.key === '\\' || e.key === '|')) { e.preventDefault(); if (e.shiftKey) S.toggleCtx(); else S.toggleSide(); return; }
    if (e.key === 'Escape' && S.escape()) { e.preventDefault(); e.stopPropagation(); return; }
    var m = e.target.closest && e.target.closest('.tf-menu');
    if (m && !e.target.matches('input, textarea') && (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Home' || e.key === 'End')) {
      e.preventDefault();
      var items = $$('button, a', m), i = items.indexOf(doc.activeElement);
      items[e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : (i + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length].focus();
    } else if (m && e.key === 'Tab') S.closeMenu();
  }, true);

  $$('.nt-shell').forEach(function (root) { NT.initShell(root); });
})();
