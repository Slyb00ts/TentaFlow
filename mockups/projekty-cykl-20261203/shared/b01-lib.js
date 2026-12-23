// ===== File: b01-lib.js - B01 library: the panel on the left with everything that can be put on a diagram, with descriptions (window.B1L) =====
// The process editor and the flow editor give it groups: {id, name, items: [{id, name, hint, icon, tone, act}], top}. The top group holds what is
// used most, so a search skips it. A model with `fold` keeps the groups after the top one behind one button.
(function () {
  'use strict';
  const PJ = window.PJ, esc = PJ.esc, icon = PJ.icon, L = window.B1L = { more: false }, shut = {}, side = document.querySelector('.pj-side'); let now = '', word = '';
  const $ = (s, r) => (r || side).querySelector(s);
  const tile = (x, g) => `<button class="b1-tile" type="button" ${x.act ? `data-a="${x.act}"` : `data-pal="${esc(x.id)}"`} data-find="${esc(PJ.fold(x.name + ' ' + x.hint + ' ' + g))}" data-tip="${esc(x.hint)}"${x.tone ? ` style="--c:var(--${x.tone})"` : ''}><i>${icon(x.icon)}</i><span><b>${esc(x.name)}</b><small>${esc(x.hint)}</small></span></button>`;
  // over the diagram (phone, narrow window) the panel closes by itself once something was picked
  L.over = () => PJ.isPhone() || getComputedStyle(side).position === 'absolute';
  L.isOpen = () => side.closest('.pj-shell').getAttribute('data-side') === 'open';
  L.off = () => { if (side.querySelector('.b1-lib') && L.over() && L.isOpen()) PJ.toggleSide(false); };
  // one place waits for a block chosen from the whole library (the plus of a step, a point on an arrow)
  L.next = text => { const n = $('.b1-next'); if (!n) return; n.hidden = !text; if (text) { n.innerHTML = `<span>${esc(text)}</span><button class="pj-icon-btn is-sm" type="button" data-a="libnext" aria-label="Anuluj">${icon('x')}</button>`; PJ.toggleSide(true); if (!PJ.isPhone()) $('.b1-find input').focus(); } };
  L.draw = function (key, m) {
    if (now === key && $('.b1-lib')) return; if (now !== key) word = ''; now = key; const all = m.groups.filter(g => !g.top).reduce((s, g) => s + g.items.length, m.fold ? m.groups[0].items.length : 0);
    side.innerHTML = `<div class="b1-lib${m.fold ? ' is-fold' : ''}"><div class="b1-lib-h"><b>${esc(m.title)}</b><em>${all}</em><button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń panel" data-tip="Zwiń panel" data-kbd="Mod+\\">${icon('panel-left')}</button></div><label class="b1-find">${icon('search')}<input class="input" type="search" placeholder="Szukaj" aria-label="Szukaj: ${esc(m.title.toLowerCase())}" autocomplete="off"></label><div class="b1-next" hidden></div><div class="b1-lib-l">${m.groups.map(g => `<section data-g="${esc(g.id)}"${g.top ? ' data-top' : ''}><button class="b1-lib-g" type="button" data-a="libgroup" data-v="${esc(g.id)}">${esc(g.name)}<i>${g.items.length}</i>${icon('chevron-d')}</button><div>${g.items.map(x => tile(x, g.name)).join('')}</div></section>${g.top && m.fold ? `<button class="b1-lib-more" type="button" data-a="libmore">${icon('more')}<span></span><i>${all - g.items.length}</i>${icon('chevron-d')}</button>` : ''}`).join('')}<div class="o1-hint b1-none" hidden>Nic nie pasuje.</div></div></div>`;
    $('input').addEventListener('input', e => { word = e.target.value; show(); }); $('input').addEventListener('keydown', e => { if (e.key === 'Escape' && word) { e.stopPropagation(); word = e.target.value = ''; show(); } }); show();
  };
  function show() {
    if (!$('.b1-lib')) return;
    const w = PJ.fold(word).split(' ').filter(Boolean), box = $('.b1-lib'), fold = box.classList.contains('is-fold'), more = $('.b1-lib-more'); let any = false;
    box.querySelectorAll('section').forEach(s => { const top = s.hasAttribute('data-top'); let n = 0; s.querySelectorAll('.b1-tile').forEach(t => { const on = w.every(q => t.dataset.find.indexOf(q) >= 0); t.hidden = !on; if (on) n++; });
      s.hidden = w.length ? !n || top && !fold : fold && !top && !L.more; const open = !!w.length || !shut[s.dataset.g]; s.classList.toggle('is-shut', !open); s.firstChild.setAttribute('aria-expanded', open); if (!s.hidden) any = true; });
    if (more) { more.hidden = !!w.length; more.setAttribute('aria-expanded', L.more); more.querySelector('span').textContent = L.more ? 'Mniej elementów' : 'Więcej elementów'; } $('.b1-none').hidden = any;
  }
  L.toMore = how => { const l = $('.b1-lib-l'), b = $('.b1-lib-more'), g = $('.b1-lib-g'); l.scrollTo({ top: Math.floor(b.offsetTop - g.offsetHeight - 8), behavior: how || 'auto' }); };
  L.ACT = { libgroup: v => { shut[v] = !shut[v]; show(); }, libmore: () => { L.more = !L.more; show(); if (L.more) L.toMore('smooth'); } };
})();
