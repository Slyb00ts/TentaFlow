// ===== File: n08.js - N08 Historia i wspólna edycja: version timeline with authors, block and word diff, restore, named versions, live co-editing scenario =====
//
// Classic script, no dependencies. Load after shared/notatki.js. Scenes: ?scene=historia (default) | razem.
// The history of one note ("Architektura wspólnej wiedzy: notatki i projekty") is modelled for real: every version is a
// full snapshot derived from the current body, the comparison is a block-level LCS with a word-level diff inside changed
// blocks, and every added fragment is attributed to the person whose step first contained it.
// "razem" plays a fixed NT.collab scenario; carets, selections and presence are drawn by the shell, never here.
// Nothing in this file runs on a timer of its own: the only clock is the scenario clock of NT.collab.
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA;
  if (!NT || !D || !NT.shells.length) return;
  var S = NT.shells[0], doc = document, esc = NT.esc, icon = NT.icon, plural = NT.plural;
  var NOTE = 'n-arch', ME = D.me;
  function $(sel, root) { return (root || doc).querySelector(sel); }
  function $$(sel, root) { return Array.prototype.slice.call((root || doc).querySelectorAll(sel)); }

  var editor = $('.nt-editor', S.root), view = $('[data-n8="view"]', S.root), pane = $('[data-ctx-pane="history"]', S.root);
  var body = $('[data-nt="body"]', S.root), note = D.note(NOTE);
  if (!editor || !view || !pane || !body || !note) return;

  // ----- Scene switch (mockup only): a scene is a fresh page load, so every scene starts from untouched sample data -----
  var scene = new URLSearchParams(location.search).get('scene') === 'razem' ? 'razem' : 'historia';
  $$('[data-scene-set]').forEach(function (b) {
    var on = b.getAttribute('data-scene-set') === scene;
    b.classList.toggle('active', on);
    b.setAttribute('aria-pressed', on ? 'true' : 'false');
  });
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-scene-set]');
    if (!b) return;
    var url = new URL(location.href), name = b.getAttribute('data-scene-set');
    if (name === 'historia') url.searchParams.delete('scene'); else url.searchParams.set('scene', name);
    location.href = url.pathname.split('/').pop() + url.search;
  });

  // =============================================================================
  // Diff engine
  // =============================================================================
  function lcsOps(a, b) {
    var n = a.length, m = b.length, w = m + 1, L = new Uint16Array((n + 1) * w), i, j, out = [];
    for (i = n - 1; i >= 0; i--) for (j = m - 1; j >= 0; j--) L[i * w + j] = a[i] === b[j] ? L[(i + 1) * w + j + 1] + 1 : Math.max(L[(i + 1) * w + j], L[i * w + j + 1]);
    i = 0; j = 0;
    while (i < n && j < m) {
      if (a[i] === b[j]) out.push({ t: 'eq', i: i++, j: j++ });
      else if (L[(i + 1) * w + j] >= L[i * w + j + 1]) out.push({ t: 'del', i: i++ });
      else out.push({ t: 'ins', j: j++ });
    }
    while (i < n) out.push({ t: 'del', i: i++ });
    while (j < m) out.push({ t: 'ins', j: j++ });
    return out;
  }
  var scratch = doc.createElement('div');
  function blocksOf(html) { var d = doc.createElement('div'); d.innerHTML = html; return Array.prototype.slice.call(d.children); }
  function squash(text) { return text.replace(/\s+/g, ' ').trim(); }
  function textOf(el) { return squash(el.textContent); }
  function plain(html) { scratch.innerHTML = html; return squash(scratch.textContent); }
  function chars(html) { return html.replace(/<[^>]+>/g, '').replace(/&[a-z#0-9]+;/g, ' ').length; }
  function kindOf(el) {
    if (el.tagName === 'FIGURE') return 'image';
    if (el.tagName === 'TABLE' || el.classList.contains('nt-table-wrap')) return 'table';
    if (el.tagName === 'UL' || el.tagName === 'OL') return 'list';
    return 'text';
  }
  function checks(el) { return $$('[data-checked]', el).map(function (x) { return x.getAttribute('data-checked') === 'true' ? '1' : '0'; }).join(''); }
  function keyOf(el) { return el.tagName + '|' + textOf(el) + '|' + checks(el) + (el.hasAttribute('data-checked') ? el.getAttribute('data-checked') : ''); }
  function wrapLike(el, inner) { var c = el.cloneNode(false); c.innerHTML = inner; return c.outerHTML; }
  // An added fragment carries the colour of the person who wrote it (st.who answers from the history of the note).
  // A run too short to look up (a full stop after a link) goes with the fragment before it.
  function authorOf(text, st) {
    var id = st.who ? st.who(text) || (text.length < 3 ? st.last : null) : null;
    if (id) { st.people[id] = true; st.last = id; } else if (st.who && text.length >= 3) st.anon = true;
    return id;
  }
  function personMark(id) { return id ? ' data-nt-c="' + S.collab.colorOf(id) + '" data-person="' + id + '"' : ''; }
  function insOpen(text, st) { return '<ins' + personMark(authorOf(text, st)) + '>'; }
  // Two people can add neighbouring sentences: an added run is looked up sentence by sentence.
  function sentences(text) {
    var out = [], from = 0, re = /[.!?](?=\s+\S)/g, m;
    while ((m = re.exec(text))) { out.push(text.slice(from, m.index + 1)); from = m.index + 1; }
    out.push(text.slice(from));
    return out;
  }
  function insRun(text, st) {
    var parts = [];
    sentences(text).forEach(function (piece) {
      var ws = /^\s*/.exec(piece)[0], body = piece.slice(ws.length), id = body ? authorOf(plain(body), st) : null, last = parts[parts.length - 1];
      if (last && (!body || last.id === id)) last.text += piece; else parts.push({ ws: ws, text: body, id: id });
    });
    return parts.map(function (x) { return x.ws + '<ins' + personMark(x.id) + '>' + x.text + '</ins>'; }).join('');
  }

  // Word-level diff of two inline HTML strings. Tags are tokens of their own and a marked run never crosses a tag,
  // so all three outputs stay well-formed: old side (removals marked), new side (additions marked), unified (both).
  var TOKEN = /<[^>]+>|\s*[^\s<]+|\s+/g;
  function diffInline(oldHtml, newHtml, st) {
    var a = oldHtml.match(TOKEN) || [], b = newHtml.match(TOKEN) || [], o = '', n = '', u = '', run = null;
    function flush() {
      if (!run) return;
      // the space before a marked run stays outside the mark, so a wrapped line does not end in a coloured stub
      var ws = /^\s*/.exec(run.s)[0], text = run.s.slice(ws.length), html;
      if (!text) html = ws;
      else if (run.t === 'del') html = ws + '<del>' + text + '</del>';
      else html = ws + insRun(text, st);
      if (run.t === 'del') { o += html; u += html; st.del += chars(text); } else { n += html; u += html; st.ins += chars(text); }
      run = null;
    }
    lcsOps(a, b).forEach(function (op) {
      var tok = op.t === 'ins' ? b[op.j] : a[op.i];
      if (op.t === 'eq') { flush(); o += tok; n += tok; u += tok; return; }
      if (tok.charCodeAt(0) === 60) { flush(); if (op.t === 'del') o += tok; else { n += tok; u += tok; } return; }
      if (run && run.t !== op.t) flush();
      if (!run) run = { t: op.t, s: '' };
      run.s += tok;
    });
    flush();
    return { old: o, neu: n, uni: u };
  }
  function diffList(a, b, st) {
    var la = $$(':scope > li', a), lb = $$(':scope > li', b), o = '', n = '', u = '', pd = [], pi = [];
    function item(li, cls, inner) { var c = li.cloneNode(false); c.classList.add(cls); c.innerHTML = inner; return c.outerHTML; }
    function flush() {
      while (pd.length && pi.length) {
        var x = pd.shift(), y = pi.shift(), d = diffInline(x.innerHTML, y.innerHTML, st), was = x.getAttribute('data-checked'), now = y.getAttribute('data-checked');
        var flip = was !== now && now !== null ? '<span class="n8-flip">' + (now === 'true' ? 'zaznaczono' : 'odznaczono') + '</span>' : '';
        o += item(x, 'n8-li-mod', d.old); n += item(y, 'n8-li-mod', d.neu + flip); u += item(y, 'n8-li-mod', d.uni + flip);
      }
      pd.forEach(function (x) { var h = item(x, 'n8-li-del', '<del>' + x.innerHTML + '</del>'); o += h; u += h; st.del += textOf(x).length; });
      pi.forEach(function (y) { var h = item(y, 'n8-li-add', insOpen(textOf(y), st) + y.innerHTML + '</ins>'); n += h; u += h; st.ins += textOf(y).length; });
      pd = []; pi = [];
    }
    lcsOps(la.map(keyOf), lb.map(keyOf)).forEach(function (op) {
      if (op.t === 'eq') { flush(); var h = lb[op.j].outerHTML; o += h; n += h; u += h; }
      else if (op.t === 'del') pd.push(la[op.i]); else pi.push(lb[op.j]);
    });
    flush();
    return { old: wrapLike(a, o), neu: wrapLike(b, n), uni: wrapLike(b, u) };
  }
  function diffTable(a, b, st) {
    var ra = $$('tr', a), rb = $$('tr', b), rows = { old: [], neu: [], uni: [] }, pd = [], pi = [];
    function row(tr, cls, cell) {
      return { head: tr.parentNode.tagName === 'THEAD', html: '<tr' + (cls ? ' class="' + cls + '"' : '') + '>' + Array.prototype.map.call(tr.cells, function (c, k) { var t = c.tagName.toLowerCase(); return '<' + t + '>' + cell(c, k) + '</' + t + '>'; }).join('') + '</tr>' };
    }
    function flush() {
      while (pd.length && pi.length && pd[0].cells.length === pi[0].cells.length) {
        var x = pd.shift(), y = pi.shift(), d = Array.prototype.map.call(y.cells, function (c, k) { return diffInline(x.cells[k].innerHTML, c.innerHTML, st); });
        rows.old.push(row(x, 'n8-tr-mod', function (c, k) { return d[k].old; }));
        rows.neu.push(row(y, 'n8-tr-mod', function (c, k) { return d[k].neu; }));
        rows.uni.push(row(y, 'n8-tr-mod', function (c, k) { return d[k].uni; }));
      }
      pd.forEach(function (x) { var r = row(x, 'n8-tr-del', function (c) { return '<del>' + c.innerHTML + '</del>'; }); rows.old.push(r); rows.uni.push(r); st.del += textOf(x).length; });
      pi.forEach(function (y) { var open = insOpen(textOf(y), st), r = row(y, 'n8-tr-add', function (c) { return open + c.innerHTML + '</ins>'; }); rows.neu.push(r); rows.uni.push(r); st.ins += textOf(y).length; });
      pd = []; pi = [];
    }
    lcsOps(ra.map(textOf), rb.map(textOf)).forEach(function (op) {
      if (op.t === 'eq') { flush(); var r = row(rb[op.j], '', function (c) { return c.innerHTML; }); rows.old.push(r); rows.neu.push(r); rows.uni.push(r); }
      else if (op.t === 'del') pd.push(ra[op.i]); else pi.push(rb[op.j]);
    });
    flush();
    function table(list) {
      function part(head) { return list.filter(function (r) { return r.head === head; }).map(function (r) { return r.html; }).join(''); }
      return '<div class="nt-table-wrap"><table><thead>' + part(true) + '</thead><tbody>' + part(false) + '</tbody></table></div>';
    }
    return { old: table(rows.old), neu: table(rows.neu), uni: table(rows.uni) };
  }
  function diffBlock(a, b, st) {
    var kind = kindOf(a), d;
    if (kind === 'list') d = diffList(a, b, st);
    else if (kind === 'table') d = diffTable(a, b, st);
    else { var x = diffInline(a.innerHTML, b.innerHTML, st); d = { old: wrapLike(a, x.old), neu: wrapLike(b, x.neu), uni: wrapLike(b, x.uni) }; }
    return d;
  }
  var WHOLE = {
    add: { text: 'dodany akapit', head: 'dodany nagłówek', list: 'dodana lista', table: 'dodana tabela', image: 'dodany obraz' },
    del: { text: 'usunięty akapit', head: 'usunięty nagłówek', list: 'usunięta lista', table: 'usunięta tabela', image: 'usunięty obraz' }
  };
  function wholeRow(type, el, st) {
    var kind = kindOf(el), label = WHOLE[type][/^H\d$/.test(el.tagName) ? 'head' : kind], simple = kind === 'text' && !el.children.length || /^(P|H\d)$/.test(el.tagName);
    var id = type === 'add' && st.who ? st.who(textOf(el)) : null, mark = '';
    if (type === 'add') { if (id) { st.people[id] = true; st.last = id; mark = personMark(id); } else if (st.who) st.anon = true; }
    var inner = simple ? wrapLike(el, type === 'add' ? '<ins' + mark + '>' + el.innerHTML + '</ins>' : '<del>' + el.innerHTML + '</del>') : el.outerHTML;
    var html = '<div class="n8-blk"' + mark + '><span class="n8-tag">' + icon(type === 'add' ? 'plus' : 'minus') + label + (id ? ' · ' + esc(personName(id)) : '') + '</span>' + inner + '</div>';
    if (kind === 'image') st.image++; else if (kind === 'table') st.table++; else { st[type === 'add' ? 'textAdd' : 'textDel']++; }
    if (kind !== 'image') st[type === 'add' ? 'ins' : 'del'] += textOf(el).length;
    return { type: type, old: type === 'del' ? html : '', neu: type === 'add' ? html : '', uni: html };
  }
  // Block-level alignment by LCS; unmatched neighbours of the same kind become one "changed" row.
  function diffDocs(oldHtml, newHtml, who) {
    var A = blocksOf(oldHtml), B = blocksOf(newHtml), rows = [], pd = [], pi = [];
    var st = { ins: 0, del: 0, text: 0, textAdd: 0, textDel: 0, table: 0, image: 0, who: who || null, people: {}, last: null, anon: false };
    function flush() {
      while (pd.length && pi.length && pd[0].tagName === pi[0].tagName && kindOf(pd[0]) !== 'image') {
        var a = pd.shift(), b = pi.shift(), d = diffBlock(a, b, st);
        if (kindOf(a) === 'table') st.table++; else st.text++;
        rows.push({ type: 'mod', old: d.old, neu: d.neu, uni: d.uni });
      }
      pd.forEach(function (a) { rows.push(wholeRow('del', a, st)); });
      pi.forEach(function (b) { rows.push(wholeRow('add', b, st)); });
      pd = []; pi = [];
    }
    lcsOps(A.map(keyOf), B.map(keyOf)).forEach(function (op) {
      if (op.t === 'eq') { flush(); var h = B[op.j].outerHTML; rows.push({ type: 'same', old: h, neu: h, uni: h }); }
      else if (op.t === 'del') pd.push(A[op.i]); else pi.push(B[op.j]);
    });
    flush();
    return { rows: rows, st: st };
  }
  function summary(st) {
    var p = [];
    if (st.text) p.push(st.text + ' ' + plural(st.text, 'akapit zmieniony', 'akapity zmienione', 'akapitów zmienionych'));
    if (st.textAdd) p.push(st.textAdd + ' ' + plural(st.textAdd, 'akapit dodany', 'akapity dodane', 'akapitów dodanych'));
    if (st.textDel) p.push(st.textDel + ' ' + plural(st.textDel, 'akapit usunięty', 'akapity usunięte', 'akapitów usuniętych'));
    if (st.table) p.push(st.table + ' ' + plural(st.table, 'tabela', 'tabele', 'tabel'));
    if (st.image) p.push(st.image + ' ' + plural(st.image, 'obraz', 'obrazy', 'obrazów'));
    return p.length ? p.join(', ') : 'bez różnic w treści';
  }
  function charsHtml(st) { return '<span class="n8-plus">+' + D.fmtInt(st.ins) + '</span> / <span class="n8-minus">-' + D.fmtInt(st.del) + '</span> ' + plural(Math.max(st.ins, st.del), 'znak', 'znaki', 'znaków'); }

  // =============================================================================
  // Version snapshots: older versions are the current body with later edits taken back.
  // Every step is structural (a sentence, a list item, a table row, a block), so it survives rewording of the sample text.
  // =============================================================================
  function edit(html, fn) { var d = doc.createElement('div'); d.innerHTML = html; fn(d); return d.innerHTML; }
  function same(html) { return edit(html, function () {}); }
  function drop(el) { if (el) el.remove(); }
  function addText(el, text) { if (el) el.appendChild(doc.createTextNode(text)); }
  function dropLastSentence(el) {
    if (!el) return;
    for (var i = el.childNodes.length - 1; i >= 0; i--) {
      var c = el.childNodes[i], at = c.nodeType === 3 ? c.nodeValue.lastIndexOf('. ') : -1;
      if (at < 0) continue;
      c.nodeValue = c.nodeValue.slice(0, at + 1);
      while (c.nextSibling) c.nextSibling.remove();
      return;
    }
  }
  function lead(r) { return $(':scope > .nt-lead', r) || $(':scope > p', r); }
  function lastPara(r) { return $$(':scope > p:not(.nt-lead)', r).pop() || null; }
  function rules(r) { return $$(':scope > ul:not(.nt-tasks) > li', r); }
  function tasks(r) { return $$(':scope > ul.nt-tasks > li', r); }
  function bodyRows(r) { return $$(':scope > .nt-table-wrap tbody tr', r); }
  function dropWithHeading(el) { if (!el) return; var h = el.previousElementSibling; if (h && h.tagName === 'H2') h.remove(); el.remove(); }

  var s23 = same(D.contentOf(NOTE));
  var s22 = edit(s23, function (r) { drop($(':scope > figure', r)); dropLastSentence(lastPara(r)); });
  // version 22 is one live session of two people: Anna's part and Marta's part are separate steps of the same point
  var s22anna = edit(s22, function (r) { var t = tasks(r); if (t.length > 3) t[2].remove(); });
  var s21 = edit(s22anna, function (r) { var rows = bodyRows(r); if (rows.length > 2) rows[rows.length - 1].remove(); dropLastSentence(lead(r)); addText(lead(r), ' Notatki zostają w swojej bazie, pliki projektów w swojej.'); });
  var s20 = edit(s21, function (r) { var h = $$(':scope > h2', r).pop(); if (h) h.textContent = 'Otwarte punkty'; });
  var s14 = edit(s20, function (r) { dropWithHeading(lastPara(r)); });
  var s18 = edit(s14, function (r) { drop($(':scope > .nt-callout', r)); addText(lead(r), ' Do rozważenia: osobny indeks dla każdego zespołu.'); });
  var s9 = edit(s14, function (r) {
    drop($(':scope > .nt-callout', r)); drop($(':scope > blockquote', r));
    bodyRows(r).slice(2).forEach(drop); rules(r).slice(3).forEach(drop);
  });
  var s1 = edit(s9, function (r) {
    dropWithHeading($(':scope > .nt-table-wrap', r)); dropWithHeading($(':scope > ul.nt-tasks', r));
    rules(r).slice(2).forEach(drop);
  });

  // STEPS: every change to the note in time order, with the one person who made it; a version points at its last step.
  var STEPS = [];
  function step(html, author) { var s = { html: html, author: author, text: null }; STEPS.push(s); return s; }
  // Newest first. kind: auto = made by itself when an editing session ended, restore = an older version brought back.
  // A name makes a version "oznaczona"; authors are the people who wrote in that session.
  // sel: the version shown in the comparison; null = the live editor of a running session
  var H = { nodes: [], sel: 23, layout: 'split' };
  [
    { v: 1, kind: 'auto', authors: ['ak'], at: note.created, html: s1 },
    { v: 9, kind: 'auto', authors: ['ak'], at: '2026-11-17 14:10', html: s9, name: 'Pierwszy szkic do przeglądu' },
    { v: 14, kind: 'auto', authors: ['ak'], at: '2026-11-24 09:20', html: s14, name: 'Po decyzji o jednym magazynie' },
    { v: 18, kind: 'auto', authors: ['pj'], at: '2026-11-28 10:40', html: s18 },
    { v: 19, kind: 'restore', authors: ['ak'], at: '2026-11-28 11:05', html: s14, from: 14 },
    { v: 20, kind: 'auto', authors: ['ak'], at: '2026-11-28 17:30', html: s20 },
    { v: 21, kind: 'auto', authors: ['ak'], at: '2026-12-01 09:12', html: s21, name: 'Przed przeglądem z Piotrem' },
    { v: 22, kind: 'auto', authors: ['ak', 'mz'], at: '2026-12-01 14:48', html: s22, parts: [[s22anna, 'ak'], [s22, 'mz']] },
    { v: 23, kind: 'auto', authors: ['ak'], at: note.modified, html: s23 }
  ].forEach(function (n) {
    (n.parts || [[n.html, n.authors[0]]]).forEach(function (p) { n.step = step(p[0], p[1]); });
    delete n.parts;
    H.nodes.unshift(n);
  });
  var clock = 0;
  function now() { var m = 12 * 60 + 41 + clock++; return D.today + ' ' + ('0' + Math.floor(m / 60)).slice(-2) + ':' + ('0' + m % 60).slice(-2); }
  function byV(v) { for (var i = 0; i < H.nodes.length; i++) if (H.nodes[i].v === v) return H.nodes[i]; return null; }
  function head() { return H.nodes[0]; }
  function olderThan(n) { return H.nodes[H.nodes.indexOf(n) + 1] || null; }
  function addVersion(n) { n.step = step(n.html, n.authors[0]); H.nodes.unshift(n); return n; }
  function dropVersion(n) { var i = H.nodes.indexOf(n), k = STEPS.indexOf(n.step); if (i >= 0) H.nodes.splice(i, 1); if (k >= 0) STEPS.splice(k, 1); }

  // The body on screen can be ahead of the newest version: a running session (local or shared) has no version yet.
  var liveRaw = null, liveHtml = null;
  function current() { var raw = D.contentOf(NOTE); if (raw !== liveRaw) { liveRaw = raw; liveHtml = same(raw); } return liveHtml; }
  function isLive() { return current() !== head().html; }
  var session = {}, liveStep = null;
  function sessionAuthors() { var ids = Object.keys(session); return ids.length ? ids : [ME]; }
  // Every change of the running session is remembered with its author (text only), so the comparison can say who
  // wrote what before the session has a version. One step lasts as long as the same person keeps writing.
  function record(who) {
    session[who] = true;
    if (S.active !== NOTE) return;
    var text = squash(body.textContent);
    if (liveStep && liveStep.author === who && STEPS[STEPS.length - 1] === liveStep) liveStep.text = text;
    else STEPS.push(liveStep = { html: null, author: who, text: text });
  }
  function forgetLive() { STEPS.length = STEPS.indexOf(head().step) + 1; liveStep = null; session = {}; }
  // The running session becomes a version of its own before anything is put on top of it, so nothing typed is lost.
  function snapshotLive() {
    if (!isLive()) return null;
    var n = addVersion({ v: head().v + 1, kind: 'auto', authors: sessionAuthors(), at: now(), html: current() });
    session = {}; liveStep = null;
    note.version = n.v;
    return n;
  }
  function statsOf(n) {
    var parent = olderThan(n);
    if (!n._st || n._st.of !== n.html) { n._st = parent ? diffDocs(parent.html, n.html).st : { ins: chars(n.html), del: 0, image: 0 }; n._st.of = n.html; }
    return n._st;
  }
  // Who wrote a fragment: the author of the first later step whose text contains it.
  function attribution(n) {
    var chain = STEPS.slice(STEPS.indexOf(n.step));
    chain.forEach(function (s) { if (s.text === null) s.text = plain(s.html); });
    return function (text) {
      if (text.length < 2) return null;
      for (var i = 1; i < chain.length; i++) if (chain[i].text.indexOf(text) >= 0 && chain[i - 1].text.indexOf(text) < 0) return chain[i].author;
      return null;
    };
  }
  function compare(n) {
    var cur = current();
    if (!n._cmp || n._cmp.a !== n.html || n._cmp.b !== cur || n._cmp.steps !== STEPS.length) { n._cmp = diffDocs(n.html, cur, attribution(n)); n._cmp.a = n.html; n._cmp.b = cur; n._cmp.steps = STEPS.length; }
    return n._cmp;
  }

  // =============================================================================
  // Timeline
  // =============================================================================
  function kindName(n) { return n.kind === 'restore' ? 'przywrócenie' : n.name ? 'oznaczona' : 'automatyczna'; }
  function kindKey(n) { return n.kind === 'restore' ? 'restore' : n.name ? 'named' : 'auto'; }
  function personName(id) { return id === ME ? 'Ty' : D.person(id).name; }
  function avatar(id, cls) {
    var p = D.person(id);
    return '<span class="nt-av' + (cls ? ' ' + cls : '') + '" data-nt-c="' + S.collab.colorOf(id) + '" data-tip="' + esc(p.name) + '">' + p.initials + '</span>';
  }
  function avatars(ids, cls) { return '<span class="nt-avs n8-avs">' + ids.map(function (id) { return avatar(id, cls); }).join('') + '</span>'; }
  function names(ids) { return ids.map(personName).join(', '); }
  function dayLabel(day) {
    var diff = Math.round((Date.parse(D.today) - Date.parse(day)) / 86400000);
    return (diff === 0 ? 'Dzisiaj · ' : diff === 1 ? 'Wczoraj · ' : '') + day;
  }
  function rail(h, dot, up, down) {
    var d = (up ? 'M13 0V' + (dot ? 20 : h) : '') + (down && dot ? 'M13 20V' + h : '');
    return '<svg class="n8-rail" viewBox="0 0 26 ' + h + '" aria-hidden="true">' + (d ? '<path d="' + d + '"/>' : '') + (dot ? '<circle cx="13" cy="20" r="5"/>' : '') + '</svg>';
  }
  function deltaHtml(n) {
    var st = statsOf(n);
    if (!olderThan(n)) return D.fmtInt(st.ins) + ' znaków na start';
    return charsHtml(st) + (st.image ? ' · ' + st.image + ' ' + plural(st.image, 'obraz', 'obrazy', 'obrazów') : '');
  }
  function subHtml(n) {
    var extra = n.kind === 'restore' ? 'przywrócono wersję ' + n.from : n.name ? '„' + esc(n.name) + '”' : !olderThan(n) ? 'utworzenie notatki' : '';
    return '<span class="k">' + kindName(n) + '</span>' + (extra ? ' · ' + extra : '');
  }
  // The session that is running right now: the local user plus everybody the shell shows as present.
  function present() { return S.collab.noteId() === NOTE ? S.collab.people().filter(function (p) { return p.here; }) : []; }
  function liveSignature() { return present().map(function (p) { return p.id + p.state; }).join() + '|' + (S.offline ? 'off' : 'on') + '|' + (isLive() ? 1 : 0); }
  function liveHtmlCard() {
    var others = present(), count = others.length + 1;
    if (!others.length && !isLive()) return '';
    function row(id, state) {
      return '<div class="n8-live-row">' + avatar(id) + '<span>' + esc(id === ME ? 'Ty' : D.person(id).name) + '</span><span class="m">' + state + '</span></div>';
    }
    return '<div class="n8-live"' + (S.offline ? ' data-net="offline"' : '') + '><div class="n8-live-head"><span class="nt-dot" data-state="' + (S.offline ? 'off' : 'busy') + '"></span>' +
      '<b>Sesja trwa - ' + count + ' ' + plural(count, 'osoba', 'osoby', 'osób') + '</b></div>' +
      row(ME, S.offline ? 'brak połączenia, piszesz u siebie' : 'edytujesz') +
      others.map(function (p) { return row(p.id, S.offline ? 'ostatni znany stan' : p.state === 'typing' ? 'pisze teraz' : 'czyta'); }).join('') +
      '<div class="n8-live-note">Treść zapisuje się sama. Automatyczna wersja ' + (head().v + 1) + ' powstanie, gdy sesja się skończy.</div></div>';
  }
  var lastSig = '';
  function renderTimeline() {
    var hadFocus = pane.contains(doc.activeElement);
    // once a session writes past the newest version, the editor is no longer "that version"
    if (H.sel === head().v && isLive() && !editor.hasAttribute('data-n8-view')) H.sel = null;
    lastSig = liveSignature();
    if (S.active !== NOTE) {
      var cur = S.active && D.note(S.active);
      pane.innerHTML = '<div class="nt-empty is-static">' + icon('history') + '<b>' + (cur ? 'Wersja ' + cur.version + ' · zmiana ' + D.fmtDate(cur.modified) : 'Brak otwartej notatki') + '</b>' +
        '<span>W tym mockupie pełną oś wersji z porównaniem ma notatka „' + esc(note.title) + '”.</span>' +
        '<button class="btn btn-sm" type="button" data-note-open="' + NOTE + '">' + icon('history') + 'Otwórz jej historię</button></div>';
      return;
    }
    var rows = H.nodes, day = null, html = '';
    rows.forEach(function (n, i) {
      var d = n.at.slice(0, 10), last = i === rows.length - 1;
      if (d !== day) { day = d; html += '<div class="n8-day">' + rail(28, false, i > 0, false) + dayLabel(d) + '</div>'; }
      html += '<div class="n8-ver" role="option" id="n8-ver-' + n.v + '" data-ver="' + n.v + '" data-kind="' + kindKey(n) + '" aria-selected="' + (H.sel === n.v) + '">' +
        rail(66, true, i > 0, !last) + avatars(n.authors) +
        '<div class="n8-ver-main"><div class="n8-ver-top"><b>Wersja ' + n.v + '</b>' + (i === 0 ? '<span class="chip accent">' + (isLive() ? 'Ostatnia' : 'Bieżąca') + '</span>' : '') + '<time>' + n.at.slice(11) + '</time></div>' +
        '<div class="n8-ver-sub">' + subHtml(n) + '</div><div class="n8-ver-meta">' + esc(names(n.authors)) + ' · ' + deltaHtml(n) + '</div></div></div>';
    });
    pane.innerHTML = '<section class="n8-hist">' + liveHtmlCard() +
      '<div class="n8-hist-tools"><button class="btn btn-sm" type="button" data-cmd="history.mark" data-tip="Treść zapisuje się sama" data-tip-pos="bottom">' + icon('star') + 'Oznacz wersję</button>' +
      '<span class="n8-keys"><kbd>↑</kbd><kbd>↓</kbd> wersje</span></div>' +
      '<div class="n8-tl" role="listbox" tabindex="0" aria-label="Wersje notatki"' + (H.sel ? ' aria-activedescendant="n8-ver-' + H.sel + '"' : '') + '>' + html + '</div>' +
      '<div class="n8-tl-note">Treść zapisuje się sama, a wersja powstaje, gdy kończy się sesja edycji. Starsze automatyczne wersje są przerzedzane, dlatego numery mają przerwy; oznaczone zostają na stałe.</div></section>';
    if (hadFocus) focusTimeline();
  }
  function focusTimeline() { var tl = $('.n8-tl', pane); if (tl && tl.getClientRects().length) tl.focus({ preventScroll: true }); }
  function order() { return H.nodes.map(function (n) { return n.v; }); }
  function select(v) {
    H.sel = v;
    var tl = $('.n8-tl', pane);
    if (tl && !v) tl.removeAttribute('aria-activedescendant');
    $$('[data-ver]', pane).forEach(function (r) {
      var on = r.getAttribute('data-ver') === String(v);
      r.setAttribute('aria-selected', on ? 'true' : 'false');
      if (on && tl) { tl.setAttribute('aria-activedescendant', r.id); if (r.getClientRects().length) r.scrollIntoView({ block: 'nearest' }); }
    });
    renderWork();
  }
  function stepTo(d) {
    var list = order(), at = list.indexOf(H.sel), next = Math.max(0, Math.min(list.length - 1, at + d));
    if (next !== at) select(list[next]);
  }

  // =============================================================================
  // Work area: live editor or comparison
  // =============================================================================
  function setView(on) {
    if (on) editor.setAttribute('data-n8-view', 'compare'); else editor.removeAttribute('data-n8-view');
    view.hidden = !on;
    if (!on) view.innerHTML = '';
  }
  function layoutNow() { return view.hasAttribute('data-narrow') ? 'inline' : H.layout; }
  function renderWork() {
    var n = byV(H.sel);
    // the newest version has something to compare with only while a session has written past it
    if (S.active !== NOTE || !n || (n === head() && !isLive())) { setView(false); return; }
    renderCompare(n);
  }
  function renderCompare(n) {
    var d = compare(n), h = head(), list = order(), at = list.indexOf(n.v), sc = $('.n8-scroll', view), keep = sc ? sc.scrollTop : 0, live = isLive();
    var people = Object.keys(d.st.people), nowLabel = live ? 'Bieżąca treść · sesja trwa' : 'Bieżąca · wersja ' + h.v;
    view.setAttribute('data-layout', layoutNow());
    view.innerHTML =
      '<div class="n8-bar"><div class="n8-bar-row">' +
        '<div class="n8-step" role="group" aria-label="Przełącz wersję">' +
          '<button class="nt-icon-btn" type="button" data-n8-step="-1" aria-label="Nowsza wersja" data-tip="Nowsza wersja" data-kbd="↑"' + (at <= 0 ? ' disabled' : '') + '>' + icon('chevron-u') + '</button>' +
          '<button class="nt-icon-btn" type="button" data-n8-step="1" aria-label="Starsza wersja" data-tip="Starsza wersja" data-kbd="↓"' + (at >= list.length - 1 ? ' disabled' : '') + '>' + icon('chevron-d') + '</button></div>' +
        avatars(n.authors, 'is-lg') + '<div class="n8-id"><b>Wersja ' + n.v + ' · ' + kindName(n) + '</b><span>' + esc(names(n.authors)) + ' · ' + n.at + (n.name ? ' · „' + esc(n.name) + '”' : '') + '</span></div>' +
        '<button class="btn btn-sm n8-open-hist" type="button" data-cmd="history.show">' + icon('history') + 'Historia</button>' +
        '<button class="btn btn-sm n8-mark-btn" type="button" data-cmd="history.mark" data-tip="Treść zapisuje się sama">' + icon('star') + 'Oznacz wersję</button>' +
        '<button class="btn btn-primary btn-sm" type="button" data-n8="restore">' + icon('restore') + 'Przywróć tę wersję</button>' +
        '<button class="nt-icon-btn" type="button" data-n8="exit" aria-label="Wróć do edycji" data-tip="Wróć do edycji bieżącej treści">' + icon('x') + '</button>' +
      '</div><div class="n8-sum">' + icon('diff') + '<b>' + summary(d.st) + '</b><span class="n8-chars">' + charsHtml(d.st) + '</span>' +
        '<span class="n8-who-legend" role="group" aria-label="Kto co napisał"><span class="n8-who-label">kto co napisał</span>' +
          people.map(function (id) { return '<ins class="n8-who" data-nt-c="' + S.collab.colorOf(id) + '">' + esc(id === ME ? 'Ty' : D.person(id).first) + '</ins>'; }).join('') +
          (d.st.anon ? '<ins class="n8-who">trwająca sesja</ins>' : '') + '<del>usunięte</del></span>' +
        '<div class="segmented n8-layout" role="group" aria-label="Układ porównania">' +
          '<button type="button" data-n8-layout="split"' + (H.layout === 'split' ? ' class="active" aria-pressed="true"' : ' aria-pressed="false"') + '>' + icon('columns') + 'Obok siebie</button>' +
          '<button type="button" data-n8-layout="inline"' + (H.layout === 'inline' ? ' class="active" aria-pressed="true"' : ' aria-pressed="false"') + '>' + icon('type') + 'W tekście</button></div></div></div>' +
      '<div class="n8-scroll"><div class="n8-page"><h1 class="nt-title n8-title">' + esc(note.title) + '</h1>' +
        '<div class="n8-cols"><div>' + avatars(n.authors) + '<b>Wersja ' + n.v + '</b><span>' + n.at + '</span></div><div>' + avatars(live ? sessionAuthors() : h.authors) + '<b>' + nowLabel + '</b><span>' + (live ? '' : h.at) + '</span></div></div>' +
        '<div class="n8-diff nt-prose">' + (d.rows.some(function (r) { return r.type !== 'same'; }) ? '' : '<div class="n8-same-note">Ta wersja ma taką samą treść jak bieżąca.</div>') +
        d.rows.map(function (r) {
          return '<div class="n8-row" data-type="' + r.type + '"><div class="n8-cell is-old' + (r.old ? '' : ' is-void') + '">' + r.old + '</div>' +
            '<div class="n8-cell is-new' + (r.neu ? '' : ' is-void') + '">' + r.neu + '</div><div class="n8-cell is-inline">' + r.uni + '</div></div>';
        }).join('') + '</div></div></div>';
    setView(true);
    $('.n8-scroll', view).scrollTop = keep;
  }

  // The newest version is the body of the note: write it back and let the shell redraw the editor.
  var applying = false;
  function applyHead() {
    var h = head();
    applying = true;
    D.setContent(NOTE, h.html);
    note.version = h.v; note.modified = h.at;
    D.touch();
    S.lists.forEach(function (l) { l.compute(true); });
    if (S.active === NOTE) S.openNote(NOTE); else renderTimeline();
    applying = false;
  }
  function restore(n) {
    S.confirm({ title: 'Przywrócić wersję ' + n.v + '?', icon: 'restore', ok: 'Przywróć',
      text: 'Przywrócenie dokłada treść z ' + n.at + ' jako nowe zmiany na wierzchu historii. Osoby, które mają tę notatkę otwartą, zobaczą je od razu. Nic nie ginie: bieżąca treść zostaje w historii i można do niej wrócić.',
      onOk: function () {
        snapshotLive();
        var made = addVersion({ v: head().v + 1, kind: 'restore', authors: [ME], at: now(), html: n.html, from: n.v });
        applyHead(); select(made.v);
        S.toast('Przywrócono wersję ' + n.v + ' jako nowe zmiany (wersja ' + made.v + '). Poprzednia treść została w historii.', { icon: 'restore', undo: function () {
          dropVersion(made);
          applyHead(); select(n.v);
        } });
      } });
  }
  // Naming a version saves nothing: it gives the current point of the history a name (and keeps it from being thinned).
  function mark(name) {
    var made = snapshotLive(), point = made || head(), was = point.name;
    point.name = name || 'Punkt z ' + point.at.slice(11);
    if (H.sel === (made ? olderThan(made).v : -1)) H.sel = point.v;
    $$('[data-nt="version"]', S.root).forEach(function (el) { el.textContent = 'Wersja ' + note.version; });
    renderTimeline(); renderWork();
    S.toast('Oznaczono wersję ' + point.v + ': „' + point.name + '”. Treść zapisuje się sama, oznaczenie tylko nazywa ten punkt.', { icon: 'star', undo: function () {
      if (was) point.name = was; else delete point.name;
      renderTimeline(); renderWork();
    } });
  }

  // =============================================================================
  // Wspólna edycja: one fixed NT.collab scenario (two colleagues, then a connection drop for the local user)
  // =============================================================================
  var anno = $('[data-n8="anno"]', S.root), phaseEl = $('[data-n8="phase"]', S.root), demoButtons = $$('[data-n8-demo]');
  // Everything happens in the opening paragraph and the first list, so the whole scenario is on screen without scrolling.
  var LOCAL = [' Załączniki przechodzą go po rozpoznaniu tekstu.', ' Stan na 2 grudnia.'];
  var TYPED = {
    pj1: ' Każda aplikacja pyta rdzeń o to samo, więc wynik jest spójny.', mz1: ' Dotyczy to także wyszukiwania i grafu.',
    pj2: ' w jednej organizacji', mz2: ' Zmiana działa od następnego zapytania.', mz3: 'dokładnie w chwili zapytania',
    pj4: ' od razu', pj6: ', także w grafie', mz6: ' (wersje i załączniki też)', mz7: ' Obrazy też.'
  };
  var sending = -1, burst = false, local = null, demoOriginal = null;
  function phase(text) { if (phaseEl) phaseEl.textContent = text; }
  // unsent changes exist only in this tab: the save indicator counts them and the shell's bar warns about closing it
  function setPending(n) { S.pending = true; S.setSaveState('offline', { pending: n }); S.setUnsentNotice(n); }
  // Local typing of the scenario goes into the text nodes like a remote edit would, then through the shell's own "edited" path.
  function localStart(el) {
    var w = el && doc.createTreeWalker(el, NodeFilter.SHOW_TEXT), last = null, t;
    while (w && (t = w.nextNode())) last = t;
    local = last ? { node: last, at: last.length } : null;
    if (local) setPending((S.pendingCount || 0) + 1);
  }
  function localType(ch) {
    if (!local || !body.contains(local.node)) return;
    local.node.insertData(local.at, ch);
    local.at += ch.length;
    record(ME);
    S.touch();
  }
  function goOffline() {
    S.setOnline(false);
    S.setSaveState('offline', { pending: 0 });
    phase('Tracisz połączenie. Piszesz dalej u siebie, a kursory Piotra i Marty stoją w ostatnim znanym miejscu.');
    renderTimeline();
  }
  function goOnline() {
    sending = S.pendingCount || 0;
    if (!sending) S.pending = false;
    S.setUnsentNotice(0);
    S.setOnline(true);
    phase('Połączenie wróciło. Twoje zmiany i zmiany Piotra i Marty połączyły się same, niczego nie trzeba było wybierać.');
    renderTimeline();
  }
  function typeLocally(text, target, pause) {
    var steps = [{ run: function () { localStart(target()); }, wait: pause }];
    Array.from(text).forEach(function (ch) { steps.push({ run: function () { localType(ch); }, wait: 55 }); });
    return steps;
  }
  function say(text) { return { run: function () { phase(text); } }; }
  function ruleItem(i) { return $$(':scope > ul:not(.nt-tasks) > li', body)[i] || null; }
  function script() {
    return [
      { who: 'pj', join: true }, { who: 'mz', join: true, at: 500 },
      say('Piotr i Marta piszą jednocześnie w dwóch różnych akapitach.'),
      { who: 'pj', caret: { block: 0, edge: 'end' } }, { who: 'pj', type: TYPED.pj1, cps: 19 },
      { who: 'mz', caret: { after: 'które wolno mu czytać.' } }, { who: 'mz', type: TYPED.mz1, cps: 16 },
      { wait: 500 },
      say('Teraz oboje piszą w tym samym akapicie. Nic się nie blokuje i oba dopiski zostają.'),
      { who: 'pj', caret: { after: 'dla notatek i projektów' } }, { who: 'pj', type: TYPED.pj2, cps: 13 },
      { who: 'mz', caret: { block: 0, edge: 'end' } }, { who: 'mz', type: TYPED.mz2, cps: 17 },
      { wait: 500 },
      say('Marta zaznacza fragment i wpisuje w jego miejsce inny. Jej zaznaczenie widać w jej kolorze.'),
      { who: 'mz', select: 'dopiero w chwili zapytania' }, { who: 'mz', type: TYPED.mz3, cps: 17, wait: 600 },
      { wait: 400 },
      say('Piotr wychodzi z notatki i po chwili wraca.'),
      { who: 'pj', leave: true }, { who: 'pj', join: true, wait: 1300 },
      { who: 'pj', caret: { after: 'zmienia maskę widoczności' } }, { who: 'pj', type: TYPED.pj4, cps: 14 },
      { wait: 500 },
      { run: goOffline }
    ].concat(typeLocally(LOCAL[0], function () { return ruleItem(0); }, 250), typeLocally(LOCAL[1], function () { return ruleItem(3); }, 700), [
      { wait: 900 },
      { run: goOnline },
      // what the others wrote in the meantime arrives in one go
      { who: 'pj', caret: { after: 'przy każdym odczycie' } }, { who: 'pj', type: TYPED.pj6, cps: 0 },
      { who: 'mz', caret: { after: 'Notatki zostają w swojej bazie' } }, { who: 'mz', type: TYPED.mz6, cps: 0 },
      { who: 'mz', caret: { after: 'po rozpoznaniu tekstu.' }, wait: 900 }, { who: 'mz', type: TYPED.mz7, cps: 12 },
      { wait: 600 },
      say('Koniec scenariusza. Każda zmiana jest w notatce i nikt niczego nie zapisywał ręcznie.')
    ]);
  }
  function quietOnline() {
    sending = -1; burst = false; local = null;
    S.pending = false;
    S.setUnsentNotice(0);
    if (S.offline) S.setOnline(true);
  }
  function syncDemoButtons() {
    demoButtons.forEach(function (b) {
      b.hidden = scene !== 'razem';
      if (b.getAttribute('data-n8-demo') === 'stop') b.disabled = !S.collab.running();
    });
  }
  function startDemo() {
    S.collab.stop();
    quietOnline();
    forgetLive();
    D.setContent(NOTE, demoOriginal);
    if (S.active === NOTE) S.openNote(NOTE);
    phase('');
    NT.collab.start({ shell: S, noteId: NOTE, people: ['pj', 'mz'], script: script() });
    syncDemoButtons();
    renderTimeline();
  }
  function stopDemo() {
    S.collab.stop();
    quietOnline();
    phase('Scenariusz zatrzymany. To, co zostało napisane, jest w notatce.');
    syncDemoButtons();
    renderTimeline();
  }
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-n8-demo]');
    if (!b) return;
    if (b.getAttribute('data-n8-demo') === 'restart') startDemo(); else stopDemo();
  });
  NT.on('collab', function (d, sh) {
    if (sh !== S) return;
    if (d.type === 'edit' && d.who) record(d.who);
    if (d.type === 'end' || d.type === 'stop' || d.type === 'start') syncDemoButtons();
    if (S.active === NOTE && liveSignature() !== lastSig) renderTimeline();
  });
  NT.on('save', function (state, sh) {
    if (sh !== S) return;
    if (state === 'offline') burst = false;
    else if (state === 'saved' && sending >= 0) {
      var sent = sending;
      sending = -1;
      S.toast(sent ? 'Połączono ponownie - scalono ' + sent + ' ' + plural(sent, 'Twoją zmianę', 'Twoje zmiany', 'Twoich zmian') + ' ze zmianami Piotra i Marty' : 'Połączono ponownie. Wszystko jest na miejscu.', { icon: 'cloud' });
    }
  });
  // What the person at the keyboard types while offline counts too: one change per burst of typing.
  S.root.addEventListener('input', function (e) {
    if (!e.target.closest('[data-nt="body"], [data-nt="title"]')) return;
    record(ME);
    if (!S.offline || burst) return;
    setPending((S.pendingCount || 0) + 1);
    burst = true;
  });

  // =============================================================================
  // Events
  // =============================================================================
  function showHistory(sh) { sh.toggleCtx(true); sh.setCtxTab('history'); focusTimeline(); }
  NT.registerCommand('history.show', { title: 'Pokaż historię wersji', icon: 'history', palette: false, run: showHistory });
  NT.registerCommand('go.history', { title: 'Historia wersji', icon: 'history', run: showHistory });
  NT.registerCommand('history.mark', { title: 'Oznacz wersję (nazwij punkt w historii)', icon: 'star', run: function (sh) {
    if (sh.active !== NOTE) sh.openNote(NOTE);
    var input = $('#n8-version-name');
    if (input) input.value = '';
    sh.openWindow('mark-version');
  } });
  function submitMark() { var input = $('#n8-version-name'); S.closeWindow(); mark(input ? squash(input.value) : ''); }

  S.app.addEventListener('click', function (e) {
    var t = e.target, el;
    if ((el = t.closest('[data-ver]')) && pane.contains(el)) { select(+el.getAttribute('data-ver')); focusTimeline(); return; }
    if ((el = t.closest('[data-n8-step]'))) { stepTo(+el.getAttribute('data-n8-step')); return; }
    if ((el = t.closest('[data-n8-layout]'))) {
      H.layout = el.getAttribute('data-n8-layout');
      view.setAttribute('data-layout', layoutNow());
      $$('[data-n8-layout]', view).forEach(function (b) { var on = b === el; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
      return;
    }
    if (!(el = t.closest('[data-n8]'))) return;
    var act = el.getAttribute('data-n8');
    if (act === 'restore') { var n = byV(H.sel); if (n && (n !== head() || isLive())) restore(n); }
    else if (act === 'exit') select(isLive() ? null : head().v);
    else if (act === 'mark-version') submitMark();
  });
  // Arrows move through versions at once, from the timeline and from the comparison itself.
  S.app.addEventListener('keydown', function (e) {
    var t = e.target;
    if (t.id === 'n8-version-name' && e.key === 'Enter') { e.preventDefault(); submitMark(); return; }
    if (e.altKey || e.ctrlKey || e.metaKey || t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName)) return;
    if (!(t.closest('.n8-tl') || (view.contains(t) && editor.hasAttribute('data-n8-view')))) return;
    var d = { ArrowDown: 1, ArrowUp: -1, PageDown: 4, PageUp: -4, Home: -99, End: 99 }[e.key];
    if (d) { e.preventDefault(); stepTo(d); }
    else if ((e.key === 'Enter' || e.key === ' ') && t.closest('.n8-tl')) e.preventDefault();
  });

  NT.on('note:open', function (n, sh) {
    if (sh !== S) return;
    renderTimeline();
    renderWork();
  });
  // The shell ends an editing session when the note is left or after ten idle minutes ('note:session'): that is when
  // the running session becomes a version of this history, and the shell takes its number from here.
  NT.on('note:session', function (d, sh) {
    if (sh !== S || d.id !== NOTE) return;
    snapshotLive();
    d.version = head().v;
    renderTimeline();
  });
  // A save from the live editor belongs to the running session: it gets a version only when the session ends.
  NT.on('note:change', function (n, sh) {
    if (sh !== S || applying || n.id !== NOTE) return;
    // the number shown is always the newest point of this history
    n.version = head().v;
    $$('[data-nt="version"]', S.root).forEach(function (el) { el.textContent = 'Wersja ' + n.version; });
    renderTimeline();
    if (editor.hasAttribute('data-n8-view')) renderWork();
  });
  // Text of the other people reaches the data set without a 'note:change': the session card and an open comparison follow it.
  NT.on('note:save', function (out, sh) {
    if (sh !== S || out.id !== NOTE || applying) return;
    Promise.resolve().then(function () {
      if (S.active !== NOTE) return;
      if (liveSignature() !== lastSig) renderTimeline();
      if (editor.hasAttribute('data-n8-view')) renderWork();
    });
  });
  if (window.ResizeObserver) new ResizeObserver(function () {
    var narrow = editor.clientWidth > 0 && editor.clientWidth < 700;
    if (narrow === view.hasAttribute('data-narrow')) return;
    view.toggleAttribute('data-narrow', narrow);
    if (view.hasAttribute('data-layout')) view.setAttribute('data-layout', layoutNow());
  }).observe(editor);

  // ----- Boot -----
  view.toggleAttribute('data-narrow', editor.clientWidth > 0 && editor.clientWidth < 700);
  if (S.active !== NOTE) S.openNote(NOTE);
  S.setCtxTab('history');
  if (S.bp === 'mid') S.toggleCtx(true);
  if (scene === 'razem') {
    demoOriginal = D.contentOf(NOTE);
    if (anno) anno.hidden = false;
    startDemo();
  } else {
    H.sel = 21;
    syncDemoButtons();
    renderTimeline();
    renderWork();
    if (S.bp === 'wide' || S.bp === 'mid') focusTimeline();
  }
})();
