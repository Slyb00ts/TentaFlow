// ===== File: n03.js - dictation in the editor (N03): dock, deterministic scenario with hypothesis, committed sentences and voice commands, waveform, scenes =====
//
// Classic script, no dependencies, works from file://. Load after shared/notatki.js and shared/n02.js (the working editor:
// N2.commit keeps undo and the save indicator on the normal path).
//
// No microphone is opened. The level ring and the waveform are drawn from a fixed pseudo-signal and the text comes from SCRIPT,
// so the screen behaves the same on every load. The scenario runs on its own clock, advanced by animation frames:
// pause and "hold" simply stop the clock, a scene is a jump of the clock to a known moment.
//
// Dictated text enters the note at an insertion mark, an element inside the prose, never at the user's caret.
// Typing elsewhere and dictation therefore cannot overwrite each other (plan 7.6).
//
// PUBLIC SURFACE: window.N3 = { play(), hold(), pause(), stop(), undo(), scene(name), state() }
//   state() -> 'off' | 'listening' | 'recognizing' | 'command' | 'paused' | 'denied'
// Commands: dict.toggle (toolbar microphone), dict.start, dict.pause, dict.stop, dict.undo, dict.retry, dict.kbd, n3.play, n3.hold
// MARKUP HOOKS
//   [data-n3="dock|state|time|wave|ring|pause|undo|tbmic"]   parts of the dock and the toolbar microphone
//   [data-n3-hint="nowy akapit"]                             command hint, lit when that command is recognised
//   .screen-header [data-n3-scene="slucha|rozpoznaje|komenda|pauza|brak"]   mockup-only state switch, mirrored in ?scene=
//   .nt-editor[data-kbd="on|off"]                            phone only: the drawn keyboard under the dock
(function () {
  'use strict';

  var NT = window.NT, N2 = window.N2, D = window.NT_DATA, doc = document;
  var S = NT && NT.active;
  if (!S || !N2) return;
  var root = S.root, body = N2.body, editor = root.querySelector('.nt-editor'), dock = root.querySelector('[data-n3="dock"]');
  if (!dock || !editor) return;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var query = new URLSearchParams(location.search);
  var esc = NT.esc, icon = NT.icon;

  function $(sel, el) { return (el || doc).querySelector(sel); }
  function $$(sel, el) { return Array.prototype.slice.call((el || doc).querySelectorAll(sel)); }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  var ui = { state: $('[data-n3="state"]', dock), time: $('[data-n3="time"]', dock), wave: $('[data-n3="wave"]', dock), ring: $('[data-n3="ring"]', dock), pause: $('[data-n3="pause"]', dock), undo: $('[data-n3="undo"]', dock), mic: $('[data-n3="tbmic"]', root) };

  // =============================================================================
  // 1. Note and script
  // =============================================================================
  var NOTE = 'n-dziennik';
  function wl(id) { var n = D.note(id); return '<a class="nt-wikilink" data-note="' + id + '">' + esc(n ? n.title : id) + '</a>'; }
  function baseHtml() {
    return '<p class="nt-lead">Środa. Dzień pod znakiem pilota i pytań do przetargu.</p>' +
      '<h2>Po rozmowie o dostępach</h2>' +
      '<p>Krótka rozmowa z <span class="nt-mention" data-person="kw">@Karolina Wójcik</span> przed startem pilota (' + wl('n-onboarding') + ').</p>' +
      '<h2>Do zrobienia dziś</h2>' +
      '<ul class="nt-tasks"><li data-checked="true">Przejrzeć wyniki nocnego importu</li><li data-checked="true">Odpisać Tomaszowi w sprawie pisma z pytaniami</li>' +
      '<li data-checked="false">Dopisać dwa pomysły do ' + wl('n-edytor') + '</li></ul>' +
      '<h2>Notatki z dnia</h2>' +
      '<ul><li>Import 1 200 plików ofertowych przeszedł w 14 minut, bez błędów.</li>' +
      '<li><span class="nt-mention" data-person="mz">@Marta Zielińska</span> zgłasza, że indeksowanie załączników czeka w kolejce dłużej niż treść notatek.</li>' +
      '<li>Limit sesji rozstrzygną testy opisane w ' + wl('n-vllm') + '.</li></ul>' +
      '<p><br></p>';
  }
  // say = what the recogniser hears word by word (lower case, no punctuation), text = the committed sentence.
  // heard = a word first recognised wrongly and corrected when the next one arrives, as a growing hypothesis does.
  var SCRIPT = [
    { say: 'karolina potwierdziła że konta dla pierwszej grupy są gotowe', heard: { 3: 'konto' }, text: 'Karolina potwierdziła, że konta dla pierwszej grupy są gotowe.' },
    { say: 'zostaje nadać uprawnienia do projektu wdrożenie euvic', heard: { 2: 'uprawnienie' }, text: 'Zostaje nadać uprawnienia do projektu Wdrożenie Euvic.' },
    { cmd: 'nowy akapit' },
    { say: 'do piątku trzeba zrobić trzy rzeczy', text: 'Do piątku trzeba zrobić trzy rzeczy:' },
    { cmd: 'lista' },
    { say: 'sprawdzić role w grupie zespół platformy ai', text: 'Sprawdzić role w grupie Zespół Platformy AI.' },
    { say: 'wysłać zaproszenia do pierwszej grupy', heard: { 1: 'zaproszenie' }, text: 'Wysłać zaproszenia do pierwszej grupy.' },
    { say: 'umówić szkolenie na przyszły tydzień', text: 'Umówić szkolenie na przyszły tydzień.' },
    { cmd: 'zakończ dyktowanie' }
  ];
  // Timeline: one event per heard word, then the commit (or the command) after a short silence.
  function build() {
    var t = 900, ev = [], seg = [], lastCommit = 0;
    SCRIPT.forEach(function (s, si) {
      var words = (s.say || s.cmd).split(' '), from = t;
      words.forEach(function (w, wi) {
        t += 150 + w.length * 26;
        ev.push({ t: t, type: 'hypo', s: si, w: wi, text: words.slice(0, wi + 1).map(function (x, i) { return i === wi && s.heard && s.heard[i] ? s.heard[i] : x; }).join(' ') });
      });
      seg.push([from + 80, t + 140]);
      t += 430;
      ev.push(s.cmd ? { t: t, type: 'cmd', s: si, name: s.cmd } : { t: t, type: 'commit', s: si, text: s.text });
      if (!s.cmd) lastCommit = t;
      t += s.cmd ? 760 : 520;
    });
    return { ev: ev, seg: seg, lastCommit: lastCommit };
  }
  var TL = build();
  function timeOf(type, si, wi) {
    for (var i = 0; i < TL.ev.length; i++) { var e = TL.ev[i]; if (e.type === type && e.s === si && (wi === undefined || e.w === wi)) return e.t; }
    return 0;
  }

  // =============================================================================
  // 2. Session state and the insertion mark
  // =============================================================================
  var ses = null, denied = false, sig = 0, raf = 0, lastNow = 0;
  var MARK = '[data-n3-mark]';
  function mark() { return $(MARK, body); }
  function newMark() {
    var m = doc.createElement('span');
    m.className = 'n3-mark';
    m.setAttribute('data-n3-mark', '');
    m.setAttribute('data-transient', '');
    m.setAttribute('contenteditable', 'false');
    m.innerHTML = '<span class="nt-hypo"></span><i class="n3-caret"></i>';
    return m;
  }
  function defaultSpot() {
    var h = $('h2', body), p = h && h.nextElementSibling;
    if (p && p.tagName === 'P') return p;
    p = doc.createElement('p');
    body.appendChild(p);
    return p;
  }
  function into(blk, m) {
    // the mark keeps the line open, a placeholder <br> would push it to a second line
    var br = blk.lastChild && blk.lastChild.nodeName === 'BR' ? blk.lastChild : null;
    if (br) br.remove();
    blk.appendChild(m);
  }
  function placeMark(r) {
    $$(MARK, body).forEach(function (m) { m.remove(); });
    var m = newMark(), at = r && (r.startContainer.nodeType === 1 ? r.startContainer : r.startContainer.parentNode);
    if (at && at !== body && !at.closest('pre, figure, .nt-callout-title, [contenteditable="false"]')) {
      r = r.cloneRange();
      r.collapse(false);
      r.insertNode(m);
      if (m.nextSibling && m.nextSibling.nodeName === 'BR' && !m.nextSibling.nextSibling) m.nextSibling.remove();
    } else into(defaultSpot(), m);
    return m;
  }
  // The user removed the paragraph with the mark, or undo went back before the session: dictation continues at the end.
  function recover() {
    var p = doc.createElement('p'), m = newMark();
    body.appendChild(p);
    p.appendChild(m);
    ses.listMode = false;
    ses.needItem = false;
    return m;
  }
  function needsSpace(m) {
    var prev = m.previousSibling;
    while (prev && prev.nodeType === 3 && !prev.data) prev = prev.previousSibling;
    var t = prev ? prev.textContent : '';
    return !!t && !/\s$/.test(t);
  }
  function nextItem(m) {
    var li = m.closest('li');
    if (!li) return;
    var item = doc.createElement('li');
    li.after(item);
    item.appendChild(m);
  }
  // The view follows the mark only while the user is not working in the note; a caret in the note is never scrolled away.
  function follow(m) { if (!body.contains(doc.activeElement)) N2.scrollTo(m); }
  function setHypo(text) {
    var m = mark() || recover();
    if (text && ses.listMode && ses.needItem) { nextItem(m); ses.needItem = false; }
    ses.hypo = text;
    m.firstChild.textContent = text ? (needsSpace(m) ? ' ' : '') + text : '';
    follow(m);
  }
  // A committed sentence is plain text in the note; its highlight is drawn above the prose and only fades (opacity).
  function flash(node, from) {
    if (reduce) return;
    var r = doc.createRange();
    r.setStart(node, from);
    r.setEnd(node, node.data.length);
    var B = N2.bodyBox(), rects = r.getClientRects();
    for (var i = 0; i < rects.length; i++) {
      var f = doc.createElement('div'), q = rects[i];
      f.className = 'n3-flash';
      f.style.left = Math.round(q.left - B.left - 2) + 'px';
      f.style.top = Math.round(q.top - B.top) + 'px';
      f.style.width = Math.round(q.width + 4) + 'px';
      f.style.height = Math.round(q.height) + 'px';
      f.addEventListener('animationend', function () { this.remove(); });
      N2.overlay.appendChild(f);
    }
  }
  function commitText(text, quiet) {
    var m = mark() || recover();
    if (ses.listMode && ses.needItem) nextItem(m);
    var lead = needsSpace(m) ? ' ' : '', node = doc.createTextNode(lead + text);
    m.before(node);
    m.firstChild.textContent = '';
    ses.hypo = '';
    ses.commits.push(text);
    ses.needItem = ses.listMode;
    if (quiet) return;
    flash(node, lead.length);
    N2.commit();
  }
  function command(name, at, quiet) {
    var m = mark() || recover(), blk = N2.topOf(m);
    m.firstChild.textContent = '';
    ses.hypo = '';
    ses.hit = name;
    ses.hitUntil = at + 1700;
    if (name === 'nowy akapit') {
      var p = doc.createElement('p');
      blk.after(p);
      p.appendChild(m);
      ses.listMode = false;
      ses.needItem = false;
    } else if (name === 'lista') {
      var ul = doc.createElement('ul'), li = doc.createElement('li');
      ul.appendChild(li);
      li.appendChild(m);
      // an empty paragraph opened by "nowy akapit" turns into the list instead of staying above it
      if (blk.tagName === 'P' && !blk.textContent.trim()) blk.replaceWith(ul); else blk.after(ul);
      ses.listMode = true;
      ses.needItem = false;
    } else if (name === 'zakończ dyktowanie') { finish(); return; }
    if (!quiet) N2.commit();
  }
  function apply(e, quiet) {
    if (e.type === 'hypo') setHypo(e.text);
    else if (e.type === 'commit') commitText(e.text, quiet);
    else command(e.name, e.t, quiet);
  }

  // =============================================================================
  // 3. Dock: state, clock, level ring, waveform
  // =============================================================================
  var LABEL = { listening: 'Słucha', recognizing: 'Rozpoznaje', command: 'Komenda', paused: 'Pauza' };
  var tone = null, shown = {};
  function state() {
    if (denied) return 'denied';
    if (!ses) return 'off';
    if (ses.paused) return 'paused';
    if (ses.clock < ses.hitUntil) return 'command';
    return ses.hypo ? 'recognizing' : 'listening';
  }
  function setText(key, el, text) { if (shown[key] !== text) { shown[key] = text; el.textContent = text; } }
  function render() {
    var st = state();
    if (shown.st !== st) {
      shown.st = st;
      dock.setAttribute('data-state', st);
      editor.setAttribute('data-n3', st);
      if (LABEL[st]) ui.state.textContent = LABEL[st];
      ui.pause.innerHTML = icon(st === 'paused' ? 'play' : 'pause') + '<span class="n3-lbl">' + (st === 'paused' ? 'Wznów' : 'Pauza') + '</span>';
      ui.pause.setAttribute('aria-label', st === 'paused' ? 'Wznów dyktowanie' : 'Wstrzymaj dyktowanie');
      $('.n3-mic', dock).setAttribute('aria-label', st === 'paused' ? 'Wznów dyktowanie' : 'Wstrzymaj dyktowanie');
      $$('[data-cmd="n3.hold"]').forEach(function (b) { b.disabled = !ses; });
    }
    if (!ses) return;
    if (ses.held && st !== 'paused') editor.setAttribute('data-n3', 'held'); else editor.setAttribute('data-n3', st);
    var sec = Math.floor(ses.clock / 1000), hit = st === 'command' ? ses.hit : '';
    setText('time', ui.time, ('0' + Math.floor(sec / 60)).slice(-2) + ':' + ('0' + sec % 60).slice(-2));
    if (shown.hit !== hit) {
      shown.hit = hit;
      $$('[data-n3-hint]', dock).forEach(function (h) { h.classList.toggle('is-hit', h.getAttribute('data-n3-hint') === hit); });
    }
    var can = ses.commits.length > 0;
    if (shown.undo !== can) { shown.undo = can; ui.undo.setAttribute('aria-disabled', can ? 'false' : 'true'); }
  }
  function speaking(t) {
    for (var i = 0; i < TL.seg.length; i++) if (t >= TL.seg[i][0] && t <= TL.seg[i][1]) return true;
    return false;
  }
  // Deterministic pseudo-signal: three detuned sines under a slow syllable envelope; a low noise floor between sentences.
  function level(t, speak) {
    var v = Math.abs(Math.sin(t * 0.021) * 0.6 + Math.sin(t * 0.047 + 0.7) * 0.3 + Math.sin(t * 0.113 + 2.1) * 0.1);
    if (!speak) return 0.05 + v * 0.05;
    return clamp(0.2 + v * (0.55 + 0.45 * Math.sin(t * 0.0093) * Math.sin(t * 0.0031 + 1.3)) * 0.95, 0, 1);
  }
  function draw() {
    var c = ui.wave, w = c.clientWidth, h = c.clientHeight;
    if (!w || !ses) return;
    var dpr = Math.min(2, window.devicePixelRatio || 1), g = c.getContext('2d'), n = Math.floor(w / 4), quiet = ses.paused;
    if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) { c.width = Math.round(w * dpr); c.height = Math.round(h * dpr); }
    if (!tone) { var cs = getComputedStyle(dock); tone = { bar: cs.getPropertyValue('--k-note').trim(), now: cs.getPropertyValue('--accent-2').trim(), idle: cs.getPropertyValue('--text-3').trim() }; }
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, h);
    for (var i = 0; i < n; i++) {
      // the newest sample is on the right; older ones scroll to the left and fade
      var age = (n - 1 - i) * 42, a = quiet ? 0.05 : level(sig - age, speaking(ses.clock - age)), bh = Math.max(2, a * (h - 4));
      g.globalAlpha = 0.3 + 0.7 * (i / n);
      g.fillStyle = quiet ? tone.idle : i > n - 4 ? tone.now : tone.bar;
      g.fillRect(i * 4, (h - bh) / 2, 2, bh);
    }
    var lvl = quiet ? 0 : level(sig, speaking(ses.clock));
    ui.ring.style.transform = 'scale(' + (1 + lvl * 0.42).toFixed(3) + ')';
    ui.ring.style.opacity = (0.18 + lvl * 0.62).toFixed(2);
  }
  function frame(now) {
    raf = 0;
    if (!ses) return;
    var dt = lastNow ? Math.min(100, now - lastNow) : 0;
    lastNow = now;
    if (!ses.paused) sig += dt;
    if (!ses.paused && !ses.held) {
      ses.clock += dt;
      while (ses && ses.cursor < TL.ev.length && TL.ev[ses.cursor].t <= ses.clock) apply(TL.ev[ses.cursor++], false);
      if (!ses) return;
    }
    render();
    draw();
    raf = requestAnimationFrame(frame);
  }
  // With reduced motion nothing runs on frames: the picture is drawn once after every change.
  function loop() {
    render();
    if (reduce) { draw(); return; }
    if (!raf) { lastNow = 0; raf = requestAnimationFrame(frame); }
  }

  // =============================================================================
  // 4. Session lifecycle
  // =============================================================================
  function showDock() {
    dock.classList.remove('is-leaving');
    dock.hidden = false;
    shown = {};
  }
  function leaveDock(toMic) {
    if (dock.hidden) return;
    if (reduce || !toMic || !ui.mic || !ui.mic.getClientRects().length) { dock.hidden = true; return; }
    // the dock collapses into the toolbar microphone
    var a = dock.getBoundingClientRect(), b = ui.mic.getBoundingClientRect();
    dock.style.setProperty('--n3-dx', Math.round(b.left + b.width / 2 - (a.left + a.width / 2)) + 'px');
    dock.style.setProperty('--n3-dy', Math.round(b.top + b.height / 2 - (a.top + a.height / 2)) + 'px');
    dock.classList.add('is-leaving');
    dock.addEventListener('animationend', function () {
      if (!dock.classList.contains('is-leaving')) return;
      dock.hidden = true;
      dock.classList.remove('is-leaving');
      ui.mic.classList.add('is-ping');
    }, { once: true });
  }
  function micState(on) {
    if (!ui.mic) return;
    ui.mic.classList.toggle('on', on);
    ui.mic.setAttribute('aria-pressed', on ? 'true' : 'false');
    ui.mic.setAttribute('data-tip', on ? 'Zakończ dyktowanie' : 'Dyktuj · transkrypcja lokalna');
  }
  if (ui.mic) ui.mic.addEventListener('animationend', function () { ui.mic.classList.remove('is-ping'); });
  // Removes the mark; an item or a paragraph that held nothing but the mark does not stay behind as an empty bullet.
  function dropMark() {
    $$(MARK, body).forEach(function (m) {
      var blk = m.parentNode;
      m.remove();
      if (blk === body || blk.textContent.trim()) return;
      if (blk.tagName === 'LI' && blk.parentNode.children.length > 1) blk.remove();
      else if (!blk.querySelector('br')) blk.appendChild(doc.createElement('br'));
    });
  }
  function start(o) {
    o = o || {};
    if (ses) { ses = null; dropMark(); }
    denied = false;
    if (o.fresh) {
      S.closeMenu();
      if (S.isPaletteOpen()) S.closePalette(true);
      if (root.getAttribute('data-mode') !== 'notatki') S.setMode('notatki');
      S.setView('visual');
      N2.load(NOTE, baseHtml());
    } else if (!body.isContentEditable) S.setView('visual');
    if (!body.isContentEditable) { S.toast('Tej notatki nie możesz edytować, więc nie da się do niej dyktować.', { tone: 'info', icon: 'info' }); return; }
    N2.flush();
    placeMark(o.fresh ? null : N2.range());
    ses = { note: S.active, clock: 0, cursor: 0, paused: !!o.pause, held: !!o.hold, listMode: false, needItem: false, commits: [], hit: '', hitUntil: 0, hypo: '' };
    // a scene is the same scenario, moved to a known moment without the intermediate frames
    while (ses && ses.cursor < TL.ev.length && TL.ev[ses.cursor].t <= (o.at || 0)) apply(TL.ev[ses.cursor++], true);
    if (!ses) return;
    ses.clock = o.at || 0;
    // a scene starts with sentences already in the note: they are its stored content, not a pending edit
    if (o.fresh) { N2.resetHistory(); if (o.at) D.setContent(ses.note, withoutMark(body.innerHTML)); } else N2.commit();
    showDock();
    micState(true);
    // after the dock (and on a phone the keyboard) took its room, the mark must still be in view
    if (mark()) N2.scrollTo(mark());
    N2.refresh();
    loop();
  }
  function finish(o) {
    if (!ses) return;
    var n = ses.commits.length, gone = o && o.gone;
    ses = null;
    if (raf) { cancelAnimationFrame(raf); raf = 0; }
    if (!gone) { dropMark(); N2.commit(); }
    micState(false);
    leaveDock(!gone);
    render();
    if (!gone) S.toast(n ? 'Dyktowanie zakończone - ' + n + ' ' + NT.plural(n, 'zdanie', 'zdania', 'zdań') + ' w notatce' : 'Dyktowanie zakończone', { icon: 'mic' });
  }
  function pause() {
    if (!ses) return;
    ses.paused = !ses.paused;
    if (!ses.paused) ses.held = false;
    loop();
  }
  function hold() {
    if (!ses) return;
    ses.held = true;
    loop();
  }
  function undoSentence() {
    if (!ses || !ses.commits.length) return;
    var text = ses.commits.pop(), m = mark(), node = m && m.previousSibling, li = m && m.closest('li');
    N2.flush();
    if (node && node.nodeType === 3 && node.data.slice(-text.length) === text) {
      node.data = node.data.slice(0, -text.length).replace(/\s+$/, '');
      if (!node.data) node.remove();
    } else {
      // the user edited around it: the sentence is looked up anywhere in the note
      var w = doc.createTreeWalker(body, NodeFilter.SHOW_TEXT, null), n, found = null;
      while ((n = w.nextNode())) if (n.data.indexOf(text) >= 0) found = n;
      if (!found) { S.toast('Tego zdania nie ma już w notatce.', { tone: 'info', icon: 'info' }); loop(); return; }
      found.data = found.data.replace(text, '').replace(/\s{2,}/g, ' ');
    }
    // the emptied list item is reused by the next sentence
    if (ses.listMode && li && !li.textContent.trim()) ses.needItem = false;
    N2.commit();
    loop();
  }
  function showDenied() {
    if (ses) { ses = null; dropMark(); }
    if (raf) { cancelAnimationFrame(raf); raf = 0; }
    S.setView('visual');
    N2.load(NOTE, baseHtml());
    denied = true;
    micState(false);
    showDock();
    render();
  }
  function closeDenied() { denied = false; leaveDock(false); render(); }

  // A different note on screen ends the session (a wiki-link click opens its note in a new tab, for instance).
  NT.on('note:open', function (n, sh) { if (sh === S && ses && S.active !== ses.note) finish({ gone: true }); });
  // The mark is a decoration of the live body: it never reaches a stored note.
  function withoutMark(html) {
    if (html.indexOf('data-n3-mark') < 0) return html;
    var tmp = doc.createElement('div');
    tmp.innerHTML = html;
    $$(MARK, tmp).forEach(function (m) { m.remove(); });
    return tmp.innerHTML;
  }
  NT.on('note:save', function (out, sh) { if (sh === S) out.html = withoutMark(out.html); });

  // =============================================================================
  // 5. Scenes, commands, keys
  // =============================================================================
  var SCENES = {
    slucha: function () { start({ fresh: true, at: 500, hold: true }); },
    rozpoznaje: function () { start({ fresh: true, at: timeOf('hypo', 1, 4) + 10, hold: true }); },
    komenda: function () { start({ fresh: true, at: timeOf('cmd', 2) + 10, hold: true }); },
    pauza: function () { start({ fresh: true, at: timeOf('hypo', 6, 2) + 10, hold: true, pause: true }); },
    brak: showDenied
  };
  function markScene(name, quiet) {
    $$('[data-n3-scene]').forEach(function (b) { var on = b.getAttribute('data-n3-scene') === name; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    if (quiet) return;
    try {
      var url = new URL(location.href);
      if (name) url.searchParams.set('scene', name); else url.searchParams.delete('scene');
      history.replaceState(null, '', url.pathname.split('/').pop() + url.search + url.hash);
    } catch (e) { /* history is unavailable for this origin */ }
  }
  function scene(name, quiet) {
    if (!SCENES[name]) { play(quiet); return; }
    SCENES[name]();
    markScene(name, quiet);
  }
  function play(quiet) {
    // reduced motion: the scenario goes straight to its result, with the dock still open
    if (reduce) start({ fresh: true, at: TL.lastCommit + 1, hold: true }); else start({ fresh: true });
    markScene('', quiet);
  }
  function cmd(id, fn) { NT.registerCommand(id, { title: id, palette: false, run: function (sh, arg, ev) { if (sh === S) fn(arg, ev); } }); }
  cmd('dict.toggle', function () { if (ses) finish(); else if (denied) play(); else start({}); });
  cmd('dict.start', function () { if (!ses) start({}); });
  cmd('dict.pause', pause);
  cmd('dict.stop', function () { if (denied) closeDenied(); else finish(); });
  cmd('dict.undo', undoSentence);
  cmd('dict.retry', function () { play(); });
  cmd('dict.kbd', function () { editor.setAttribute('data-kbd', 'off'); N2.refresh(); });
  cmd('n3.play', function () { play(); });
  cmd('n3.hold', hold);
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-n3-scene]');
    if (b) scene(b.getAttribute('data-n3-scene'));
  });
  // phone: touching the note brings the keyboard back under the dock
  body.addEventListener('focusin', function () { if (editor.getAttribute('data-kbd') !== 'on') { editor.setAttribute('data-kbd', 'on'); N2.refresh(); } });
  dock.addEventListener('mousedown', function (e) { if (!e.target.closest('input')) e.preventDefault(); });

  // Esc ends the session, but only when no layer of the shell or of the editor claimed the key first.
  window.addEventListener('keydown', function (e) {
    if (e.key !== 'Escape' || e.defaultPrevented || (!ses && !denied)) return;
    if (S.isPaletteOpen() || $('.tf-menu:not([hidden]), .nt-tb-pop', S.layer) || $('.window-backdrop:not([hidden])', S.app) || root.getAttribute('data-focus') === 'on') return;
    e.preventDefault();
    e.stopPropagation();
    if (denied) closeDenied(); else finish();
  }, true);
  if (window.ResizeObserver) new ResizeObserver(function () { if (ses) draw(); }).observe(ui.wave);

  window.N3 = { play: play, hold: hold, pause: pause, stop: finish, undo: undoSentence, scene: scene, state: state };

  // ----- Boot: the scenario starts by itself; ?scene= shows one state and holds it -----
  scene(query.get('scene') || '', true);
})();
