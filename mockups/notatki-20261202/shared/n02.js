// ===== File: n02.js - working editor of the Notatki mockups (N02, reused by N03): undo history, inline and block formatting, markdown shortcuts, "/" and "[[" menus, tables, images, split source view, N02 scenes =====
//
// Classic script, no dependencies, works from file://. Load after shared/notatki.js; it attaches to the first shell.
// The shell behaviour (panels, tabs, menus, toasts, save indicator) stays in notatki.js: this file only replaces the
// editor commands (NT.registerCommand under the same ids) and adds what the toolbar needs to really work.
// The toolbar row is short (plan 7.4, decision 10): strikethrough, highlight, colour, indents, wiki-link, callout and
// line live in the "więcej" popover of notatki.js and in the slash menu here; the selection bubble has bold, italic,
// link and size. Floating elements use the shared surface (.nt-float) and NT.place.
//
// PUBLIC SURFACE: window.N2
//   N2.body, N2.overlay                 the prose element / the decoration layer above it (never part of the saved note)
//   N2.flush()                          close the pending typing step; call before a programmatic change
//   N2.commit()                         call after a programmatic change: undo step, save indicator, overlays, source pane
//   N2.load(id, html)                   replace a note body and show it with a fresh history
//   N2.refresh()                        re-sync toolbar state, overlays and floating menus on the next frame
//   N2.range()                          the selection inside the note (live, or the one saved before a popover took focus)
//   N2.topOf(node), N2.caretIn(el, atEnd), N2.bodyBox()   small DOM helpers shared with n03.js
//   N2.scene(name)                      N02 scenes: formatowanie | tabela | obraz | menu | wiki-link | zrodlo | czytanie
//
// MARKUP HOOKS
//   [data-n2-state="link|wikilink|table|callout"]   toolbar button lit while the caret is inside such an element
//   [data-nt-menu="link|grid"]                      link popover / table grid picker (both built here)
//   .screen-header [data-n2-scene="name"]           mockup-only scene switch, mirrored in ?scene=
//   [data-transient]                                elements inside the body that are not content (skipped in the source pane)
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA, doc = document;
  var S = NT && NT.active;
  if (!S) return;
  var root = S.root, app = S.app, layer = S.layer;
  var body = root.querySelector('[data-nt="body"]'), titleEl = root.querySelector('[data-nt="title"]');
  var docEl = root.querySelector('.nt-doc'), editor = root.querySelector('.nt-editor'), sourceEl = root.querySelector('[data-nt="source"]');
  if (!body || !docEl || !editor) return;
  var esc = NT.esc, icon = NT.icon, fold = NT.fold;
  var query = new URLSearchParams(location.search);

  // =============================================================================
  // 1. Helpers
  // =============================================================================
  function $(sel, el) { return (el || doc).querySelector(sel); }
  function $$(sel, el) { return Array.prototype.slice.call((el || doc).querySelectorAll(sel)); }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  function make(tag, cls, html) { var e = doc.createElement(tag); if (cls) e.className = cls; if (html) e.innerHTML = html; return e; }
  function inBody(n) { return !!n && body.contains(n); }
  function editable() { return body.isContentEditable; }
  function view() { return editor.getAttribute('data-view') || 'visual'; }
  function hint(msg) { S.toast(msg, { tone: 'info', icon: 'info' }); }
  function glyph(d) { return '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="' + d + '"/></svg>'; }
  function len(n) { return n.nodeType === 3 ? n.data.length : n.childNodes.length; }
  function emptyPara() { return make('p', '', '<br>'); }
  function isBlank(el) { return !el.textContent.replace(/\u200b/g, '').trim() && !el.querySelector('img, svg, hr, table, figure'); }
  // An empty block needs a <br> to keep its line; an emptied text node does not count as content.
  function fill(el) { if (isBlank(el) && !el.querySelector('br')) el.appendChild(doc.createElement('br')); return el; }

  function closestIn(node, sel) {
    if (!node) return null;
    if (node.nodeType !== 1) node = node.parentNode;
    var hit = node && node.closest(sel);
    return hit && hit !== body && body.contains(hit) ? hit : null;
  }
  function blockOf(node) { return closestIn(node, 'p, h1, h2, h3, li, pre, td, th, figcaption, .nt-callout-title'); }
  function topOf(node) { while (node && node.parentNode !== body) node = node.parentNode; return node || null; }

  function liveRange() {
    var s = window.getSelection();
    if (!s.rangeCount) return null;
    var r = s.getRangeAt(0);
    return inBody(r.commonAncestorContainer) ? r : null;
  }
  // The selection the user last had in the note: the live one, or the one notatki.js saved before a popover took focus.
  function ensureRange() {
    var r = liveRange();
    if (r) return r;
    if (!editable() || !S.range || !inBody(S.range.commonAncestorContainer)) return null;
    body.focus({ preventScroll: true });
    var s = window.getSelection();
    s.removeAllRanges();
    s.addRange(S.range);
    return s.getRangeAt(0);
  }
  function setCaret(node, offset) {
    if (doc.activeElement !== body && !body.contains(doc.activeElement)) body.focus({ preventScroll: true });
    var r = doc.createRange(), s = window.getSelection();
    r.setStart(node, offset);
    r.collapse(true);
    s.removeAllRanges();
    s.addRange(r);
  }
  function caretIn(el, atEnd) {
    fill(el);
    var last = el.lastChild;
    if (!atEnd) setCaret(el, 0);
    else if (last.nodeName === 'BR') setCaret(el, el.childNodes.length - 1);
    else if (last.nodeType === 3) setCaret(last, last.data.length);
    else setCaret(el, el.childNodes.length);
  }
  function textBefore(blk, r) {
    var t = doc.createRange();
    t.selectNodeContents(blk);
    t.setEnd(r.startContainer, r.startOffset);
    return t.toString().replace(/\u00a0/g, ' ');
  }
  // Run a DOM rewrite and put the selection back on the same nodes; `map` translates replaced elements.
  function keepSel(fn) {
    var s = window.getSelection(), a = s.anchorNode, ao = s.anchorOffset, f = s.focusNode, fo = s.focusOffset;
    var map = new Map();
    fn(map);
    if (!a) return;
    a = map.get(a) || a; f = map.get(f) || f;
    if (inBody(a) && inBody(f)) s.setBaseAndExtent(a, Math.min(ao, len(a)), f, Math.min(fo, len(f)));
  }
  function retag(el, tag, map) {
    var n = doc.createElement(tag);
    while (el.firstChild) n.appendChild(el.firstChild);
    el.replaceWith(n);
    if (map) map.set(el, n);
    return fill(n);
  }

  // =============================================================================
  // 2. Undo history: snapshots of the body with the selection, typing coalesced into word-sized steps
  // =============================================================================
  var hist = { stack: [], at: -1, dirty: false };
  function pathOf(node, offset) {
    var p = [];
    while (node && node !== body) {
      var par = node.parentNode;
      if (!par) return null;
      p.unshift(Array.prototype.indexOf.call(par.childNodes, node));
      node = par;
    }
    return node === body ? { p: p, o: offset } : null;
  }
  function nodeAt(pt) {
    var n = body;
    for (var i = 0; i < pt.p.length; i++) { n = n.childNodes[pt.p[i]]; if (!n) return null; }
    return n;
  }
  function selPaths() {
    var s = window.getSelection();
    return s.rangeCount && inBody(s.anchorNode) && inBody(s.focusNode) ? { a: pathOf(s.anchorNode, s.anchorOffset), f: pathOf(s.focusNode, s.focusOffset) } : null;
  }
  function snapshot() {
    // adjacent text nodes would not survive the innerHTML round trip, so the stored paths are taken after normalize()
    body.normalize();
    return { html: body.innerHTML, sel: selPaths() };
  }
  function histReset() { hist.stack = [snapshot()]; hist.at = 0; hist.dirty = false; }
  function histPush() {
    var snap = snapshot(), cur = hist.stack[hist.at];
    hist.dirty = false;
    if (cur && cur.html === snap.html) { cur.sel = snap.sel; return; }
    hist.stack.length = hist.at + 1;
    hist.stack.push(snap);
    if (hist.stack.length > 200) hist.stack.shift();
    hist.at = hist.stack.length - 1;
  }
  // Called before every change. With nothing pending, the current step remembers where the caret is now,
  // so undoing the change that follows puts the caret back where the user was.
  function histFlush() {
    if (hist.dirty) { histPush(); return; }
    var sel = selPaths();
    if (sel && hist.stack[hist.at]) hist.stack[hist.at].sel = sel;
  }
  function histGo(step) {
    histFlush();
    var to = hist.at + step, snap = hist.stack[to];
    if (!snap || !editable()) return false;
    hist.at = to;
    body.innerHTML = snap.html;
    var a = snap.sel && snap.sel.a && nodeAt(snap.sel.a), f = snap.sel && snap.sel.f && nodeAt(snap.sel.f);
    if (a && f) {
      body.focus({ preventScroll: true });
      window.getSelection().setBaseAndExtent(a, Math.min(snap.sel.a.o, len(a)), f, Math.min(snap.sel.f.o, len(f)));
    }
    afterRender();
    srcDirty = true;
    S.touch();
    queueRefresh();
    return true;
  }
  function commit() {
    histPush();
    srcDirty = true;
    S.touch();
    queueRefresh();
  }

  // =============================================================================
  // 3. Inline formatting engine: wraps or unwraps the text nodes of the selection one by one,
  //    so a selection across paragraphs, list items or existing marks never breaks the block structure
  // =============================================================================
  function textNodesIn(range) {
    if (range.collapsed) return [];
    var sc = range.startContainer, so = range.startOffset, ec = range.endContainer, eo = range.endOffset;
    if (ec.nodeType === 3 && eo < ec.data.length) ec.splitText(eo);
    if (sc.nodeType === 3 && so > 0) {
      var tail = sc.splitText(so);
      if (ec === sc) { ec = tail; eo -= so; }
      sc = tail; so = 0;
    }
    range.setStart(sc, so);
    range.setEnd(ec, eo);
    var scope = range.commonAncestorContainer.nodeType === 3 ? range.commonAncestorContainer.parentNode : range.commonAncestorContainer;
    var w = doc.createTreeWalker(scope, NodeFilter.SHOW_TEXT, null), out = [], n;
    while ((n = w.nextNode())) {
      if (!n.data.length || /^(UL|OL|TABLE|THEAD|TBODY|TR)$/.test(n.parentNode.tagName)) continue;
      if (n.parentNode.closest('pre, [contenteditable="false"]') && !n.parentNode.closest('figcaption')) continue;
      if (range.comparePoint(n, 0) === 0 && range.comparePoint(n, n.data.length) === 0) out.push(n);
    }
    return out;
  }
  // Split `anc` so that `node`, with the inline wrappers between them, becomes its only content.
  function isolate(node, anc) {
    var r = doc.createRange(), part;
    r.setStartAfter(node);
    r.setEndAfter(anc.lastChild);
    part = anc.cloneNode(false);
    part.appendChild(r.extractContents());
    if (part.textContent) anc.after(part);
    r.setStartBefore(anc.firstChild);
    r.setEndBefore(node);
    part = anc.cloneNode(false);
    part.appendChild(r.extractContents());
    if (part.textContent) anc.before(part);
  }
  function unwrap(el) {
    while (el.firstChild) el.parentNode.insertBefore(el.firstChild, el);
    el.remove();
  }
  // value === null removes the mark; toggle removes it when the whole selection already has it.
  function applyInline(tag, attr, value, toggle) {
    var range = ensureRange();
    if (!range || range.collapsed) { hint('Zaznacz tekst, aby zmienić jego wygląd.'); return false; }
    histFlush();
    var sel = attr ? tag + '[' + attr + ']' : tag, nodes = textNodesIn(range);
    if (!nodes.length) return false;
    var remove = value === null || (toggle && nodes.every(function (n) { return !!closestIn(n, sel); }));
    nodes.forEach(function (n) {
      var anc = closestIn(n, sel);
      if (anc) {
        isolate(n, anc);
        if (remove) unwrap(anc); else if (attr) anc.setAttribute(attr, value);
      } else if (!remove) {
        var el = doc.createElement(tag);
        if (attr) el.setAttribute(attr, value);
        n.parentNode.insertBefore(el, n);
        el.appendChild(n);
      }
    });
    // neighbours that ended up with the same mark become one element again
    if (!remove) nodes.forEach(function (n) {
      var w = closestIn(n, sel), prev = w && w.previousSibling;
      if (prev && prev.nodeType === 1 && prev.tagName === w.tagName && (!attr || prev.getAttribute(attr) === w.getAttribute(attr)) && prev.attributes.length === w.attributes.length) {
        while (w.firstChild) prev.appendChild(w.firstChild);
        w.remove();
      }
    });
    var first = nodes[0], last = nodes[nodes.length - 1];
    window.getSelection().setBaseAndExtent(first, 0, last, last.data.length);
    commit();
    return true;
  }

  // =============================================================================
  // 4. Blocks: paragraph style, lists, indents
  // =============================================================================
  function typeOf(node) {
    if (closestIn(node, 'pre')) return 'code';
    if (closestIn(node, 'blockquote')) return 'quote';
    var h = closestIn(node, 'h1, h2, h3');
    return h ? h.tagName.toLowerCase() : 'p';
  }
  // Paragraph-like blocks touched by the range: direct children of the body, or the paragraphs of a quote.
  function paraBlocks(r) {
    var own = blockOf(r.startContainer), t = doc.createRange();
    return $$('p, h1, h2, h3, pre', body).filter(function (b) {
      var par = b.parentNode;
      if (par !== body && !(par.tagName === 'BLOCKQUOTE' && par.parentNode === body)) return false;
      if (r.collapsed) return b === own;
      t.selectNodeContents(b);
      return r.compareBoundaryPoints(Range.START_TO_END, t) > 0 && r.compareBoundaryPoints(Range.END_TO_START, t) < 0;
    });
  }
  function plainText(el) {
    var c = el.cloneNode(true);
    $$('br', c).forEach(function (b) { b.replaceWith('\n'); });
    return c.textContent.replace(/\n$/, '');
  }
  function convert(b, target, map) {
    var q = b.parentNode.tagName === 'BLOCKQUOTE' ? b.parentNode : null;
    if (q) {
      // leave the quote: what follows the paragraph stays quoted in a quote of its own
      var after = doc.createElement('blockquote');
      while (b.nextSibling) after.appendChild(b.nextSibling);
      q.after(b);
      if (after.firstChild) b.after(after);
      if (!q.firstChild) q.remove();
    }
    if (b.tagName === 'PRE') {
      var p = doc.createElement('p');
      b.textContent.replace(/\n$/, '').split('\n').forEach(function (line, i) { if (i) p.appendChild(doc.createElement('br')); p.appendChild(doc.createTextNode(line)); });
      b.replaceWith(fill(p));
      map.set(b, p);
      b = p;
    }
    if (target === 'code') {
      var pre = doc.createElement('pre');
      pre.textContent = plainText(b);
      b.replaceWith(fill(pre));
      map.set(b, pre);
      return pre;
    }
    if (b.tagName !== 'P' && target === 'quote') b = retag(b, 'p', map);
    if (target === 'quote') {
      var bq = doc.createElement('blockquote');
      b.before(bq);
      bq.appendChild(b);
      return b;
    }
    return b.tagName.toLowerCase() === target ? b : retag(b, target, map);
  }
  function setBlock(type, blocks) {
    if (!blocks) {
      var r = ensureRange();
      if (!r) return false;
      blocks = paraBlocks(r);
    }
    if (!blocks.length) { hint('Styl akapitu działa w zwykłym tekście, poza listą i tabelą.'); return false; }
    histFlush();
    var target = blocks.every(function (b) { return typeOf(b) === type; }) ? 'p' : type, made;
    keepSel(function (map) {
      made = blocks.map(function (b) { return convert(b, target, map); });
      $$(':scope > blockquote', body).forEach(function (q) {
        while (q.isConnected && q.nextElementSibling && q.nextElementSibling.tagName === 'BLOCKQUOTE' && q.nextSibling === q.nextElementSibling) {
          var nx = q.nextElementSibling;
          while (nx.firstChild) q.appendChild(nx.firstChild);
          nx.remove();
        }
      });
    });
    // a block rebuilt from plain text (code) has new text nodes: the caret goes to its end
    var now = liveRange();
    if (!now || !made.some(function (b) { return b.contains(now.startContainer); })) caretIn(made[made.length - 1], true);
    commit();
    return true;
  }

  function listKind(list) { return list.tagName === 'OL' ? 'ol' : list.classList.contains('nt-tasks') ? 'tasks' : 'ul'; }
  function newList(kind) { var l = doc.createElement(kind === 'ol' ? 'ol' : 'ul'); if (kind === 'tasks') l.className = 'nt-tasks'; return l; }
  function setListKind(list, kind, map) {
    var out = list;
    if ((kind === 'ol') !== (list.tagName === 'OL')) {
      out = newList(kind);
      while (list.firstChild) out.appendChild(list.firstChild);
      list.replaceWith(out);
      map.set(list, out);
    }
    out.classList.toggle('nt-tasks', kind === 'tasks');
    if (!out.className) out.removeAttribute('class');
    $$(':scope > li', out).forEach(function (li) {
      if (kind !== 'tasks') li.removeAttribute('data-checked');
      else if (!li.hasAttribute('data-checked')) li.setAttribute('data-checked', 'false');
    });
  }
  function unlist(list, map) {
    var ref = list;
    $$(':scope > li', list).forEach(function (li) {
      var p = doc.createElement('p'), nested = [];
      Array.prototype.slice.call(li.childNodes).forEach(function (c) { if (c.nodeType === 1 && /^(UL|OL)$/.test(c.tagName)) nested.push(c); else p.appendChild(c); });
      map.set(li, fill(p));
      ref.after(p);
      ref = p;
      nested.forEach(function (n) { ref.after(n); ref = n; });
    });
    list.remove();
  }
  function toggleList(kind) {
    var r = ensureRange();
    if (!r) return false;
    var li = closestIn(r.startContainer, 'li');
    if (li && li.parentNode.parentNode !== body && listKind(li.parentNode) === kind) return outdent();
    histFlush();
    if (li) {
      keepSel(function (map) { if (listKind(li.parentNode) === kind) unlist(li.parentNode, map); else setListKind(li.parentNode, kind, map); });
      commit();
      return true;
    }
    var blocks = paraBlocks(r).filter(function (b) { return b.parentNode === body && b.tagName !== 'PRE'; });
    if (!blocks.length) { hint('Listę można zacząć w zwykłym akapicie.'); return false; }
    keepSel(function (map) {
      var list = newList(kind);
      blocks[0].before(list);
      blocks.forEach(function (b) {
        var item = retag(b, 'li', map);
        if (kind === 'tasks') item.setAttribute('data-checked', 'false');
        list.appendChild(item);
      });
    });
    commit();
    return true;
  }
  function caretItem() { var r = ensureRange(); return r ? closestIn(r.startContainer, 'li') : null; }
  function indent() {
    var li = caretItem(), prev = li && li.previousElementSibling;
    if (!li) { hint('Wcięcia działają w listach: ustaw kursor w punkcie listy.'); return false; }
    if (!prev) { hint('Pierwszego punktu listy nie można wciąć głębiej.'); return false; }
    histFlush();
    keepSel(function () {
      var sub = prev.lastElementChild;
      if (!sub || !/^(UL|OL)$/.test(sub.tagName)) { sub = newList(listKind(li.parentNode)); prev.appendChild(sub); }
      sub.appendChild(li);
    });
    commit();
    return true;
  }
  function outdent() {
    var li = caretItem();
    if (!li) { hint('Wcięcia działają w listach: ustaw kursor w punkcie listy.'); return false; }
    histFlush();
    var list = li.parentNode, host = list.parentNode.tagName === 'LI' ? list.parentNode : null;
    keepSel(function (map) {
      var rest = [], n = li.nextElementSibling;
      while (n) { rest.push(n); n = n.nextElementSibling; }
      if (host) {
        // the items below follow the moved one as its own sub-list
        if (rest.length) {
          var sub = li.lastElementChild;
          if (!sub || !/^(UL|OL)$/.test(sub.tagName)) { sub = newList(listKind(list)); li.appendChild(sub); }
          rest.forEach(function (x) { sub.appendChild(x); });
        }
        host.after(li);
      } else {
        // top level: the item becomes a paragraph and the list is split around it
        var p = doc.createElement('p'), tail = rest.length ? list.cloneNode(false) : null, nested = [];
        Array.prototype.slice.call(li.childNodes).forEach(function (c) { if (c.nodeType === 1 && /^(UL|OL)$/.test(c.tagName)) nested.push(c); else p.appendChild(c); });
        rest.forEach(function (x) { tail.appendChild(x); });
        list.after(fill(p));
        var ref = p;
        nested.forEach(function (x) { ref.after(x); ref = x; });
        if (tail) ref.after(tail);
        map.set(li, p);
        li.remove();
      }
      if (!list.children.length) list.remove();
    });
    commit();
    return true;
  }

  // Where a new block goes: after the top-level block holding the caret; an empty paragraph is replaced.
  function insertBlock(el) {
    var r = ensureRange(), at = r ? topOf(r.startContainer.nodeType === 1 && r.startContainer === body ? body.childNodes[r.startOffset] || body.lastChild : r.startContainer) : body.lastElementChild;
    if (!at) body.appendChild(el);
    else if (at.tagName === 'P' && isBlank(at)) at.replaceWith(el);
    else at.after(el);
    if (!el.nextElementSibling) el.after(emptyPara());
    return el;
  }
  function insertRule() {
    if (!editable()) return;
    histFlush();
    var hr = insertBlock(doc.createElement('hr'));
    caretIn(hr.nextElementSibling);
    commit();
  }
  function toggleCallout() {
    var r = ensureRange();
    if (!r) return;
    histFlush();
    var co = closestIn(r.startContainer, '.nt-callout'), blk = blockOf(r.startContainer);
    if (co) {
      var ps = $$(':scope > p', co), ref = co;
      ps.forEach(function (p) { ref.after(p); ref = p; });
      co.remove();
      caretIn(ps[0] || body.appendChild(emptyPara()), true);
    } else {
      co = make('aside', 'nt-callout', '<div class="nt-callout-title">Uwaga</div>');
      co.setAttribute('data-kind', 'info');
      if (blk && blk.tagName === 'P' && blk.parentNode === body && !isBlank(blk)) { blk.before(co); co.appendChild(blk); caretIn(blk, true); }
      else { insertBlock(co); caretIn(co.appendChild(emptyPara())); }
    }
    commit();
  }

  // =============================================================================
  // 5. Links
  // =============================================================================
  var linkMenu = null, linkCtx = null;
  function cleanUrl(v) {
    v = String(v || '').trim();
    if (!v) return '';
    if (/^(https?:\/\/|mailto:)/i.test(v)) return v;
    // anything else with a scheme is refused: the editor never writes javascript: or data: into href
    if (/^[a-z][a-z0-9+.-]*:/i.test(v)) return '';
    return 'https://' + v;
  }
  function paint(range) {
    if (!window.Highlight || !window.CSS || !CSS.highlights) return;
    if (range && !range.collapsed) CSS.highlights.set('n2-sel', new Highlight(range)); else CSS.highlights.delete('n2-sel');
  }
  function linkOpened() {
    var r = S.range && inBody(S.range.commonAncestorContainer) ? S.range.cloneRange() : null;
    if (!r || !editable()) { S.closeMenu(); hint('Ustaw kursor w treści notatki, aby wstawić link.'); return; }
    var a = closestIn(r.startContainer, 'a:not(.nt-wikilink)'), input = $('input', linkMenu);
    linkCtx = { range: r, a: a };
    if (a) { var whole = doc.createRange(); whole.selectNodeContents(a); paint(whole); } else paint(r);
    input.value = a ? a.getAttribute('href') : '';
    $('[data-n2-link="remove"]', linkMenu).hidden = !a;
    input.focus();
    input.select();
  }
  function linkClose(apply) {
    var ctx = linkCtx;
    if (!ctx) return;
    linkCtx = null;
    paint(null);
    S.closeMenu();
    if (!ctx.range || !inBody(ctx.range.commonAncestorContainer)) return;
    body.focus({ preventScroll: true });
    var s = window.getSelection();
    s.removeAllRanges();
    s.addRange(ctx.range);
    if (!apply) return;
    var url = apply === 'remove' ? '' : cleanUrl($('input', linkMenu).value);
    if (apply !== 'remove' && !url) { hint('Podaj adres zaczynający się od https:// albo mailto:.'); return; }
    histFlush();
    if (ctx.a && ctx.a.isConnected) {
      if (url) ctx.a.setAttribute('href', url); else { var kids = Array.prototype.slice.call(ctx.a.childNodes); unwrap(ctx.a); if (kids.length) s.setBaseAndExtent(kids[0], 0, kids[kids.length - 1], len(kids[kids.length - 1])); }
      commit();
    } else if (url && ctx.range.collapsed) {
      var a = doc.createElement('a'), tail = doc.createTextNode('\u00a0');
      a.setAttribute('href', url);
      a.textContent = url.replace(/^(https?:\/\/|mailto:)/i, '');
      ctx.range.insertNode(tail);
      ctx.range.insertNode(a);
      setCaret(tail, 1);
      commit();
    } else if (url) applyInline('a', 'href', url);
  }

  // =============================================================================
  // 6. Typed menus: "/" commands and "[[" note suggestions. The focus never leaves the note.
  // =============================================================================
  var SLASH = [
    { icon: 'heading', label: 'Nagłówek 1', kbd: '#', keys: 'h1 tytul', run: function () { setBlock('h1'); } },
    { icon: 'heading', label: 'Nagłówek 2', kbd: '##', keys: 'h2 sekcja', run: function () { setBlock('h2'); } },
    { icon: 'heading', label: 'Nagłówek 3', kbd: '###', keys: 'h3 podsekcja', run: function () { setBlock('h3'); } },
    { icon: 'list', label: 'Lista', kbd: '-', keys: 'punktowana wypunktowanie', run: function () { toggleList('ul'); } },
    { icon: 'check-square', label: 'Lista zadań', kbd: '[ ]', keys: 'todo do zrobienia checkbox', run: function () { toggleList('tasks'); } },
    { icon: 'table', label: 'Tabela', keys: 'siatka kolumny wiersze', run: function () { openGrid(caretAnchor()); } },
    { icon: 'image', label: 'Obraz', keys: 'zdjecie grafika zalacznik', run: function () { insertUpload(); } },
    { icon: 'callout', label: 'Blok wyróżniony', keys: 'uwaga ramka callout', run: function () { toggleCallout(); } },
    { icon: 'quote', label: 'Cytat', kbd: '>', keys: 'cytat', run: function () { setBlock('quote'); } },
    { icon: 'code', label: 'Kod', kbd: '```', keys: 'blok kodu pre', run: function () { setBlock('code'); } },
    { icon: 'minus', label: 'Linia', kbd: '---', keys: 'separator pozioma', run: function () { insertRule(); } },
    { icon: 'wikilink', label: 'Wiki-link', kbd: '[[', keys: 'link do notatki', run: function () { startWiki(); } },
    { icon: 'strikethrough', label: 'Przekreślenie', keys: 'skreslenie przekreslony', run: function () { if (selectBlock()) { S.exec('strikeThrough'); caretToEnd(); } } },
    { icon: 'highlighter', label: 'Wyróżnienie', keys: 'zakreslacz podswietlenie', run: function () { if (selectBlock()) { applyInline('mark', null, '', true); caretToEnd(); } } },
    { icon: 'color', label: 'Kolor tekstu', keys: 'barwa kolorowy', run: function () { if (selectBlock()) { S.openMenu('color', caretAnchor()); menuOpened('color'); } } },
    { icon: 'indent', label: 'Zwiększ wcięcie', kbd: 'Tab', keys: 'wciecie glebiej', run: function () { indent(); } },
    { icon: 'outdent', label: 'Zmniejsz wcięcie', keys: 'wciecie plycej', run: function () { outdent(); } },
    { icon: 'mic', label: 'Dyktuj', keys: 'dyktowanie mikrofon glos', run: function () { if (!NT.run('dict.start', undefined, null, S)) NT.run('go.dictate', undefined, null, S); } }
  ];
  // A slash command has no selection to work on, so a text mark chosen there covers the whole line the caret is in.
  function selectBlock() {
    var r = ensureRange(), blk = r && blockOf(r.startContainer);
    if (!blk || isBlank(blk)) { hint('Ta linia jest pusta. Napisz tekst, a potem nadaj mu wygląd.'); return false; }
    var w = doc.createRange(), s = window.getSelection();
    w.selectNodeContents(blk);
    s.removeAllRanges();
    s.addRange(w);
    S.onSelection();
    return true;
  }
  function caretToEnd() { var r = liveRange(); if (r) window.getSelection().collapseToEnd(); }
  var trig = null;
  var trigEl = make('div', 'n2-list nt-float'), pin = make('span', 'n2-pin');
  trigEl.hidden = true;
  layer.appendChild(trigEl);
  layer.appendChild(pin);

  function slashItems(q) {
    var fq = fold(q.trim());
    if (!fq) return SLASH.map(function (it) { return { icon: it.icon, html: esc(it.label), kbd: it.kbd, run: it.run }; });
    return SLASH.map(function (it, i) {
      var m = NT.fuzzy(fq, fold(it.label + ' ' + it.keys));
      return m && { icon: it.icon, html: NT.highlight(it.label, m.pos), kbd: it.kbd, run: it.run, score: m.score, i: i };
    }).filter(Boolean).sort(function (a, b) { return b.score - a.score || a.i - b.i; });
  }
  function wikiItems(q) {
    var fq = fold(q.trim()), cur = S.active, out;
    function row(n, pos) { return { icon: 'file-text', html: NT.highlight(n.title || 'Bez tytułu', pos), meta: esc(D.folderPath(n.folder).join(' / ')), note: n }; }
    if (!fq) {
      out = D.notes.filter(function (n) { return !n.trashed && n.id !== cur; }).sort(function (a, b) { return a.modified < b.modified ? 1 : a.modified > b.modified ? -1 : 0; }).slice(0, 7).map(function (n) { return row(n, null); });
    } else {
      var hits = [];
      for (var i = 0; i < D.notes.length; i++) {
        var n = D.notes[i];
        if (n.trashed || n.id === cur) continue;
        var m = NT.fuzzy(fq, n._t || (n._t = fold(n.title)));
        if (m) hits.push({ n: n, m: m, i: i });
      }
      hits.sort(function (a, b) { return b.m.score - a.m.score || a.i - b.i; });
      out = hits.slice(0, 7).map(function (h) { return row(h.n, h.m.pos); });
      out.push({ icon: 'plus', html: 'Utwórz notatkę „' + esc(q.trim()) + '”', create: q.trim() });
    }
    return out;
  }
  function trigQuery() {
    var r = liveRange(), mark = trig.kind === 'wiki' ? '[[' : '/';
    if (!r || !r.collapsed || r.startContainer !== trig.node || !trig.node.isConnected) return null;
    if (trig.node.data.substr(trig.start, mark.length) !== mark || r.startOffset < trig.start + mark.length) return null;
    // one closing bracket is still part of typing "]]"
    var q = trig.node.data.slice(trig.start + mark.length, r.startOffset).replace(/\u00a0/g, ' ').replace(/\]$/, '');
    return /[\n\]]/.test(q) ? null : q;
  }
  function trigRect() {
    var r = doc.createRange();
    r.setStart(trig.node, trig.start);
    r.setEnd(trig.node, Math.min(trig.node.data.length, trig.start + 1));
    return r.getBoundingClientRect();
  }
  function renderTrig() {
    var rows = trig.items.map(function (it, i) {
      return '<div class="n2-item' + (i === trig.sel ? ' sel' : '') + (it.create ? ' is-create' : '') + '" role="option" data-i="' + i + '" aria-selected="' + (i === trig.sel) + '">' + icon(it.icon) +
        '<span class="t">' + it.html + '</span>' + (it.meta ? '<span class="m">' + it.meta + '</span>' : it.kbd ? '<kbd>' + esc(it.kbd) + '</kbd>' : '') + '</div>';
    }).join('');
    var head = trig.kind === 'wiki' ? '<div class="n2-sec">' + (trig.q.trim() ? 'Link do notatki' : 'Ostatnio zmieniane') + '</div>' : '';
    trigEl.className = 'n2-list nt-float' + (trig.kind === 'wiki' ? ' is-wide' : '');
    trigEl.innerHTML = '<div class="n2-rows" role="listbox" aria-label="' + (trig.kind === 'wiki' ? 'Notatki' : 'Polecenia') + '">' + head + (rows || '<div class="n2-empty">Brak poleceń pasujących do „' + esc(trig.q) + '”</div>') + '</div>' +
      '<div class="n2-foot"><span><kbd>↑</kbd><kbd>↓</kbd>wybierz</span><span><kbd>Enter</kbd>wstaw</span><span><kbd>Esc</kbd>zamknij</span></div>';
  }
  function markSel(reveal) {
    $$('.n2-item', trigEl).forEach(function (el, i) {
      var on = i === trig.sel;
      el.classList.toggle('sel', on);
      el.setAttribute('aria-selected', on ? 'true' : 'false');
      if (on && reveal) {
        var box = el.parentNode;
        if (el.offsetTop < box.scrollTop) box.scrollTop = el.offsetTop - 5;
        else if (el.offsetTop + el.offsetHeight > box.scrollTop + box.clientHeight) box.scrollTop = el.offsetTop + el.offsetHeight - box.clientHeight + 5;
      }
    });
  }
  function updateTrig() {
    var q = trigQuery();
    if (q === null) { closeTrig(); return; }
    if (q !== trig.q) {
      trig.q = q;
      trig.items = trig.kind === 'wiki' ? wikiItems(q) : slashItems(q);
      trig.sel = 0;
      // a command name never has a space after a miss: the user is writing a sentence that starts with a slash
      if (trig.kind === 'slash' && !trig.items.length && /\s/.test(q)) { closeTrig(); return; }
      renderTrig();
    }
    trigEl.hidden = false;
    placeTrig();
  }
  // The menu never covers the line being typed: below when it fits, else above, else shrunk into the larger side.
  function placeTrig() {
    var L = layer.getBoundingClientRect(), rect = trigRect(), top = Math.max(L.top, toolbarBottom()) + 8;
    var below = L.bottom - 8 - rect.bottom - 6, above = rect.top - 6 - top;
    trigEl.style.maxHeight = '';
    // below is the expected place: the menu goes up only when the room below would show fewer than about six rows
    var h = trigEl.offsetHeight, up = h > below && below < 230 && above > below;
    if (h > (up ? above : below)) trigEl.style.maxHeight = Math.max(120, Math.floor(up ? above : below)) + 'px';
    NT.place(trigEl, rect, { gap: 6, side: up ? 'top' : 'bottom', minTop: toolbarBottom() + 8 });
    markSel(true);
  }
  function openTrig(kind, node, start) {
    S.closeMenu();
    trig = { kind: kind, node: node, start: start, q: null, items: [], sel: 0 };
    updateTrig();
  }
  function closeTrig() { trig = null; trigEl.hidden = true; }
  function pickTrig(i) {
    var it = trig.items[i], r = liveRange(), node = trig.node, start = trig.start, kind = trig.kind;
    if (!it || !r) { closeTrig(); return; }
    closeTrig();
    hist.dirty = false;
    var del = doc.createRange();
    // a command typed at the end of a line takes the space before the slash with it
    if (kind === 'slash' && start > 0 && /\s/.test(node.data[start - 1]) && r.startOffset === node.data.length && !node.nextSibling) start--;
    del.setStart(node, start);
    del.setEnd(r.startContainer, r.startOffset);
    del.deleteContents();
    if (kind === 'slash') {
      var blk = blockOf(node);
      if (!node.data) { node.remove(); caretIn(blk || body.appendChild(emptyPara())); } else setCaret(node, start);
      it.run();
      histPush();
      srcDirty = true;
      queueRefresh();
      return;
    }
    var n = it.note || createNote(it.create);
    insertWiki(del, n.id, n.title);
    if (it.create) S.toast('Utworzono notatkę: ' + n.title, { icon: 'plus' });
  }
  function insertWiki(range, id, label) {
    var a = make('a', 'nt-wikilink' + (id ? '' : ' is-missing')), tail = doc.createTextNode('\u00a0');
    a.setAttribute('data-note', id || '');
    a.textContent = label;
    range.insertNode(tail);
    range.insertNode(a);
    setCaret(tail, 1);
    commit();
  }
  function createNote(title) {
    var seq = 1, cur = D.note(S.active);
    while (D.note('new-' + seq)) seq++;
    var stamp = cur ? cur.modified : D.today + ' 12:41';
    var n = { id: 'new-' + seq, title: title, folder: cur ? cur.folder : 'pomysly', tags: [], created: stamp, modified: stamp, author: D.me, version: 1, words: 0, excerpt: '', links: [] };
    D.addNote(n);
    D.setContent(n.id, '<p><br></p>');
    S.lists.forEach(function (l) { l.compute(true); });
    S.refreshCounts();
    return n;
  }
  // "]]" typed by hand closes the link: an exact title wins, anything else stays a link to a note that does not exist yet
  function closeWikiTyped() {
    var r = liveRange(), q = trig.node.data.slice(trig.start + 2, r.startOffset - 2).replace(/\u00a0/g, ' ').trim(), node = trig.node, start = trig.start;
    closeTrig();
    if (!q) return false;
    var fq = fold(q), hit = null;
    for (var i = 0; i < D.notes.length && !hit; i++) if (!D.notes[i].trashed && fold(D.notes[i].title) === fq) hit = D.notes[i];
    var del = doc.createRange();
    del.setStart(node, start);
    del.setEnd(r.startContainer, r.startOffset);
    del.deleteContents();
    hist.dirty = false;
    insertWiki(del, hit ? hit.id : '', hit ? hit.title : q);
    return true;
  }
  function startWiki() {
    var r = ensureRange();
    if (!r || !editable()) { hint('Ustaw kursor w treści notatki, aby wstawić link.'); return; }
    if (closestIn(r.startContainer, 'pre, figure')) return;
    histFlush();
    var seed = r.collapsed ? '' : r.toString().replace(/\s+/g, ' ').trim().slice(0, 60);
    r.deleteContents();
    var t = doc.createTextNode('[[' + seed);
    r.insertNode(t);
    setCaret(t, t.data.length);
    // merge with the surrounding text now, so the trigger node survives the next history snapshot
    t.parentNode.normalize();
    r = liveRange();
    hist.dirty = true;
    S.touch();
    if (r && r.startContainer.nodeType === 3) openTrig('wiki', r.startContainer, r.startOffset - seed.length - 2);
  }
  function caretAnchor() {
    var r = liveRange(), rect = r ? r.getBoundingClientRect() : null;
    if (r && (!rect || (!rect.width && !rect.height))) { var blk = blockOf(r.startContainer); rect = blk ? blk.getBoundingClientRect() : body.getBoundingClientRect(); rect = { left: rect.left, right: rect.left, top: rect.top, bottom: rect.top + 24, width: 0, height: 24 }; }
    rect = rect || body.getBoundingClientRect();
    // notatki.js treats a menu anchor as an element, so the caret gets a real, invisible one in the layer
    var L = layer.getBoundingClientRect();
    pin.style.left = Math.round(rect.left - L.left) + 'px';
    pin.style.top = Math.round(rect.top - L.top) + 'px';
    pin.style.height = Math.round(rect.height) + 'px';
    return pin;
  }
  trigEl.addEventListener('mousedown', function (e) { e.preventDefault(); });
  trigEl.addEventListener('mousemove', function (e) {
    var it = e.target.closest('.n2-item');
    if (it && trig && +it.getAttribute('data-i') !== trig.sel) { trig.sel = +it.getAttribute('data-i'); markSel(false); }
  });
  trigEl.addEventListener('click', function (e) { var it = e.target.closest('.n2-item'); if (it && trig) pickTrig(+it.getAttribute('data-i')); });

  // =============================================================================
  // 7. Typing: markdown shortcuts, Enter, Backspace and Tab where the browser default is not what an editor does
  // =============================================================================
  var escapeEl = null, composing = false;
  try { doc.execCommand('defaultParagraphSeparator', false, 'p'); } catch (e) { /* older engines keep their default */ }

  function onTyped(d, r) {
    var node = r.startContainer, off = r.startOffset;
    if (node.nodeType !== 3) return false;
    var blk = blockOf(node);
    if (!blk || blk.tagName === 'PRE' || closestIn(node, 'code, figcaption')) return false;
    // the hard space left after an inserted link or mark becomes a plain one as soon as a word follows it
    if (d !== ' ' && off >= 2 && node.data[off - 2] === '\u00a0' && !/\s/.test(node.data[off - 3] || 'x')) node.replaceData(off - 2, 1, ' ');
    var before = node.data.slice(0, off).replace(/\u00a0/g, ' '), m, t;
    if (d === ' ') {
      var pre = textBefore(blk, r);
      m = /^(#{1,3}|[-*]|1\.|>|\[ ?\]|\[x\]|```) $/.exec(pre);
      if (!m) return false;
      var key = m[1], plain = blk.tagName === 'P' && blk.parentNode === body, task = /^\[/.test(key);
      if (!plain && !(task && blk.tagName === 'LI')) return false;
      // the literally typed text stays as its own undo step, so one undo takes back only the conversion
      histPush();
      t = doc.createRange();
      t.setStart(blk, 0);
      t.setEnd(node, off);
      t.deleteContents();
      fill(blk);
      caretIn(blk);
      if (blk.tagName === 'LI') {
        var list = blk.parentNode;
        keepSel(function (map) { setListKind(list, 'tasks', map); });
        if (key === '[x]') blk.setAttribute('data-checked', 'true');
      } else if (key[0] === '#') setBlock('h' + key.length, [blk]);
      else if (key === '>') setBlock('quote', [blk]);
      else if (key === '```') setBlock('code', [blk]);
      else {
        toggleList(key === '1.' ? 'ol' : task ? 'tasks' : 'ul');
        if (key === '[x]') { var li = caretItem(); if (li) li.setAttribute('data-checked', 'true'); }
      }
      return true;
    }
    if (d === '*' || d === '`') {
      m = d === '*' ? /\*\*([^*\s](?:[^*]*[^*\s])?)\*\*$/.exec(before) : /`([^`]+)`$/.exec(before);
      if (!m) return false;
      histPush();
      t = doc.createRange();
      t.setStart(node, off - m[0].length);
      t.setEnd(node, off);
      t.deleteContents();
      var el = doc.createElement(d === '*' ? 'b' : 'code');
      el.textContent = m[1];
      t.insertNode(el);
      setCaret(el.firstChild, m[1].length);
      escapeEl = el;
      return true;
    }
    if (d === '-' && blk.tagName === 'P' && blk.parentNode === body && blk.textContent === '---') {
      var hr = doc.createElement('hr');
      histPush();
      blk.replaceWith(hr);
      if (!hr.nextElementSibling) hr.after(emptyPara());
      caretIn(hr.nextElementSibling);
      return true;
    }
    if (d === '[' && !trig && /\[\[$/.test(before)) { openTrig('wiki', node, off - 2); return false; }
    if (d === '/' && !trig && (textBefore(blk, r) === '/' || / \/$/.test(before))) { openTrig('slash', node, off - 1); return false; }
    if (d === ']' && trig && trig.kind === 'wiki' && trig.node === node && /\]\]$/.test(before)) return closeWikiTyped();
    return false;
  }
  function afterInput(type, data) {
    var done = false, r = liveRange();
    if (!body.firstChild) { body.appendChild(emptyPara()); caretIn(body.firstChild); }
    if (type === 'insertText' && data && data.length === 1 && r && r.collapsed && !composing) done = onTyped(data, r);
    if (type === 'insertParagraph' && r) {
      var blk = blockOf(r.startContainer);
      if (blk && isBlank(blk)) {
        // a new line never inherits a heading, a lead paragraph or a ticked checkbox
        if (/^H[1-3]$/.test(blk.tagName)) { blk = retag(blk, 'p'); caretIn(blk); }
        blk.removeAttribute('class');
        if (blk.tagName === 'LI' && blk.parentNode.classList.contains('nt-tasks')) blk.setAttribute('data-checked', 'false');
        else blk.removeAttribute('data-checked');
      }
    }
    if (done || !(type === 'insertText' && data && !/\s/.test(data)) && !/^delete/.test(type)) histPush(); else hist.dirty = true;
    srcDirty = true;
    if (trig) updateTrig();
    queueRefresh();
  }
  body.addEventListener('compositionstart', function () { composing = true; });
  body.addEventListener('compositionend', function () { composing = false; });
  body.addEventListener('beforeinput', function (e) {
    if (e.inputType === 'historyUndo' || e.inputType === 'historyRedo') { e.preventDefault(); histGo(e.inputType === 'historyUndo' ? -1 : 1); return; }
    if (!hist.dirty) histFlush();
    if (e.inputType !== 'insertText' || !escapeEl) return;
    // text typed right after `**bold**` or `code` continues outside the mark
    var el = escapeEl, r = liveRange();
    escapeEl = null;
    if (!e.data || !r || !r.collapsed || !el.isConnected) return;
    var t = doc.createRange(), at = false;
    if (el.contains(r.startContainer)) { t.setStart(r.startContainer, r.startOffset); t.setEndAfter(el.lastChild); at = t.toString() === ''; }
    else at = r.startContainer === el.parentNode && r.startContainer.childNodes[r.startOffset - 1] === el;
    if (!at) return;
    e.preventDefault();
    var text = doc.createTextNode(e.data === ' ' ? '\u00a0' : e.data);
    el.after(text);
    setCaret(text, text.data.length);
    S.touch();
    afterInput('insertText', e.data);
  });
  body.addEventListener('input', function (e) { afterInput(e.inputType || '', e.data); });

  function preCaret(pre, r) { var t = doc.createRange(); t.selectNodeContents(pre); t.setEnd(r.startContainer, r.startOffset); return t.toString().length; }
  function preSet(pre, text, caret) { pre.textContent = text; fill(pre); if (pre.firstChild.nodeType === 3) setCaret(pre.firstChild, Math.min(caret, text.length)); else caretIn(pre); }
  function paraAfter(el) { var p = emptyPara(); el.after(p); caretIn(p); return p; }

  function onEnter(e, r) {
    var blk = blockOf(r.startContainer);
    if (!blk || e.shiftKey) return;
    var tag = blk.tagName, box = blk.parentNode;
    if (tag === 'PRE') {
      e.preventDefault();
      histFlush();
      r.deleteContents();
      var off = preCaret(blk, r), text = blk.textContent;
      if (/^\n?$/.test(text.slice(off)) && (text[off - 1] === '\n' || !text)) {
        // Enter on an empty last line leaves the code block
        blk.textContent = text.slice(0, off).replace(/\n+$/, '');
        fill(blk);
        paraAfter(blk);
      } else preSet(blk, text.slice(0, off) + (off === text.length ? '\n\n' : '\n') + text.slice(off), off + 1);
      commit();
    } else if (tag === 'TD' || tag === 'TH') {
      e.preventDefault();
      var table = blk.closest('table'), next = table.rows[blk.parentNode.rowIndex + 1];
      if (next) selectCell(next.cells[Math.min(blk.cellIndex, next.cells.length - 1)]);
      else { var wrap = topOf(table), after = wrap.nextElementSibling; if (after && after.tagName === 'P') caretIn(after); else { histFlush(); paraAfter(wrap); commit(); } }
    } else if (tag === 'FIGCAPTION') {
      e.preventDefault();
      var fig = topOf(blk), nx = fig.nextElementSibling;
      if (nx && nx.tagName === 'P') caretIn(nx); else { histFlush(); paraAfter(fig); commit(); }
    } else if (blk.classList.contains('nt-callout-title')) {
      e.preventDefault();
      var first = $(':scope > p', box);
      if (first) caretIn(first); else { histFlush(); caretIn(box.appendChild(emptyPara())); commit(); }
    } else if (tag === 'P' && isBlank(blk) && box !== body && (box.tagName === 'BLOCKQUOTE' || box.classList.contains('nt-callout'))) {
      // an empty line at the end of a quote or a callout continues below it
      e.preventDefault();
      histFlush();
      var host = box;
      blk.remove();
      if (isBlank(host) && !$('.nt-callout-title', host)) { var p = emptyPara(); host.replaceWith(p); caretIn(p); } else paraAfter(host);
      commit();
    } else histFlush();
  }
  function onBackspace(e, r) {
    if (!r.collapsed) return;
    var blk = blockOf(r.startContainer);
    if (!blk || textBefore(blk, r) !== '') return;
    var quoted = blk.tagName === 'P' && blk.parentNode.tagName === 'BLOCKQUOTE' && blk === blk.parentNode.firstElementChild;
    if (!/^H[1-3]$/.test(blk.tagName) && !quoted && !(blk.tagName === 'PRE' && isBlank(blk))) return;
    // Backspace at the start of a styled block first removes the style
    e.preventDefault();
    setBlock(typeOf(blk), [blk]);
  }
  function onTab(e, r) {
    var cell = closestIn(r.startContainer, 'td, th'), pre = closestIn(r.startContainer, 'pre');
    if (cell) { e.preventDefault(); moveCell(cell, e.shiftKey ? -1 : 1); }
    else if (closestIn(r.startContainer, 'li')) { e.preventDefault(); if (e.shiftKey) outdent(); else indent(); }
    else if (pre && !e.shiftKey) {
      e.preventDefault();
      histFlush();
      r.deleteContents();
      var off = preCaret(pre, r), text = pre.textContent;
      preSet(pre, text.slice(0, off) + '  ' + text.slice(off), off + 2);
      commit();
    }
  }
  body.addEventListener('keydown', function (e) {
    var mod = e.metaKey || e.ctrlKey, k = e.key;
    if (mod && !e.altKey && (k === 'z' || k === 'Z' || k === 'y' || k === 'Y')) {
      e.preventDefault();
      histGo((k === 'y' || k === 'Y' || e.shiftKey) ? 1 : -1);
      return;
    }
    if (selImg) {
      if (k === 'Backspace' || k === 'Delete') { e.preventDefault(); removeBlock(selImg, 'Usunięto obraz'); return; }
      if (k === 'Enter') { e.preventDefault(); var cap = $('figcaption', selImg); selectImage(null); if (cap && editable()) caretIn(cap, true); return; }
      if (k === 'Escape' || k.length === 1) selectImage(null);
    }
    if (!editable()) return;
    var r = liveRange();
    if (!r) return;
    if (k === 'Enter') onEnter(e, r);
    else if (k === 'Backspace') onBackspace(e, r);
    else if (k === 'Tab' && !mod && !e.altKey) onTab(e, r);
    else if (/^(Arrow|Home|End|Page)/.test(k)) histFlush();
  });

  // =============================================================================
  // 8. Tables: grid picker, cell navigation, row and column operations
  // =============================================================================
  var GRID_COLS = 8, GRID_ROWS = 6, gridMenu = null, grid = { c: 3, r: 3 }, hoverTable = null, drawnTable = null, ctxT = null;
  var ALIGN = { left: 'M4 6h16M4 12h10M4 18h13', center: 'M4 6h16M7 12h10M5.5 18h13', right: 'M4 6h16M10 12h10M7 18h13' };

  function gridSet(c, r) {
    grid.c = clamp(c, 1, GRID_COLS);
    grid.r = clamp(r, 2, GRID_ROWS);
    $$('.n2-grid i', gridMenu).forEach(function (cell) { cell.classList.toggle('on', +cell.getAttribute('data-c') <= grid.c && +cell.getAttribute('data-r') <= grid.r); });
    $('.n2-grid-label', gridMenu).textContent = grid.c + ' ' + NT.plural(grid.c, 'kolumna', 'kolumny', 'kolumn') + ' × ' + grid.r + ' ' + NT.plural(grid.r, 'wiersz', 'wiersze', 'wierszy');
  }
  function openGrid(anchor) {
    if (!editable()) return;
    S.openMenu('grid', anchor);
    gridSet(3, 3);
  }
  function tableHtml(cols, rows) {
    var cells = function (tag) { var s = ''; for (var i = 0; i < cols; i++) s += '<' + tag + '><br></' + tag + '>'; return s; }, bodyRows = '';
    for (var r = 1; r < rows; r++) bodyRows += '<tr>' + cells('td') + '</tr>';
    return '<table><thead><tr>' + cells('th') + '</tr></thead><tbody>' + bodyRows + '</tbody></table>';
  }
  function insertTable(cols, rows) {
    if (!ensureRange()) { hint('Ustaw kursor w treści notatki, aby wstawić tabelę.'); return; }
    histFlush();
    var wrap = insertBlock(make('div', 'nt-table-wrap', tableHtml(cols, rows)));
    caretIn($('th', wrap));
    commit();
  }
  function selectCell(c) {
    if (isBlank(c)) { caretIn(c); return; }
    if (doc.activeElement !== body) body.focus({ preventScroll: true });
    var r = doc.createRange(), s = window.getSelection();
    r.selectNodeContents(c);
    s.removeAllRanges();
    s.addRange(r);
  }
  function addRow(table, at) {
    var head = table.rows[0], tr = doc.createElement('tr'), tb = table.tBodies[0] || table.appendChild(doc.createElement('tbody'));
    for (var i = 0; i < head.cells.length; i++) {
      var td = make('td', '', '<br>'), a = head.cells[i].getAttribute('data-align');
      if (a) td.setAttribute('data-align', a);
      tr.appendChild(td);
    }
    var ref = table.rows[at];
    tb.insertBefore(tr, ref && ref.parentNode === tb ? ref : null);
    return tr;
  }
  function addCol(table, at) {
    Array.prototype.forEach.call(table.rows, function (row) {
      var cell = make(row.parentNode.tagName === 'THEAD' ? 'th' : 'td', '', '<br>');
      row.insertBefore(cell, row.cells[at] || null);
    });
  }
  function moveCell(cell, dir) {
    var table = cell.closest('table'), cells = $$('th, td', table), i = cells.indexOf(cell) + dir;
    if (i < 0) return;
    if (i >= cells.length) {
      // Tab in the last cell appends a row
      histFlush();
      addRow(table, table.rows.length);
      commit();
      cells = $$('th, td', table);
    }
    selectCell(cells[i]);
  }
  function removeBlock(el, msg) {
    histFlush();
    var next = el.nextSibling;
    if (el === selImg) selImg = null;
    el.remove();
    if (!body.firstElementChild) body.appendChild(emptyPara());
    commit();
    S.toast(msg, { icon: 'trash', undo: function () {
      histFlush();
      if (next && next.parentNode === body) body.insertBefore(el, next); else body.appendChild(el);
      afterRender();
      commit();
    } });
  }
  function tableOp(arg) {
    if (!ctxT || !ctxT.table.isConnected || !editable()) return;
    var t = ctxT.table, c = ctxT.col, r = ctxT.row;
    histFlush();
    if (arg === 'col-before') addCol(t, c);
    else if (arg === 'col-after') addCol(t, c + 1);
    else if (arg === 'col-del') { if (t.rows[0].cells.length < 2) { removeBlock(topOf(t), 'Usunięto tabelę'); return; } Array.prototype.forEach.call(t.rows, function (row) { row.deleteCell(c); }); }
    else if (arg === 'row-before') addRow(t, r);
    else if (arg === 'row-after') addRow(t, r + 1);
    else if (arg === 'row-del') { if (r > 0) t.rows[r].remove(); }
    else if (arg === 'table-del') { removeBlock(topOf(t), 'Usunięto tabelę'); return; }
    else if (/^align-/.test(arg)) {
      var a = arg.slice(6);
      Array.prototype.forEach.call(t.rows, function (row) { var cell = row.cells[c]; if (!cell) return; if (a === 'left') cell.removeAttribute('data-align'); else cell.setAttribute('data-align', a); });
      syncTableMenu();
    }
    commit();
  }
  function syncTableMenu() {
    if (!ctxT) return;
    var head = ctxT.table.rows[0], cur = ctxT.col !== undefined && head.cells[ctxT.col] ? head.cells[ctxT.col].getAttribute('data-align') || 'left' : '';
    $$('.tf-menu[data-menu="n2-col"] [data-arg^="align-"]', app).forEach(function (b) { b.setAttribute('aria-checked', b.getAttribute('data-arg') === 'align-' + cur ? 'true' : 'false'); });
    $$('.tf-menu[data-menu="n2-row"] [data-arg="row-before"], .tf-menu[data-menu="n2-row"] [data-arg="row-del"]', app).forEach(function (b) { b.disabled = ctxT.row === 0; });
  }

  // =============================================================================
  // 9. Images: drawings instead of files, selection and width handles, upload in place, external address
  // =============================================================================
  function diagram(h, inner, label) { return '<svg class="nt-diagram" viewBox="0 0 640 ' + h + '" role="img" aria-label="' + esc(label) + '">' + inner + '</svg>'; }
  function drawFlow(steps, label) {
    var n = steps.length, gap = 28, w = (640 - gap * (n - 1)) / n, out = '';
    steps.forEach(function (s, i) {
      var x = i * (w + gap);
      out += '<g data-kind="' + s[2] + '"><rect class="nt-dg-box" x="' + (x + 1) + '" y="18" width="' + (w - 2) + '" height="84" rx="12"/><circle class="nt-dg-dot" cx="' + (x + 18) + '" cy="36" r="4"/>' +
        '<text class="nt-dg-title" x="' + (x + w / 2) + '" y="62" text-anchor="middle">' + s[0] + '</text><text class="nt-dg-sub" x="' + (x + w / 2) + '" y="82" text-anchor="middle">' + s[1] + '</text></g>';
      if (i < n - 1) out += '<path class="nt-dg-edge" d="M' + (x + w + 4) + ' 60h' + (gap - 10) + '"/><path class="nt-dg-edge" d="M' + (x + w + gap - 12) + ' 54l6 6-6 6"/>';
    });
    return diagram(120, out, label);
  }
  function drawBars(items, unit, label) {
    var max = 0, out = '<path class="nt-dg-axis" d="M56 16V160H624"/>';
    items.forEach(function (it) { max = Math.max(max, it[1]); });
    items.forEach(function (it, i) {
      var x = 96 + i * 132, h = Math.round(it[1] / max * 124), y = 160 - h;
      out += '<rect class="nt-dg-bar' + (it[2] ? ' is-hot' : '') + '" x="' + x + '" y="' + y + '" width="76" height="' + h + '" rx="6"/>' +
        '<text class="nt-dg-title" x="' + (x + 38) + '" y="' + (y - 8) + '" text-anchor="middle">' + String(it[1]).replace('.', ',') + ' ' + unit + '</text><text class="nt-dg-sub" x="' + (x + 38) + '" y="182" text-anchor="middle">' + it[0] + '</text>';
    });
    return diagram(196, out, label);
  }
  function drawCluster(label) {
    var boxes = [[24, 'Węzeł A', '2 karty GPU', 'note'], [232, 'Węzeł B', '2 karty GPU', 'note'], [440, 'Magazyn', 'pliki i indeks', 'project']], out = '';
    out += '<path class="nt-dg-edge" d="M112 50V84M320 50V84M528 50V84M112 84H528"/><g data-kind="topic"><rect class="nt-dg-box" x="232" y="6" width="176" height="44" rx="12"/><circle class="nt-dg-dot" cx="250" cy="28" r="4"/><text class="nt-dg-title" x="326" y="33" text-anchor="middle">Brama zapytań</text></g>';
    boxes.forEach(function (b) {
      out += '<g data-kind="' + b[3] + '"><rect class="nt-dg-box" x="' + b[0] + '" y="92" width="176" height="76" rx="12"/><circle class="nt-dg-dot" cx="' + (b[0] + 18) + '" cy="110" r="4"/>' +
        '<text class="nt-dg-title" x="' + (b[0] + 88) + '" y="130" text-anchor="middle">' + b[1] + '</text><text class="nt-dg-sub" x="' + (b[0] + 88) + '" y="150" text-anchor="middle">' + b[2] + '</text></g>';
    });
    return diagram(176, out, label);
  }
  var ART = {
    'schemat-zapisu': function () { return drawFlow([['Piszesz', 'bez czekania', 'note'], ['Dziennik lokalny', 'każda zmiana', 'topic'], ['Zapis', 'po chwili ciszy', 'project'], ['Indeks i graf', 'w tle', 'person']], 'Schemat zapisu notatki'); },
    'czasy-indeksowania': function () { return drawBars([['treść', 1.2], ['tabele', 1.9], ['obrazy', 3.4, true], ['załączniki', 2.6]], 's', 'Czas od zapisu do wyniku w wyszukiwaniu'); },
    'topologia-klastra': function () { return drawCluster('Topologia klastra pilota'); }
  };
  var FILES = [
    { att: 'czasy-indeksowania', name: 'czasy-indeksowania.png', mb: '3,4 MB', chunks: 7 },
    { att: 'topologia-klastra', name: 'topologia-klastra.png', mb: '2,9 MB', chunks: 6 },
    { att: 'schemat-zapisu', name: 'schemat-zapisu.png', mb: '1,3 MB', chunks: 3 }
  ];
  function captionHtml(text) { return '<figcaption contenteditable="true" data-placeholder="Dodaj podpis">' + esc(text || '') + '</figcaption>'; }
  function figureHtml(att, caption, width) {
    return '<figure class="nt-figure n2-img" contenteditable="false" data-att="' + att + '"' + (width ? ' data-w="' + width + '" style="width:' + width + 'px"' : '') + '>' +
      '<div class="nt-figure-canvas">' + ART[att]() + '</div>' + captionHtml(caption) + '</figure>';
  }

  // ----- Upload in place: the attachment travels in 512 KiB chunks, the bar advances one chunk at a time -----
  var upSeq = 0, upTimers = {}, upDone = {};
  function uploadFigure(f, o) {
    o = o || {};
    var id = 'u' + (++upSeq), fig = make('figure', 'nt-figure n2-img is-uploading');
    fig.setAttribute('contenteditable', 'false');
    fig.setAttribute('data-att', f.att);
    fig.setAttribute('data-up', id);
    fig.setAttribute('data-chunk', o.chunk || 0);
    fig.setAttribute('data-chunks', f.chunks);
    fig.setAttribute('data-mb', f.mb);
    fig.setAttribute('data-verb', o.verb || 'Wysyłanie');
    if (o.pace) fig.setAttribute('data-pace', o.pace);
    if (o.toast) fig.setAttribute('data-toast', o.toast);
    fig.innerHTML = '<div class="nt-figure-canvas">' + ART[f.att]() + '<div class="n2-up" role="status">' + icon('upload') + '<span class="n2-up-name">' + esc(f.name) + '</span><span class="n2-up-pct"></span>' +
      '<button class="n2-up-cancel" type="button" data-n2-up="cancel" aria-label="Anuluj wysyłanie" data-tip="Anuluj">' + icon('x') + '</button><span class="n2-up-meta"></span><span class="n2-up-bar"><i></i></span></div></div>' + captionHtml(o.caption);
    upRender(fig);
    return fig;
  }
  function upRender(fig) {
    var c = +fig.getAttribute('data-chunk'), n = +fig.getAttribute('data-chunks'), box = $('.n2-up', fig);
    if (!box) return;
    $('.n2-up-meta', box).textContent = fig.getAttribute('data-verb') + ' · ' + fig.getAttribute('data-mb') + ' · kawałek ' + Math.min(c + 1, n) + ' z ' + n;
    $('.n2-up-pct', box).textContent = Math.round(c / n * 100) + '%';
    $('.n2-up-bar i', box).style.setProperty('--p', (c / n).toFixed(3));
  }
  function upFinish(fig) {
    var id = fig.getAttribute('data-up'), msg = fig.getAttribute('data-toast'), box = $('.n2-up', fig);
    upDone[id] = true;
    clearTimeout(upTimers[id]);
    delete upTimers[id];
    fig.classList.remove('is-uploading');
    ['data-up', 'data-chunk', 'data-chunks', 'data-mb', 'data-verb', 'data-pace', 'data-toast'].forEach(function (a) { fig.removeAttribute(a); });
    if (box) box.remove();
    return msg;
  }
  function upTick(id) {
    var fig = $('[data-up="' + id + '"]', body);
    delete upTimers[id];
    if (!fig) return;
    var c = +fig.getAttribute('data-chunk') + 1;
    fig.setAttribute('data-chunk', c);
    if (c >= +fig.getAttribute('data-chunks')) {
      var msg = upFinish(fig);
      srcDirty = true;
      S.touch();
      queueRefresh();
      if (msg) S.toast(msg, { icon: 'image' });
      return;
    }
    upRender(fig);
    upTimers[id] = setTimeout(upTick, +fig.getAttribute('data-pace') || 520, id);
  }
  // After a re-render (note switch, undo) uploads continue where the markup says they were; finished ones never restart.
  function resumeUploads() {
    $$('figure.is-uploading[data-up]', body).forEach(function (fig) {
      var id = fig.getAttribute('data-up');
      if (upDone[id]) upFinish(fig);
      else if (!upTimers[id]) upTimers[id] = setTimeout(upTick, +fig.getAttribute('data-pace') || 520, id);
    });
  }
  function insertUpload(o) {
    if (!editable() || !ensureRange()) { hint('Ustaw kursor w treści notatki, aby wstawić obraz.'); return null; }
    histFlush();
    var fig = insertBlock(uploadFigure(FILES[upSeq % FILES.length], o));
    caretIn(fig.nextElementSibling);
    resumeUploads();
    commit();
    return fig;
  }

  var EXT_SRC = 'https://wiki.euvic.example/platforma/topologia-klastra.png';
  function extInner(src, loaded) {
    return '<div class="n2-ext-box">' + (loaded ? '<div class="n2-ext-preview">' + ART['topologia-klastra']() + '</div>' : '') +
      '<div class="n2-ext-row"><span class="n2-ext-ico">' + icon(loaded ? 'globe' : 'image') + '</span><div class="n2-ext-text"><b>' + (loaded ? 'Obraz załadowany z zewnętrznego adresu' : 'Obraz z zewnętrznego adresu nie został załadowany') + '</b>' +
      '<span class="n2-ext-url">' + esc(src.replace(/^https?:\/\//, '')) + '</span><span>' + (loaded ? 'Widać go tylko teraz, na tym urządzeniu. Zapisany w notatce będzie dostępny dla odbiorców i bez sieci.' : 'Zewnętrzne obrazy nigdy nie ładują się same, więc obcy serwer nie dowiaduje się, kto i kiedy czyta tę notatkę.') + '</span></div>' +
      '<div class="n2-ext-acts">' + (loaded ? '<span class="chip success">' + icon('check') + 'Załadowano</span>' : '<button class="btn btn-sm" type="button" data-n2-ext="load">Załaduj</button>') +
      '<button class="btn btn-sm btn-primary" type="button" data-n2-ext="save">' + icon('download') + 'Zapisz w notatce</button></div></div></div>';
  }
  function extHtml(src, caption) {
    return '<figure class="nt-figure n2-ext" contenteditable="false" data-src="' + esc(src) + '" data-state="blocked">' + extInner(src, false) + captionHtml(caption) + '</figure>';
  }
  function extAction(fig, what) {
    var src = fig.getAttribute('data-src'), cap = $('figcaption', fig);
    if (what === 'load') {
      // no request leaves the mockup: the "loaded" picture is the same drawing the attachment would hold
      fig.setAttribute('data-state', 'loaded');
      $('.n2-ext-box', fig).outerHTML = extInner(src, true);
      queueRefresh();
      return;
    }
    histFlush();
    var up = uploadFigure({ att: 'topologia-klastra', name: src.split('/').pop(), mb: '2,9 MB', chunks: 6 }, { verb: 'Zapisywanie w notatce', caption: cap ? cap.textContent : '', toast: 'Obraz zapisany w notatce jako załącznik' });
    fig.replaceWith(up);
    resumeUploads();
    commit();
  }

  var selImg = null;
  function selectImage(fig) {
    fig = fig && fig.isConnected && !fig.classList.contains('is-uploading') && !fig.classList.contains('n2-ext') ? fig : null;
    if (fig === selImg) return;
    selImg = fig;
    if (fig) { closeTrig(); window.getSelection().removeAllRanges(); if (doc.activeElement !== body) body.focus({ preventScroll: true }); }
    queueRefresh();
  }
  function proseWidth() { var cs = getComputedStyle(body); return body.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight); }
  function setWidth(fig, w) {
    if (w) { fig.style.width = w + 'px'; fig.setAttribute('data-w', w); }
    else { fig.style.removeProperty('width'); if (!fig.getAttribute('style')) fig.removeAttribute('style'); fig.removeAttribute('data-w'); }
  }
  function resizeTo(fig, w) { var max = proseWidth(); w = Math.round(clamp(w, 160, max)); setWidth(fig, w >= max - 2 ? 0 : w); drawOverlay(); }
  function dragImage(e, side) {
    var h = e.currentTarget, fig = selImg;
    if (!fig || e.button !== 0 || !editable()) return;
    e.preventDefault();
    histFlush();
    h.setPointerCapture(e.pointerId);
    h.classList.add('is-active');
    var x0 = e.clientX, w0 = fig.getBoundingClientRect().width, moved = false;
    // the figure is centred, so the pointer travels half of the width change
    function move(ev) { moved = true; resizeTo(fig, w0 + side * (ev.clientX - x0) * 2); }
    function up() {
      h.classList.remove('is-active');
      h.removeEventListener('pointermove', move); h.removeEventListener('pointerup', up); h.removeEventListener('pointercancel', up);
      if (moved) commit();
    }
    h.addEventListener('pointermove', move); h.addEventListener('pointerup', up); h.addEventListener('pointercancel', up);
  }

  // =============================================================================
  // 10. Overlay: table handles and the image frame, positioned over the prose
  // =============================================================================
  var ov = make('div', 'n2-ov');
  docEl.appendChild(ov);
  var tTop = make('div', 'n2-tbl'), tLeft = make('div', 'n2-tbl');
  var addColBtn = make('button', 'n2-add is-col', '<span>' + icon('plus') + '</span>'), addRowBtn = make('button', 'n2-add is-row', '<span>' + icon('plus') + '</span>');
  var imgFrame = make('div', 'n2-imgsel'), imgL = make('button', 'n2-imgh'), imgR = make('button', 'n2-imgh'), imgBadge = make('div', 'n2-imgbadge');
  addColBtn.type = addRowBtn.type = imgL.type = imgR.type = 'button';
  addColBtn.setAttribute('aria-label', 'Dodaj kolumnę'); addColBtn.setAttribute('data-tip', 'Dodaj kolumnę');
  addRowBtn.setAttribute('aria-label', 'Dodaj wiersz'); addRowBtn.setAttribute('data-tip', 'Dodaj wiersz');
  imgL.setAttribute('aria-label', 'Zmień szerokość obrazu, lewy uchwyt'); imgR.setAttribute('aria-label', 'Zmień szerokość obrazu, prawy uchwyt');
  [tTop, tLeft, addColBtn, addRowBtn, imgFrame, imgL, imgR, imgBadge].forEach(function (el) { el.hidden = true; ov.appendChild(el); });

  function bodyBox() { return body.getBoundingClientRect(); }
  function box(el, x, y, w, h) { el.style.left = Math.round(x) + 'px'; el.style.top = Math.round(y) + 'px'; if (w !== undefined) { el.style.width = Math.round(w) + 'px'; el.style.height = Math.round(h) + 'px'; } }
  function activeTable() {
    if (!editable() || view() === 'read') return null;
    if (ctxT && ctxT.table.isConnected && $('.tf-menu[data-menu="n2-col"]:not([hidden]), .tf-menu[data-menu="n2-row"]:not([hidden])', layer)) return ctxT.table;
    if (hoverTable && hoverTable.isConnected) return hoverTable;
    var r = liveRange();
    return r ? closestIn(r.startContainer, 'table') : null;
  }
  function handles(host, count, kind) {
    while (host.children.length > count) host.lastChild.remove();
    while (host.children.length < count) {
      var b = make('button', 'n2-h');
      b.type = 'button';
      b.setAttribute('data-n2-h', kind);
      b.setAttribute('aria-haspopup', 'menu');
      host.appendChild(b);
    }
    return host.children;
  }
  function drawTable(B) {
    var t = activeTable();
    tTop.hidden = tLeft.hidden = addColBtn.hidden = addRowBtn.hidden = !t;
    if (!t) return;
    var R = t.getBoundingClientRect(), x = R.left - B.left, y = R.top - B.top, head = t.rows[0];
    // the strips reach the table edge, so the pointer never crosses a dead zone on its way to a handle
    box(tTop, x, y - 14, R.width, 14);
    box(tLeft, x - 14, y, 14, R.height);
    var cols = handles(tTop, head.cells.length, 'col'), rows = handles(tLeft, t.rows.length, 'row'), i, c;
    for (i = 0; i < cols.length; i++) {
      c = head.cells[i].getBoundingClientRect();
      box(cols[i], c.left - R.left + 3, 5, Math.max(8, c.width - 6), 6);
      cols[i].setAttribute('data-i', i);
      cols[i].setAttribute('aria-label', 'Kolumna ' + (i + 1) + ': wstaw, wyrównaj, usuń');
    }
    for (i = 0; i < rows.length; i++) {
      c = t.rows[i].getBoundingClientRect();
      box(rows[i], 5, c.top - R.top + 3, 6, Math.max(8, c.height - 6));
      rows[i].setAttribute('data-i', i);
      rows[i].setAttribute('aria-label', 'Wiersz ' + (i + 1) + ': wstaw, usuń');
    }
    box(addColBtn, x + R.width, y, 16, R.height);
    box(addRowBtn, x, y + R.height, R.width, 12);
    drawnTable = t;
  }
  function drawImage(B) {
    var fig = selImg && selImg.isConnected && view() !== 'read' ? selImg : null, can = fig && editable();
    if (selImg && !fig) selImg = null;
    imgFrame.hidden = imgBadge.hidden = !fig;
    imgL.hidden = imgR.hidden = !can;
    if (!fig) return;
    var R = $('.nt-figure-canvas', fig).getBoundingClientRect(), x = R.left - B.left, y = R.top - B.top;
    box(imgFrame, x - 1, y - 1, R.width + 2, R.height + 2);
    box(imgL, x - 6, y + R.height / 2 - 23);
    box(imgR, x + R.width - 4, y + R.height / 2 - 23);
    imgBadge.textContent = Math.round(fig.getBoundingClientRect().width) + ' px' + (fig.hasAttribute('data-w') ? '' : ' · pełna szerokość');
    box(imgBadge, x + 8, y + R.height - imgBadge.offsetHeight - 8);
  }
  function drawOverlay() {
    // the layer covers the prose box; in the split view the prose scrolls inside it, so handles are clipped with the text
    box(ov, body.offsetLeft, body.offsetTop, body.offsetWidth, body.offsetHeight);
    var B = bodyBox();
    drawTable(B);
    drawImage(B);
  }
  ov.addEventListener('mousedown', function (e) { e.preventDefault(); });
  ov.addEventListener('click', function (e) {
    var h = e.target.closest('.n2-h'), t = drawnTable;
    if (!t || !t.isConnected) return;
    if (h) {
      var kind = h.getAttribute('data-n2-h'), i = +h.getAttribute('data-i');
      ctxT = kind === 'col' ? { table: t, col: i } : { table: t, row: i };
      S.openMenu(kind === 'col' ? 'n2-col' : 'n2-row', h);
      syncTableMenu();
    } else if (e.target.closest('.n2-add')) {
      histFlush();
      if (e.target.closest('.is-col')) addCol(t, t.rows[0].cells.length); else addRow(t, t.rows.length);
      commit();
    }
  });
  imgL.addEventListener('pointerdown', function (e) { dragImage(e, -1); });
  imgR.addEventListener('pointerdown', function (e) { dragImage(e, 1); });
  [imgL, imgR].forEach(function (h) {
    h.addEventListener('keydown', function (e) {
      var step = e.key === 'ArrowLeft' ? -16 : e.key === 'ArrowRight' ? 16 : 0;
      if (!step || !selImg) return;
      e.preventDefault();
      histFlush();
      resizeTo(selImg, selImg.getBoundingClientRect().width + step * (h === imgL ? -1 : 1));
      commit();
    });
  });
  docEl.addEventListener('mouseover', function (e) {
    var w = e.target.closest ? e.target.closest('.nt-table-wrap, .nt-prose > table') : null, t = w ? (w.tagName === 'TABLE' ? w : $('table', w)) : null;
    if (!t && e.target.closest && e.target.closest('.n2-tbl, .n2-add')) return;
    if (t !== hoverTable) { hoverTable = t; queueRefresh(); }
  });
  docEl.addEventListener('mouseleave', function () { if (hoverTable) { hoverTable = null; queueRefresh(); } });

  // =============================================================================
  // 11. Source pane of the split view: one span per block, kept in step with the visual side
  // =============================================================================
  var srcDirty = true, mdTmp = doc.createElement('div');
  function mdOf(el) { mdTmp.textContent = ''; mdTmp.appendChild(el); var md = NT.toMarkdown(mdTmp); mdTmp.textContent = ''; return md; }
  function blockMd(b) {
    if (b.hasAttribute('data-transient')) return '';
    var cap = b.tagName === 'FIGURE' ? $('figcaption', b) : null, alt = cap && cap.textContent.trim() ? cap.textContent.trim() : 'obraz';
    if (b.classList.contains('n2-ext')) return '![' + alt + '](' + b.getAttribute('data-src') + ')';
    if (b.classList.contains('is-uploading')) return '<!-- wysyłanie załącznika: ' + $('.n2-up-name', b).textContent + ' -->';
    var c = b.cloneNode(true);
    $$('[data-transient]', c).forEach(function (x) { x.remove(); });
    var md = mdOf(c), t = b.tagName === 'TABLE' ? b : b.classList.contains('nt-table-wrap') ? $('table', b) : null;
    if (b.tagName === 'FIGURE') md = md.replace(/\{width=\d+\}$/, b.hasAttribute('data-w') ? '{width=' + b.getAttribute('data-w') + '}' : '');
    if (t && md) {
      // GFM keeps the column alignment in the separator row
      var lines = md.split('\n');
      lines[1] = '| ' + Array.prototype.map.call(t.rows[0].cells, function (cell) { var a = cell.getAttribute('data-align'); return a === 'center' ? ':---:' : a === 'right' ? '---:' : '---'; }).join(' | ') + ' |';
      md = lines.join('\n');
    }
    if (b.classList.contains('nt-callout')) $$(':scope > p', b).slice(1).forEach(function (p) { var more = mdOf(p.cloneNode(true)); if (more) md += '\n> ' + more; });
    return md;
  }
  function renderSource() {
    if (!sourceEl) return;
    if (srcDirty) {
      srcDirty = false;
      var html = [];
      Array.prototype.forEach.call(body.children, function (b, i) { var md = blockMd(b); if (md) html.push('<span class="n2-src" data-i="' + i + '">' + NT.sourceHtml(md) + '</span>'); });
      sourceEl.innerHTML = html.join('\n');
    }
    var r = liveRange(), top = r ? topOf(r.startContainer) : selImg, at = top ? Array.prototype.indexOf.call(body.children, top) : -1;
    $$('.n2-src', sourceEl).forEach(function (s) {
      var on = +s.getAttribute('data-i') === at;
      if (on === s.classList.contains('is-active')) return;
      s.classList.toggle('is-active', on);
      if (!on) return;
      if (s.offsetTop < sourceEl.scrollTop + 36) sourceEl.scrollTop = s.offsetTop - 36;
      else if (s.offsetTop + s.offsetHeight > sourceEl.scrollTop + sourceEl.clientHeight - 12) sourceEl.scrollTop = s.offsetTop + s.offsetHeight - sourceEl.clientHeight + 12;
    });
  }
  if (sourceEl) sourceEl.addEventListener('click', function (e) {
    var s = e.target.closest('.n2-src'), b = s && body.children[+s.getAttribute('data-i')];
    if (!b || window.getSelection().toString()) return;
    // a click on a source block moves the caret to the same block on the visual side
    var into = b.matches('p, h1, h2, h3, pre') ? b : $('p, li, th, td, .nt-callout-title', b);
    scrollTo(b);
    if (into && editable()) caretIn(into, true);
  });

  // =============================================================================
  // 12. State that follows the caret: toolbar, bubble, overlays
  // =============================================================================
  // The bubble carries only what is used on a selection all the time; everything else is in the toolbar and in "więcej".
  var bubble = make('div', 'n2-bubble nt-float'), pointerDown = false, queued = false;
  bubble.hidden = true;
  bubble.setAttribute('role', 'toolbar');
  bubble.setAttribute('aria-label', 'Formatowanie zaznaczenia');
  bubble.innerHTML =
    '<button class="nt-tb-btn" type="button" data-cmd="fmt.bold" data-state="bold" aria-label="Pogrubienie" data-tip="Pogrubienie" data-kbd="Mod+B" data-tip-pos="top">' + icon('bold') + '</button>' +
    '<button class="nt-tb-btn" type="button" data-cmd="fmt.italic" data-state="italic" aria-label="Kursywa" data-tip="Kursywa" data-kbd="Mod+I" data-tip-pos="top">' + icon('italic') + '</button>' +
    '<button class="nt-tb-btn" type="button" data-nt-menu="link" data-n2-state="link" aria-haspopup="dialog" aria-label="Link" data-tip="Link" data-tip-pos="top">' + icon('link') + '</button>' +
    '<span class="n2-sep"></span>' +
    '<button class="nt-tb-btn nt-tb-select is-size" type="button" data-nt-menu="size" aria-haspopup="menu" aria-label="Rozmiar tekstu" data-tip="Rozmiar tekstu" data-tip-pos="top"><span class="n2-size-label">M</span>' + icon('chevron-d') + '</button>';
  layer.appendChild(bubble);
  bubble.addEventListener('mousedown', function (e) { e.preventDefault(); });

  function toolbarBottom() {
    var tb = $('.nt-toolbar', editor), r = tb && tb.getClientRects().length ? tb.getBoundingClientRect() : null;
    return r ? r.bottom : docEl.getBoundingClientRect().top;
  }
  function syncBubble() {
    var r = liveRange(), show = !!r && !r.collapsed && editable() && view() !== 'read' && !pointerDown && !trig && !selImg && !closestIn(r.startContainer, 'pre') && !!r.toString().trim();
    if (linkCtx && !bubble.hidden) return;
    if (show) {
      var rect = r.getBoundingClientRect(), D0 = docEl.getBoundingClientRect();
      if (rect.bottom < toolbarBottom() || rect.top > D0.bottom) show = false;
      else { bubble.hidden = false; NT.place(bubble, rect, { side: 'top', align: 'center', gap: 8, minTop: toolbarBottom() + 4 }); }
    }
    if (!show) bubble.hidden = true;
  }
  function syncState() {
    var r = liveRange(), at = r ? (r.startContainer.nodeType === 1 ? r.startContainer : r.startContainer.parentNode) : null, can = editable();
    var size = closestIn(at, '[data-size]');
    var tone = closestIn(at, '[data-color]'), li = !!closestIn(at, 'li');
    var on = { link: !!closestIn(at, 'a:not(.nt-wikilink)'), wikilink: !!closestIn(at, '.nt-wikilink'), table: !!closestIn(at, 'table'), callout: !!closestIn(at, '.nt-callout') };
    $$('[data-n2-state]', app).forEach(function (b) { b.classList.toggle('on', !!on[b.getAttribute('data-n2-state')]); });
    $$('[data-cmd="fmt.indent"], [data-cmd="fmt.outdent"]', app).forEach(function (b) { b.setAttribute('aria-disabled', can && li ? 'false' : 'true'); });
    $$('[data-cmd="fmt.undo"]', app).forEach(function (b) { b.setAttribute('aria-disabled', can && (hist.at > 0 || hist.dirty) ? 'false' : 'true'); });
    $$('[data-cmd="fmt.redo"]', app).forEach(function (b) { b.setAttribute('aria-disabled', can && hist.at < hist.stack.length - 1 && !hist.dirty ? 'false' : 'true'); });
    $$('.nt-tb-btn[data-nt-menu="color"]', app).forEach(function (b) { if (tone) b.setAttribute('data-color', tone.getAttribute('data-color')); else b.removeAttribute('data-color'); });
    $('.n2-size-label', bubble).textContent = (size ? size.getAttribute('data-size') : 'm').toUpperCase();
    $$('.tf-menu:not([hidden]) [data-cmd="fmt.color"]', layer).forEach(function (b) { b.setAttribute('aria-checked', b.getAttribute('data-arg') === (tone ? tone.getAttribute('data-color') : 'none') ? 'true' : 'false'); });
  }
  function refresh() {
    queued = false;
    syncState();
    drawOverlay();
    syncBubble();
    if (trig) placeTrig();
    if (view() === 'source') renderSource();
  }
  function queueRefresh() { if (!queued) { queued = true; requestAnimationFrame(refresh); } }

  function scrollTo(el) {
    // never scrollIntoView: it may scroll the page itself, which the mockup frame must not do
    var sc = view() === 'source' ? body : docEl, S0 = sc.getBoundingClientRect(), R = el.getBoundingClientRect();
    var top = (view() === 'source' ? S0.top + 34 : toolbarBottom()) + 16, bottom = S0.bottom - 24;
    if (R.top < top) sc.scrollTop -= top - R.top;
    else if (R.bottom > bottom) sc.scrollTop += Math.min(R.top - top, R.bottom - bottom);
  }

  // =============================================================================
  // 13. Events outside typing
  // =============================================================================
  doc.addEventListener('selectionchange', function () {
    if (trig) updateTrig();
    queueRefresh();
  });
  doc.addEventListener('pointerdown', function (e) {
    var t = e.target;
    if (trig && !trigEl.contains(t)) closeTrig();
    if (selImg && !ov.contains(t) && !(t.closest && t.closest('figure') === selImg)) selectImage(null);
    if (body.contains(t)) { pointerDown = true; histFlush(); bubble.hidden = true; }
  }, true);
  function pointerEnd() { if (pointerDown) { pointerDown = false; queueRefresh(); } }
  doc.addEventListener('pointerup', pointerEnd, true);
  doc.addEventListener('pointercancel', pointerEnd, true);
  body.addEventListener('click', function (e) {
    var t = e.target, fig = t.closest('figure.nt-figure'), el;
    if ((el = t.closest('[data-n2-ext]'))) { extAction(fig, el.getAttribute('data-n2-ext')); return; }
    if ((el = t.closest('[data-n2-up]'))) { if (editable()) removeBlock(fig, 'Anulowano wysyłanie obrazu'); return; }
    if (fig && !t.closest('figcaption') && view() !== 'read') { selectImage(fig); return; }
    if (t.classList.contains('nt-callout') && editable() && e.clientX - t.getBoundingClientRect().left < 40 && e.clientY - t.getBoundingClientRect().top < 40) {
      var kinds = ['info', 'tip', 'warn'];
      histFlush();
      t.setAttribute('data-kind', kinds[(kinds.indexOf(t.getAttribute('data-kind')) + 1) % kinds.length]);
      commit();
    }
  });
  docEl.addEventListener('scroll', queueRefresh, { passive: true });
  body.addEventListener('scroll', queueRefresh, { passive: true });
  if (window.ResizeObserver) { var ro = new ResizeObserver(queueRefresh); ro.observe(body); ro.observe(docEl); }
  if (doc.fonts && doc.fonts.ready) doc.fonts.ready.then(queueRefresh);

  // The typed menus and the grid picker take their keys before notatki.js sees them (window is first on the capture path).
  window.addEventListener('keydown', function (e) {
    var k = e.key;
    if (trig) {
      if (k === 'ArrowDown' || k === 'ArrowUp') { if (trig.items.length) { trig.sel = (trig.sel + (k === 'ArrowDown' ? 1 : trig.items.length - 1)) % trig.items.length; markSel(true); } }
      else if (k === 'Enter' || k === 'Tab') { if (trig.items.length) pickTrig(trig.sel); else closeTrig(); }
      else if (k === 'Escape') closeTrig();
      else return;
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if (gridMenu && !gridMenu.hidden && layer.contains(gridMenu)) {
      var d = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[k];
      if (d) gridSet(grid.c + d[0], grid.r + d[1]);
      else if (k === 'Enter') { S.closeMenu(); insertTable(grid.c, grid.r); }
      else return;
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if (linkCtx && (k === 'Escape' || k === 'Enter')) { e.preventDefault(); e.stopPropagation(); linkClose(k === 'Enter' ? 'apply' : null); }
  }, true);
  // Esc on a menu opened from the bubble leaves the focus on the bubble button (notatki.js returns it to the note only
  // for toolbar menus); writing continues in the note, so hand it back.
  window.addEventListener('keyup', function (e) {
    var a = doc.activeElement;
    if (e.key !== 'Escape' || !a || !a.closest || !a.closest('.n2-bubble') || !editable()) return;
    body.focus({ preventScroll: true });
    ensureRange();
  }, true);

  app.addEventListener('click', function (e) {
    var b = e.target.closest('[data-nt-menu]');
    if (b) menuOpened(b.getAttribute('data-nt-menu'));
    // "więcej" clones the hidden tools at this moment: their state must be right in the same frame
    if (e.target.closest('.nt-tb-more')) syncState();
    queueRefresh();
  });
  function menuOpened(name) {
    var m = $('.tf-menu[data-menu="' + name + '"]', layer);
    if (!m || m.hidden) return;
    if (name === 'grid') { if (editable()) gridSet(3, 3); else S.closeMenu(); }
    if (name === 'link' && !linkCtx) linkOpened();
    syncState();
  }

  // =============================================================================
  // 14. Menus built here: link, grid picker, table column and row
  // =============================================================================
  function buildMenu(name, cls, html) {
    var m = make('div', 'tf-menu' + (cls ? ' ' + cls : ''), html);
    m.setAttribute('data-menu', name);
    m.hidden = true;
    app.insertBefore(m, layer);
    return m;
  }
  linkMenu = buildMenu('link', 'n2-link',
    '<div class="mn-label">Adres linku</div><label class="n2-field">' + icon('link') + '<input type="text" inputmode="url" placeholder="https://" aria-label="Adres linku" autocomplete="off" spellcheck="false"></label>' +
    '<div class="n2-link-acts"><button type="button" data-n2-link="remove" hidden>' + icon('trash') + 'Usuń link</button><button type="button" class="is-primary" data-n2-link="apply">Zastosuj<kbd>Enter</kbd></button></div>');
  linkMenu.addEventListener('click', function (e) { var b = e.target.closest('[data-n2-link]'); if (b) linkClose(b.getAttribute('data-n2-link')); });
  // closed from outside (click elsewhere): drop the painted selection, keep the note untouched
  new MutationObserver(function () { if (linkMenu.hidden && linkCtx) { linkCtx = null; paint(null); } }).observe(linkMenu, { attributes: true, attributeFilter: ['hidden'] });

  var cellsHtml = '';
  for (var gr = 1; gr <= GRID_ROWS; gr++) for (var gc = 1; gc <= GRID_COLS; gc++) cellsHtml += '<i data-c="' + gc + '" data-r="' + gr + '"' + (gr === 1 ? ' class="is-head"' : '') + '></i>';
  gridMenu = buildMenu('grid', 'n2-gridpop', '<div class="n2-grid" role="grid" aria-label="Rozmiar tabeli">' + cellsHtml + '</div><div class="n2-grid-label"></div>');
  gridMenu.addEventListener('mouseover', function (e) { var c = e.target.closest('.n2-grid i'); if (c) gridSet(+c.getAttribute('data-c'), +c.getAttribute('data-r')); });
  gridMenu.addEventListener('click', function (e) { if (!e.target.closest('.n2-grid')) return; S.closeMenu(); insertTable(grid.c, grid.r); });

  buildMenu('n2-col', '',
    '<div class="mn-label">Kolumna</div>' +
    '<button type="button" role="menuitem" data-cmd="tbl.op" data-arg="col-before">' + icon('arrow-l') + 'Wstaw kolumnę z lewej</button>' +
    '<button type="button" role="menuitem" data-cmd="tbl.op" data-arg="col-after">' + icon('arrow-r') + 'Wstaw kolumnę z prawej</button>' +
    '<div class="mn-sep"></div><div class="mn-label">Wyrównanie</div><div class="n2-align">' +
    '<button type="button" role="menuitemradio" data-cmd="tbl.op" data-arg="align-left" data-keep-open aria-label="Do lewej" data-tip="Do lewej">' + glyph(ALIGN.left) + '</button>' +
    '<button type="button" role="menuitemradio" data-cmd="tbl.op" data-arg="align-center" data-keep-open aria-label="Do środka" data-tip="Do środka">' + glyph(ALIGN.center) + '</button>' +
    '<button type="button" role="menuitemradio" data-cmd="tbl.op" data-arg="align-right" data-keep-open aria-label="Do prawej" data-tip="Do prawej">' + glyph(ALIGN.right) + '</button></div>' +
    '<div class="mn-sep"></div><button type="button" role="menuitem" class="danger" data-cmd="tbl.op" data-arg="col-del">' + icon('trash') + 'Usuń kolumnę</button>');
  buildMenu('n2-row', '',
    '<div class="mn-label">Wiersz</div>' +
    '<button type="button" role="menuitem" data-cmd="tbl.op" data-arg="row-before">' + icon('chevron-u') + 'Wstaw wiersz powyżej</button>' +
    '<button type="button" role="menuitem" data-cmd="tbl.op" data-arg="row-after">' + icon('chevron-d') + 'Wstaw wiersz poniżej</button>' +
    '<div class="mn-sep"></div><button type="button" role="menuitem" class="danger" data-cmd="tbl.op" data-arg="row-del">' + icon('trash') + 'Usuń wiersz</button>' +
    '<button type="button" role="menuitem" class="danger" data-cmd="tbl.op" data-arg="table-del">' + icon('table') + 'Usuń tabelę</button>');

  // =============================================================================
  // 15. Commands: the toolbar ids of notatki.js, replaced with the working versions
  // =============================================================================
  function cmd(id, fn) {
    NT.registerCommand(id, { title: id, palette: false, run: function (sh, arg, ev) {
      if (sh !== S) return;
      // A command may close "więcej". Its button is then detached, and the document-level handler of notatki.js would
      // take it for a control outside the app and run the command a second time: the click stops at the app.
      if (ev && ev.target && ev.target.closest && ev.target.closest('.nt-tb-pop')) ev.stopPropagation();
      fn(arg, ev);
    } });
  }
  cmd('fmt.undo', function () { histGo(-1); });
  cmd('fmt.redo', function () { histGo(1); });
  cmd('fmt.block', function (arg) { if (editable()) setBlock(arg || 'p'); });
  cmd('fmt.mark', function () { if (editable()) applyInline('mark', null, '', true); });
  cmd('fmt.size', function (arg) { if (editable()) applyInline('span', 'data-size', !arg || arg === 'm' ? null : arg); });
  cmd('fmt.color', function (arg) { if (editable()) applyInline('span', 'data-color', !arg || arg === 'none' ? null : arg); });
  cmd('fmt.ul', function () { if (editable()) toggleList('ul'); });
  cmd('fmt.ol', function () { if (editable()) toggleList('ol'); });
  cmd('fmt.tasks', function () { if (editable()) toggleList('tasks'); });
  cmd('fmt.indent', function () { if (editable()) indent(); });
  cmd('fmt.outdent', function () { if (editable()) outdent(); });
  cmd('ins.hr', function () { S.closeMenu(); insertRule(); });
  cmd('ins.callout', function () { S.closeMenu(); if (editable()) toggleCallout(); });
  cmd('ins.wikilink', startWiki);
  cmd('ins.image', function () { insertUpload(); });
  cmd('ins.table', function (arg) { var m = /^(\d+)x(\d+)$/.exec(arg || ''); if (m) insertTable(+m[1], +m[2]); else openGrid($('.nt-toolbar [data-nt-menu="grid"]', editor) || caretAnchor()); });
  cmd('tbl.op', tableOp);

  // =============================================================================
  // 16. Lifecycle: a freshly rendered body, view changes
  // =============================================================================
  function afterRender() {
    selImg = null; hoverTable = null; ctxT = null; escapeEl = null;
    closeTrig();
    var on = editable();
    $$('figure.nt-figure > figcaption', body).forEach(function (c) {
      c.setAttribute('contenteditable', on ? 'true' : 'false');
      if (!c.hasAttribute('data-placeholder')) c.setAttribute('data-placeholder', 'Dodaj podpis');
    });
    resumeUploads();
  }
  function applyView() {
    // the split view keeps the visual side editable; notatki.js locks the body in every view but "visual"
    if (view() === 'source' && !editor.hasAttribute('data-readonly') && !editor.hasAttribute('data-empty')) {
      body.setAttribute('contenteditable', 'true');
      if (titleEl) titleEl.setAttribute('contenteditable', 'true');
    }
    afterRender();
    srcDirty = true;
    bubble.hidden = true;
    queueRefresh();
  }
  NT.on('note:open', function (n, sh) { if (sh !== S) return; applyView(); histReset(); });
  NT.on('view', function (v, sh) { if (sh === S) applyView(); });
  NT.on('layout', function (d, sh) { if (sh === S) queueRefresh(); });
  NT.on('frame', queueRefresh);

  function load(id, html) {
    D.setContent(id, html);
    S.openNote(id);
    docEl.scrollTop = 0;
    body.scrollTop = 0;
  }

  // =============================================================================
  // 17. N02 demo content and scenes (only on a page that has the scene switch)
  // =============================================================================
  var DEMO = 'n-edytor';
  function wl(id) { var n = D.note(id); return '<a class="nt-wikilink" data-note="' + id + '">' + esc(n ? n.title : id) + '</a>'; }
  function demoHtml() {
    return '<p class="nt-lead">Notatka robocza do przeglądu edytora. Zasada nadrzędna: markdown jest pod spodem, nie na wierzchu - piszesz sformatowany tekst, a źródło widać po jednym kliknięciu.</p>' +
      '<h2>Pisanie</h2>' +
      '<p>Pasek narzędzi <b>formatuje zaznaczenie w miejscu</b>, a skróty markdownu działają w trakcie pisania. Zaznaczony fragment dostaje <mark>pasek kontekstowy</mark>, ukośnik w pustej linii otwiera menu wstawiania. Powody tych decyzji są w notatce ' + wl('n-arch') + ', a listę skrótów zbiera ' + wl('m-skroty') + '.</p>' +
      '<ul><li>Kratka i spacja robi nagłówek, łącznik i spacja listę, trzy łączniki linię.</li>' +
      '<li>Dwa nawiasy kwadratowe otwierają podpowiedzi notatek; Enter wstawia link.</li>' +
      '<li>Tab w tabeli przechodzi do następnej komórki, a w ostatniej dopisuje wiersz.</li></ul>' +
      '<h2>Ocena pomysłów</h2>' +
      '<div class="nt-table-wrap"><table><thead><tr><th>Pomysł</th><th>Kto</th><th data-align="right">Dni pracy</th><th data-align="center">Wartość</th></tr></thead><tbody>' +
      [['Pasek kontekstowy nad zaznaczeniem', 'Karolina', '2', 'duża'], ['Tabela z uchwytami wierszy i kolumn', 'Karolina', '5', 'duża'], ['Podgląd notatki po najechaniu na link', 'Marta', '2', 'duża'], ['Dwie notatki obok siebie', 'Piotr', '8', 'średnia']]
        .map(function (r) { return '<tr><td>' + r[0] + '</td><td>' + r[1] + '</td><td data-align="right">' + r[2] + '</td><td data-align="center">' + r[3] + '</td></tr>'; }).join('') +
      '</tbody></table></div>' +
      '<h2>Obrazy</h2>' +
      '<p>Obraz wstawiony do notatki jest jej załącznikiem: ma uchwyty szerokości i podpis, a wysyłka pokazuje postęp w miejscu wstawienia.</p>' +
      figureHtml('schemat-zapisu', 'Zapis nie blokuje pisania: zmiana trafia do lokalnego dziennika, a zapis i indeksowanie idą w tle.', 600) +
      '<p>Ten rysunek przyszedł razem z tekstem wklejonym z wiki klienta, więc czeka na decyzję:</p>' +
      extHtml(EXT_SRC, 'Topologia klastra pilota - rysunek z wiki Euvic') +
      '<aside class="nt-callout" data-kind="tip"><div class="nt-callout-title">Zasada</div><p>Nic, co dzieje się tylko na ekranie, nie czeka. Formatowanie, menu i tabela reagują w tej samej klatce.</p></aside>' +
      '<h2>Do sprawdzenia z zespołem</h2>' +
      '<ul class="nt-tasks"><li data-checked="true">Skróty markdownu podczas pisania</li><li data-checked="true">Wstawianie tabeli siatką</li>' +
      '<li data-checked="false">Wklejanie tabeli z arkusza</li><li data-checked="false">Wspólna edycja bez utraty tekstu - pytanie do <span class="nt-mention" data-person="mz">@Marta Zielińska</span></li></ul>' +
      '<blockquote><p>Edytor ma być nudny w dobrym sensie: żadnych niespodzianek przy wklejaniu i cofaniu.</p><cite>Piotr Jarocki, przegląd 2026-11-27</cite></blockquote>' +
      '<h3>Dialekt zapisu</h3>' +
      '<pre>[większy tekst]{size=l} i [kolor]{color=accent}\n![Schemat zapisu](att:schemat-zapisu){width=600}\n[[Architektura wspólnej wiedzy: notatki i projekty|model wiedzy]]</pre>' +
      '<p><br></p>';
  }
  function findText(text) {
    var w = doc.createTreeWalker(body, NodeFilter.SHOW_TEXT, null), n;
    while ((n = w.nextNode())) { var i = n.data.indexOf(text); if (i >= 0) return { node: n, at: i }; }
    return null;
  }
  function type(text) {
    // one character per command, so the scene runs through the same input path as the keyboard
    for (var i = 0; i < text.length; i++) doc.execCommand('insertText', false, text[i]);
  }
  function lineAfter(el, text) {
    var p = make('p');
    if (text) p.textContent = text; else p.appendChild(doc.createElement('br'));
    el.after(p);
    scrollTo(p);
    caretIn(p, true);
    return p;
  }
  var SCENES = {
    formatowanie: function () {
      var phrase = 'formatuje zaznaczenie w miejscu', hit = findText(phrase);
      if (!hit) return;
      body.focus({ preventScroll: true });
      window.getSelection().setBaseAndExtent(hit.node, hit.at, hit.node, hit.at + phrase.length);
    },
    tabela: function () {
      var t = $('table', body);
      scrollTo($('h2:nth-of-type(2)', body));
      scrollTo(topOf(t));
      caretIn(t.rows[2].cells[0], true);
      openGrid($('.nt-toolbar [data-nt-menu="grid"]', editor));
      gridSet(4, 3);
    },
    obraz: function () {
      var fig = $('figure.n2-img', body);
      lineAfter(fig);
      insertUpload({ chunk: 2, pace: 1100 });
      histReset();
      docEl.scrollTop = 0;
      scrollTo($('figure.is-uploading', body));
      selectImage(fig);
    },
    menu: function () {
      lineAfter($('ul', body));
      histReset();
      type('/');
    },
    'wiki-link': function () {
      lineAfter($('ul', body), 'Ustalenia z ostatniej rozmowy są w notatce\u00a0');
      histReset();
      type('[[euv');
    },
    zrodlo: function () {
      S.setView('source');
      var hit = findText('Pasek narzędzi');
      if (hit) setCaret(hit.node, hit.at + 5);
    },
    czytanie: function () { S.setView('read'); }
  };
  var demo = !!$('[data-n2-scene]');
  function scene(name, quiet) {
    if (!demo) return;
    if (!SCENES[name]) name = '';
    S.closeMenu();
    if (S.isPaletteOpen()) S.closePalette(true);
    if (root.getAttribute('data-mode') !== 'notatki') S.setMode('notatki');
    S.setView('visual');
    load(DEMO, demoHtml());
    window.getSelection().removeAllRanges();
    if (name) SCENES[name]();
    $$('[data-n2-scene]').forEach(function (b) { var on = b.getAttribute('data-n2-scene') === name; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
    if (!quiet) {
      try {
        var url = new URL(location.href);
        if (name) url.searchParams.set('scene', name); else url.searchParams.delete('scene');
        history.replaceState(null, '', url.pathname.split('/').pop() + url.search + url.hash);
      } catch (e) { /* history is unavailable for this origin */ }
    }
    refresh();
  }
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-n2-scene]');
    if (b) scene(b.classList.contains('active') ? '' : b.getAttribute('data-n2-scene'));
  });

  window.N2 = {
    body: body, overlay: ov,
    flush: histFlush, commit: commit, load: load, refresh: queueRefresh, resetHistory: histReset,
    range: ensureRange, topOf: topOf, caretIn: caretIn, bodyBox: bodyBox, scrollTo: scrollTo, scene: scene
  };

  // ----- Boot -----
  applyView();
  histReset();
  if (demo) scene(query.get('scene') || '', true);
})();
