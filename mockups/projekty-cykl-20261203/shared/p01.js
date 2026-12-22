// ===== File: p01.js - P01 Moja praca: "Na dziś" and the queues of a function (założenia, section 14), for every role of ?rola= =====
// The signed-in person follows the role (pm AK, dev MN, tester EW, security JM, release KD, koordynator RK). People with
// several functions get a function switch in the toolbar. Every position opens the context panel (PJ.showEntity).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var role = D.work[sc.rola] ? sc.rola : 'pm';
  var person = D.person(D.work[role].who);
  PJ.setMe(person.id);
  var FN_ROLE = { 'PM': 'pm', 'Developer': 'dev', 'Tester': 'tester', 'Security / PSO': 'security', 'Release Manager': 'release', 'Koordynator zgłoszeń': 'koordynator' };
  var PRIMARY = {
    pm: '<button class="btn btn-primary" type="button" data-cmd="new.task">' + icon('plus') + '<span class="pj-btn-text">Nowe zadanie</span></button>',
    dev: '<button class="btn btn-primary" type="button" data-cmd="new.task">' + icon('plus') + '<span class="pj-btn-text">Nowe zadanie</span></button>',
    tester: '<button class="btn btn-primary" type="button" data-p01="bug">' + icon('bug') + '<span class="pj-btn-text">Zgłoś błąd</span></button>',
    security: '<button class="btn btn-primary" type="button" data-cmd="new.psirt">' + icon('shield-alert') + '<span class="pj-btn-text">Nowa sprawa PSIRT</span></button>',
    release: '<button class="btn btn-primary" type="button" data-open-tab="release:2.4.4">' + icon('file-text') + '<span class="pj-btn-text">Changelog 2.4.4 do zatwierdzenia</span></button>',
    koordynator: '<button class="btn btn-primary" type="button" data-cmd="new.ticket">' + icon('plus') + '<span class="pj-btn-text">Zarejestruj zgłoszenie</span></button>'
  };
  var CLIENT_PROJECT = { energetyka: 'ec', wodociagi: 'wm', szpital: 'sw' };
  var view = role, filter = {}, query = '';

  function q(sel) { return doc.querySelector('[data-p01="' + sel + '"]'); }
  function projectOf(ref) {
    var info = PJ.entityInfo(ref);
    if (!info) return 'nextapp';
    var e = info.e;
    switch (info.kind) {
      case 'ticket': return e.project;
      case 'mr': return e.project || 'nextapp';
      case 'milestone': return 'wd';
      case 'commitment': case 'install': return CLIENT_PROJECT[e.client];
      case 'risk': return e.ref && e.ref.indexOf('project:') === 0 ? e.ref.slice(8) : e.ref ? projectOf(e.ref) : 'nextapp';
      default: return 'nextapp';
    }
  }

  // ----- "Na dziś": at most 5 positions, each with a due date or a clock -----
  function todayCard(it) {
    var info = PJ.entityInfo(it.ref);
    if (!info) return '';
    var e = info.e, foot;
    if (it.clock && e.clocks && e.clocks[it.clock]) foot = PJ.clock(e.clocks[it.clock], { label: true });
    else if (it.due) {
      var days = Math.round((D.time.toMin(it.due.slice(0, 10)) - D.time.toMin(D.NOW.slice(0, 10))) / 1440);
      foot = '<span class="p01-due' + (days <= 1 ? ' is-soon' : '') + '">' + icon('calendar') + 'termin ' + F.date(it.due) + (days === 0 ? ' · dziś' : days === 1 ? ' · jutro' : ' · za ' + days + ' dni') + '</span>';
    } else foot = '';
    return '<button class="p01-card" type="button" data-entity="' + esc(it.ref) + '" data-peek="' + esc(it.ref) + '" data-proj="' + projectOf(it.ref) + '">' +
      '<span class="p01-card-top"><span class="cell-ico"' + (info.t ? ' data-t="' + info.t + '"' : '') + '>' + icon(info.icon) + '</span>' + (info.key ? '<span class="pj-key">' + esc(info.key) + '</span>' : '') + '<span class="p01-kind">' + esc(info.label) + '</span>' + (e.conf ? icon('lock', 'p01-lock') : '') + '</span>' +
      '<span class="p01-card-title">' + esc(info.title) + '</span><span class="p01-card-why">' + esc(it.why) + '</span><span class="p01-card-foot">' + foot + '</span></button>';
  }

  // ----- queues -----
  function panel(qd, inner, count) {
    return '<section class="pj-panel" data-q="' + qd.id + '"><header class="pj-panel-head">' + icon(qd.icon) + '<span class="pj-panel-title">' + esc(qd.title) + '</span>' + (count !== null ? '<span class="pj-panel-count">' + count + '</span>' : '') +
      (qd.more ? '<a class="pj-link p01-more" href="' + qd.more.href + '">' + esc(qd.more.label) + icon('arrow-r', 'icon-sm') + '</a>' : '') + '</header><div class="pj-panel-body">' + inner + '</div></section>';
  }
  function rows(refs, o) { return refs.map(function (ref) { return PJ.rowHtml(ref, o).replace('<button class="pj-row', '<button data-proj="' + projectOf(ref) + '" class="pj-row'); }).join(''); }
  function loadPanel(qd) {
    var inner = qd.load.map(function (id) {
      var p = D.person(id), cls = p.load > 90 ? 'is-bad' : p.load > 80 ? 'is-warn' : 'is-ok';
      return '<div class="pj-load" data-peek="person:' + id + '">' + PJ.who(id) + '<span class="pj-progress ' + cls + '"><i style="--p:' + (p.load / 100) + '"></i></span><span class="pj-load-v ' + cls + '">' + p.load + '%</span></div>';
    }).join('');
    var over = qd.load.filter(function (id) { return D.person(id).load > 90; }).length;
    return panel(qd, inner + '<div class="pj-panel-note">' + over + ' ' + PJ.plural(over, 'osoba ponad', 'osoby ponad', 'osób ponad') + ' 90%. Jan Wójcik nieobecny 07-08.12: kroki DevOps przejmuje zastępca z reguły.</div>', qd.load.length);
  }
  function backportPanel(qd) {
    var lines = ['2.5', '2.4', '2.3'], ST = { scalone: ['ok', 'scalone'], review: ['info', 'review'], testy: ['info', 'testy'], 'w-toku': ['warn', 'w toku'], 'do-zrobienia': ['muted', 'do zrobienia'] };
    var inner = '<table class="pj-matrix p01-matrix"><thead><tr><th>Zadanie</th>' + lines.map(function (l) { return '<th>' + l + '</th>'; }).join('') + '</tr></thead><tbody>' + qd.backports.map(function (k) {
      var t = D.task(k);
      return '<tr data-proj="nextapp"><td><button class="pj-link" type="button" data-entity="task:' + k + '" data-peek="task:' + k + '">' + k + '</button>' + (t.conf ? ' ' + icon('lock', 'p01-lock') : '') + '</td>' + lines.map(function (l) { var s = ST[t.backport[l]] || ['muted', '-']; return '<td>' + PJ.st(s[0], s[1]) + '</td>'; }).join('') + '</tr>';
    }).join('') + '</tbody></table><div class="pj-panel-note">Backport do 2.3 wymaga zgody na wydanie bezpieczeństwa 2.3.10 (linia kończy wsparcie 31.12).</div>';
    return panel(qd, inner, qd.backports.length);
  }
  function groupedPanel(qd) {
    var groups = [['doing', 'W toku'], ['review', 'Weryfikacja'], ['todo', 'Do zrobienia']], cat = {};
    D.procedures.forEach(function (p) { p.steps.forEach(function (s) { cat[p.id + ':' + s.id] = s.cat; }); });
    var inner = groups.map(function (g) {
      var refs = qd.refs.filter(function (r) { var t = D.entity(r); return cat[t.proc + ':' + t.step] === g[0]; });
      return refs.length ? '<div class="pj-panel-group">' + g[1] + '</div>' + rows(refs) : '';
    }).join('');
    return panel(qd, inner, qd.refs.length);
  }
  function queuePanel(qd) {
    if (qd.load) return loadPanel(qd);
    if (qd.backports) return backportPanel(qd);
    if (qd.group) return groupedPanel(qd);
    return panel(qd, rows(qd.refs, { clock: qd.clock }) + (qd.note ? '<div class="pj-panel-note">' + esc(qd.note) + '</div>' : ''), qd.refs.length);
  }

  // ----- render the layout of a function -----
  function render() {
    var w = D.work[view];
    q('strip').innerHTML = w.today.slice(0, 5).map(todayCard).join('');
    q('today-sub').textContent = Math.min(5, w.today.length) + ' ' + PJ.plural(Math.min(5, w.today.length), 'pozycja', 'pozycje', 'pozycji') + ' z terminem · ' + w.label + (view !== role ? ' (zastępstwo)' : '');
    var host = q('queues');
    // at most 3 queues at once; the rest waits folded under "Więcej" (open state remembered), so the first screen stays calm
    var main = w.queues.slice(0, 3), rest = w.queues.slice(3), moreOpen = PJ.ui.get('p01-more:' + view, false);
    host.setAttribute('data-n', String(main.length));
    host.innerHTML = main.map(queuePanel).join('') + (rest.length ? '<details class="p01-moreq" data-p01="more"' + (moreOpen ? ' open' : '') + '><summary>' + icon('chevron-d', 'p01-moreq-chev') + '<span class="p01-moreq-t">Więcej</span><span class="pj-muted">' + esc(rest.map(function (x) { return x.title; }).join(' · ')) + '</span></summary>' +
      '<div class="p01-queues p01-moreq-body" data-n="' + rest.length + '">' + rest.map(queuePanel).join('') + '</div></details>' : '');
    var md = host.querySelector('[data-p01="more"]');
    if (md) md.addEventListener('toggle', function () { PJ.ui.set('p01-more:' + view, md.open); });
    q('primary').innerHTML = PRIMARY[view];
    PJ.hydrate(q('body'));
    applyFilters();
  }
  function applyFilters() {
    var qf = PJ.fold(query.trim());
    doc.querySelectorAll('[data-p01="body"] [data-proj]').forEach(function (n) {
      var okProj = !filter.projekt || n.getAttribute('data-proj') === filter.projekt;
      var okText = !qf || PJ.fold(n.textContent).indexOf(qf) >= 0;
      n.hidden = !(okProj && okText);
    });
    doc.querySelectorAll('[data-p01="body"] .pj-panel').forEach(function (p) {
      var any = p.querySelector('[data-proj]:not([hidden])') || p.querySelector('.pj-load');
      var empty = p.querySelector('.p01-empty');
      if (!any && !empty) p.querySelector('.pj-panel-body').insertAdjacentHTML('beforeend', '<div class="p01-empty pj-empty">' + icon('check-circle') + '<b>Pusto</b><span>Nic tu nie pasuje do filtrów.</span></div>');
      else if (any && empty) empty.remove();
    });
  }

  // ----- toolbar: function switch, project chip, search -----
  var fnHost = q('fn');
  if (person.functions.length > 1) {
    fnHost.hidden = false;
    fnHost.innerHTML = person.functions.map(function (f) { var r = FN_ROLE[f]; return '<button type="button" data-fn="' + r + '"' + (r === view ? ' class="active"' : '') + '>' + esc(f) + '</button>'; }).join('');
    fnHost.addEventListener('click', function (e) {
      var b = e.target.closest('[data-fn]');
      if (!b) return;
      view = b.getAttribute('data-fn');
      fnHost.querySelectorAll('button').forEach(function (x) { x.classList.toggle('active', x === b); });
      render();
    });
  }
  var projIds = {};
  Object.keys(D.work).forEach(function (k) { D.work[k].today.forEach(function (t) { projIds[projectOf(t.ref)] = 1; }); D.work[k].queues.forEach(function (qq) { (qq.refs || []).forEach(function (r) { projIds[projectOf(r)] = 1; }); }); });
  PJ.filterChips(q('chips'), {
    name: 'moja-praca:' + role,
    defs: [{ key: 'projekt', label: 'Projekt', icon: 'folder', pinned: true, options: D.projects.filter(function (p) { return projIds[p.id]; }).map(function (p) { return { v: p.id, label: p.name }; }) }],
    onChange: function (v) { filter = v; applyFilters(); }
  });
  filter = PJ.ui.get('filters', {})['moja-praca:' + role] || {};
  q('search').addEventListener('input', function (e) { query = e.target.value; applyFilters(); });
  doc.addEventListener('click', function (e) { if (e.target.closest && e.target.closest('[data-p01="bug"]')) PJ.newItem('task', { type: 'bug' }); });
  // the highlighted row follows the context panel
  PJ.on('ctx', function (v) { if (!v) doc.querySelectorAll('.p01-card.is-active, [data-p01="body"] .pj-row.is-active').forEach(function (n) { n.classList.remove('is-active'); }); });
  doc.addEventListener('click', function (e) {
    var c = e.target.closest && e.target.closest('.p01-card');
    if (!c) return;
    doc.querySelectorAll('.p01-card.is-active').forEach(function (n) { n.classList.remove('is-active'); });
    c.classList.add('is-active');
  });
  render();
})();
