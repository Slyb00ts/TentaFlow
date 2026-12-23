// ===== File: case-ui.js - parts of a running case that every screen of it shows the same way (window.CSUI): steps, history, deadline =====
// Used by S01 Kwalifikacja and S02 Przekazanie; needs case-model.js and the avatars of o01-canvas.js.
(function () {
  'use strict';
  const PJ = window.PJ, D = PJ.D, O = window.ORG, B = window.BPM, CS = window.CASE, F = D.fmt, esc = PJ.esc, icon = PJ.icon, C = window.O1C, TODAY = O.TODAY;
  const first = id => { const p = O.pname(id).split(' '); return p[0][0] + '. ' + p.slice(1).join(' '); };
  // the case of the deal and the processes it started, as one list of cases
  const family = c => [c].concat(CS.all().concat(CS.closed()).filter(x => x.parent && x.parent.id === c.id));
  const logOf = c => family(c).reduce((a, x) => a.concat(CS.run(x).log.filter(l => { const n = CS.def(x).nodes[l.node]; return !(n && ['xor', 'and', 'call'].indexOf(n.type) >= 0) && !(x !== c && (n && (n.type === 'start' || n.type === 'end'))); }).map((l, i) => ({ l, k: l.at + String(i).padStart(3, '0') }))), []).sort((a, b) => a.k < b.k ? -1 : 1).map(x => x.l);
  const dueChip = d => !d ? '' : PJ.st(d < B.NOW ? 'bad' : d.slice(0, 10) <= O.addDays(TODAY, 1) ? 'warn' : 'muted', (d < B.NOW ? 'po terminie: ' : 'do ') + F.dt(d));
  function dots(c) { const p = CS.path(c), i = p.findIndex(x => x.state === 'now'); return `<span class="s1-dots" data-tip="${esc(c.end ? 'Zakończona' : `Krok ${i + 1} z ${p.length}`)}">${p.map(x => `<i class="is-${x.state}"></i>`).join('')}</span>`; }
  function pathHtml(c) {
    // a long path scrolls sideways on a narrow screen: the step it stands on is brought into view
    requestAnimationFrame(() => document.querySelectorAll('.s1-path').forEach(p => { const n = p.querySelector('.is-now') || p.querySelector('li:last-child'); if (n && p.scrollWidth > p.clientWidth) p.scrollLeft = n.offsetLeft - p.offsetLeft - (p.clientWidth - n.offsetWidth) / 2; }));
    return `<ol class="s1-path" aria-label="Przebieg">${CS.path(c).map(x => { let who = x.who || [], sub = ''; if (x.state === 'now') { const n = CS.now(c); who = n ? [n.w.chooser].concat(n.w.left).filter(Boolean).filter((y, i, a) => a.indexOf(y) === i) : []; if (!who.length) sub = 'brak osoby'; } if (x.state === 'next') { const r = CS.ahead(c, x.id), late = r && r.trace[0] && /kwoty/.test(r.trace[0].text); who = r ? r.n.who.many === 'all' ? r.list : r.list.slice(0, 1) : []; if (!who.length) sub = late ? 'zależy od kwoty' : 'wynika z kroków przed'; }
      return `<li class="is-${x.state}"${x.state === 'now' ? ' aria-current="step"' : ''}><span class="s1-pt">${icon(x.state === 'done' ? 'check' : x.state === 'now' ? 'play' : 'circle')}</span><b>${esc(x.name)}</b><small>${who.length ? who.slice(0, 2).map(id => C.av(id, 'xs')).join('') + `<span>${esc(who.length > 1 ? who.length + ' osoby' : first(who[0]))}</span>` : `<span>${esc(sub)}</span>`}</small></li>`; }).join('')}</ol>`;
  }
  const histHtml = c => `<section class="b1-log s1-hist"><ol>${logOf(c).slice().reverse().map(l => `<li class="${l.tone ? 'is-' + l.tone : ''}">${l.who ? C.av(l.who, 'sm') : `<span class="b1-lico">${icon(l.tone ? 'alert' : 'zap')}</span>`}<span><b>${esc(l.text)}</b><small>${esc(l.who ? O.pname(l.who) : 'automat')}, ${F.dt(l.at)}</small>${l.note ? `<q>${esc(l.note)}</q>` : ''}</span></li>`).join('')}</ol></section>`;
  // the window "Kto ma to zrobić?" of S01, R01 and B01: a decision goes only to people its task in the process allows
  function assignWin(c, t, from, o) {
    const W = window.O1W, K = W.kit, n = CS.node(c, t), team = t.team || [], skip = (n.who.notAuthor ? [c.author] : []).concat(CS.people(c, t).left, team).filter(Boolean), only = CS.mayTake(c, t), left = only && only.filter(id => skip.indexOf(id) < 0);
    if (left && !left.length) { W.open({ title: 'Tej decyzji nie można oddać', icon: 'lock', size: 'sm', foot: '<span class="pj-spacer"></span><button class="btn btn-primary" type="button" data-window-close>Rozumiem</button>', body: `<p>${esc(n.name)}: osobę wskazuje proces, a nad nią nie ma już przełożonego ani zastępcy.</p><p class="o1-hint">Zastępstwo na czas nieobecności ustawia się w strukturze, a zasadę w procesie.</p>` }); return; }
    W.open({ title: 'Kto ma to zrobić?', icon: 'user-plus', size: 'sm', ok: 'Przydziel', body: `<p>${esc(n.name)}${from ? ', zamiast: ' + esc(O.pname(from)) : ''}. Zmienia się tylko ta sprawa, proces zostaje bez zmian.</p>${only ? `<p class="o1-hint">${icon('info')}To decyzja, więc na liście są tylko zastępcy i przełożeni osoby, którą wskazuje proces.</p>` : ''}` + K.form([K.row('Osoba', K.peopleBox('who')), K.row('Powód', K.inp('why', '', { ph: 'np. urlop bez zastępstwa' }))]), onOpen: el => W.people(el, 'who', { focus: true, skip, only: left }), onOk: v => { if (!v.who) return 'Wybierz osobę.'; if (!v.why) return 'Wpisz powód, zostanie w historii.'; if (!CS.canTake(c, t, v.who)) return 'Proces nie pozwala tej osobie podjąć tej decyzji.'; o(v); } });
  }
  window.CSUI = { first, family, logOf, dueChip, dots, pathHtml, histHtml, assignWin };
})();
