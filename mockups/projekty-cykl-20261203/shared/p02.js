// ===== File: p02.js - P02 Projekty (portfel): the tree of every project with state filters, task counters and health, the project menu and its windows =====
// Table rows come from PJ_DATA.projects (plus the archived and ended projects of this screen); group headers are extra rows of the same
// PJ.table (row class is-group), so sorting, search and keys keep working. A main project leads its subprojects (tree).
// Functions of the current Projekty kept here (funkcje-obecnych-projektow.md 9, 10): filters Aktywne / Zarchiwizowane / Zakończone /
// Wszystkie with counts, filter by my function, subproject tree, open / mine / overdue task counters, menu: new subproject, move under
// another parent, end / resume with the blocking tasks and the prefix typed, archive (PJ.impactWindow), delete (P28), import with the
// tree preview and the vectors decision. "Nowy projekt" and "Dodaj podprojekt" open the wizard P35 (p35-nowy-projekt.html).
// Scenes: domyslna | przenies | zakoncz | archiwizuj | archiwum | import (nowy opens P35, z-szansy opens S02).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var explicitScene = new URLSearchParams(location.search).has('scene');
  var body = doc.querySelector('[data-p02="body"]');
  var TODAY = D.NOW.slice(0, 10);
  var TONE_ORDER = { bad: 0, warn: 1, info: 2, ok: 3, muted: 4 };
  var TONE_TEXT = { bad: 'Problem', warn: 'Uwaga', info: 'W toku', ok: 'W porządku', muted: 'Bez terminów' };
  var DIMS = [['sla', 'SLA', 'gauge'], ['wydania', 'Wydania', 'rocket'], ['bezp', 'Bezpieczeństwo', 'shield'], ['harm', 'Harmonogram', 'calendar']];
  var STATUS = [['active', 'Aktywne'], ['archived', 'Zarchiwizowane'], ['ended', 'Zakończone'], ['all', 'Wszystkie']];
  // functions are roles of the organisation's role catalogue (założenia 22.2); the same list as P04
  var FUNCTIONS = D.roles.filter(function (r) { return r.builtin; }).map(function (r) { return r.id; });
  // members of each project (PJ_DATA.members, the same list as P04): [person, functions (null = the person's own)]
  var TEAM = {};
  Object.keys(D.members).forEach(function (pid) { TEAM[pid] = D.members[pid].map(function (m) { return m[1] ? [m[0], m[1].split(',')] : m[0]; }); });
  function teamOf(pid) {
    return (TEAM[pid] || []).map(function (x) { var id = typeof x === 'string' ? x : x[0], p = D.person(id); return { id: id, fns: typeof x === 'string' ? p.functions.slice() : x[1].slice() }; });
  }
  function meId() { return PJ.me().id; }
  function myFns(pid) { var m = teamOf(pid).filter(function (x) { return x.id === meId(); })[0]; return m ? m.fns : []; }

  // =============================================================================
  // Projects of the screen: PJ_DATA.projects plus the archived and ended ones (PJ_DATA.inactiveProjects, status / lifecycle with
  // who, when and why).
  // =============================================================================
  var LOCAL_PROJECTS = D.inactiveProjects;
  function rowOf(p, local) {
    return { id: p.id, src: local ? null : p, local: local ? p : null, name: p.name, type: p.type, key: p.key, client: p.clientId || null, contract: p.contract || null, unit: p.unit || null, template: p.template,
      modules: (p.modules || D.types[p.type].modules).slice(), pm: p.pm, next: p.next || '', fav: !!p.fav, parentId: p.parent || null, about: p.about || '',
      status: p.status || 'active', life: p.lifecycle || 'active', archived: p.archived || null, ended: p.ended || null, health: local ? {} : healthOf(p) };
  }
  // =============================================================================
  // Health: four dimensions, each {tone, text}; the row shows the worst one as a sentence with a dot
  // =============================================================================
  function ticketsOfClient(client) { return D.tickets.filter(function (t) { return t.client === client; }); }
  function slaOf(client) {
    var list = ticketsOfClient(client), by = function (r) { return list.filter(function (t) { return t.risk === r; }); };
    var bad = by('przekroczone'), warn = by('zagrozone'), pause = by('pauza');
    if (bad.length) return { tone: 'bad', text: bad.map(function (t) { return t.key + ' ' + D.time.clock(t.clocks.resolve).text; }).join(', ') + (warn.length ? '; zagrożone: ' + warn.map(function (t) { return t.key; }).join(', ') : '') };
    if (warn.length) return { tone: 'warn', text: 'Zagrożone ' + warn.map(function (t) { return t.key; }).join(', ') + (pause.length ? '; ' + pause.length + ' w pauzie' : '') };
    return { tone: 'ok', text: list.length + ' ' + PJ.plural(list.length, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń') + ' w terminie' };
  }
  function installsOf(client) {
    var list = D.installs.filter(function (i) { return i.client === client; });
    var old = list.filter(function (i) { return /^2\.3\./.test(i.version); })[0];
    var text = list.map(function (i) { return i.env + ' ' + i.version; }).join(', ');
    if (old) return { tone: 'warn', text: 'Produkcja ' + old.version + ': koniec wsparcia linii 2.3 za ' + D.facts.lines.l23DaysLeft + ' dni' };
    return { tone: 'ok', text: text.charAt(0).toUpperCase() + text.slice(1) };
  }
  function healthOf(p) {
    var f = D.facts, h = {};
    if (p.id === 'nextapp') {
      var rel = D.release('2.5.0');
      h.bezp = { tone: 'warn', text: 'Bramka bezpieczeństwa 2.5.0 czeka na ' + f.security.gateBlocker + '; ' + f.security.open + ' otwartych znalezisk (High ' + f.security.high + ')' };
      h.wydania = { tone: 'info', text: '2.5.0 w stabilizacji, kandydat ' + rel.candidate + ', wydanie ' + F.date(rel.planned) };
      h.harm = { tone: 'ok', text: p.sprint.name + ', dzień ' + f.sprint.day + ' z ' + f.sprint.days };
    } else if (p.id === 'tentaflow') {
      var tf = D.release('0.4.0-beta.1');
      h.wydania = { tone: 'ok', text: tf.v + ' w kanale beta od ' + F.date(tf.released) };
      h.bezp = { tone: 'ok', text: 'Brak otwartych znalezisk High' };
      h.harm = { tone: 'ok', text: (p.method || 'Kanban') + ', linia 0.4' };
    } else if (p.type === 'utrzymanie') {
      h.sla = slaOf(p.clientId);
      h.wydania = installsOf(p.clientId);
    } else if (p.template === 'realizacja' && p.golive) {
      // the deployment of the data (WD); a realisation made in the wizard has no schedule yet
      var d = D.deployment, pl = D.plan(p.id);
      if (p.id !== 'wd') { h.harm = pl ? { tone: 'ok', text: 'Harmonogram w terminie, ' + pl.tasks.length + ' ' + F.plural(pl.tasks.length, 'zadanie', 'zadania', 'zadań') } : { tone: 'info', text: 'Harmonogram do ułożenia' }; h.wydania = { tone: 'info', text: 'Koniec ' + F.date(p.golive) }; }
      else h.harm = { tone: 'warn', text: d.delay.stream + ' opóźniona o ' + d.delay.days + ' dni rob. (' + d.delay.cause + ')' };
      if (p.id === 'wd') h.wydania = { tone: 'info', text: 'Go-live ' + F.date(p.golive) + ' wymaga ' + p.requires + ' (' + F.date(D.release('2.5.0').planned) + ')' };
    } else if (p.template === 'klient' && p.children.length) {
      // a project with subprojects sums them up: SLA and installations of the company, the schedule of a deployment
      h.sla = slaOf(p.clientId);
      h.wydania = installsOf(p.clientId);
      var dep = p.children.map(D.project).filter(function (c) { return c.id === 'wd'; })[0];
      if (dep) h.harm = { tone: 'warn', text: dep.name + ': ' + D.deployment.delay.stream.toLowerCase() + ' opóźniona o ' + D.deployment.delay.days + ' dni rob.' };
    } else if (p.template === 'ml') {
      h.harm = { tone: 'info', text: 'Trening v3 w toku' };
    }
    return h;
  }
  function worst(h) {
    var keys = Object.keys(h);
    if (!keys.length) return null;
    keys.sort(function (a, b) { return TONE_ORDER[h[a].tone] - TONE_ORDER[h[b].tone]; });
    return { key: keys[0], dim: h[keys[0]], second: keys[1] ? h[keys[1]] : null };
  }
  function toneOf(p) { var w = worst(p.health); return w ? w.dim.tone : 'muted'; }
  function quietSentence(r) {
    if (r.status === 'archived') return 'Zarchiwizowany ' + F.date(r.archived.at) + ', tylko do odczytu';
    if (r.life === 'ended') return 'Zakończony ' + F.date(r.ended.at);
    if (r.type === 'dokumenty') { var n = D.itemsOf(r.id).length; return n + ' ' + PJ.plural(n, 'element', 'elementy', 'elementów') + ' danych, bez zadań i terminów'; }
    return 'Nowy projekt, jeszcze bez terminów';
  }

  var projects = D.projects.map(function (p) { return rowOf(p, false); }).concat(LOCAL_PROJECTS.map(function (p) { return rowOf(p, true); }));
  function byId(id) { return projects.filter(function (x) { return x.id === id; })[0] || null; }
  function parentOf(r) { return r.parentId ? byId(r.parentId) : null; }
  function childrenOf(r) { return projects.filter(function (x) { return x.parentId === r.id; }); }
  function descendantsOf(r) { var out = []; childrenOf(r).forEach(function (c) { out.push(c); out = out.concat(descendantsOf(c)); }); return out; }
  function treeKey(r) { var p = parentOf(r); return p ? treeKey(p) + '\u0001' + r.name : r.name; }
  function fullName(r) { var p = parentOf(r); return p ? fullName(p) + ' › ' + r.name : r.name; }
  function isActive(r) { return r.status === 'active' && r.life === 'active'; }
  function stateOf(r) { return r.status === 'archived' ? 'archived' : r.life === 'ended' ? 'ended' : 'active'; }

  // =============================================================================
  // Task counters: open, mine, overdue (tasks of the project; a maintenance project works on its client tickets)
  // =============================================================================
  function isOpenTask(t) { return t.type !== 'epic' && ['gotowe', 'wydanie'].indexOf(t.step) < 0; }
  function ownWork(r) {
    if (!r.src) return { tasks: [], tickets: [] };
    return { tasks: D.tasksOf(r.id).filter(isOpenTask), tickets: r.type === 'utrzymanie' ? D.ticketsOf(r.id) : [] };
  }
  function countOf(list) {
    var me = meId(), c = { open: 0, mine: 0, overdue: 0 };
    list.tasks.forEach(function (t) { c.open++; if (t.who === me) c.mine++; if (t.due && t.due < TODAY) c.overdue++; });
    list.tickets.forEach(function (t) { c.open++; if (t.who === me) c.mine++; if (t.risk === 'przekroczone') c.overdue++; });
    return c;
  }
  function countsOf(r) {
    var own = countOf(ownWork(r)), sub = { open: 0, mine: 0, overdue: 0 };
    descendantsOf(r).forEach(function (c) { var x = countOf(ownWork(c)); sub.open += x.open; sub.mine += x.mine; sub.overdue += x.overdue; });
    return { open: own.open + sub.open, mine: own.mine + sub.mine, overdue: own.overdue + sub.overdue, own: own, sub: sub };
  }

  // =============================================================================
  // Rows: projects plus group headers
  // =============================================================================
  var grouping = PJ.ui.get('grouping', 'szablon');
  var collapsed = PJ.ui.get('collapsed', {});
  var treeClosed = PJ.ui.get('treeClosed', {});
  var status = explicitScene ? (sc.scene === 'archiwum' ? 'archived' : 'active') : PJ.ui.get('status', 'active');
  // grouping (decision 2026-12-05: no kinds of projects): by the template of the main project, by the client, by the department
  // that leads the main project, or a plain tree; a subproject stays under its main project so the tree is never split
  var GROUP_LABEL = { szablon: 'Według szablonu', klient: 'Według klienta', dzial: 'Według działu', brak: 'Drzewo bez grup' };
  if (!GROUP_LABEL[grouping]) grouping = 'szablon';
  function rootOf(r) { var p = parentOf(r); return p ? rootOf(p) : r; }
  function rootType(r) { return rootOf(r).type; }
  function groupsOf(mode) {
    if (mode === 'szablon') return D.templates.map(function (t) { return { id: 'szablon:' + t.id, label: t.label, icon: t.icon, ptype: t.id, match: function (r) { return rootType(r) === t.id; } }; });
    if (mode === 'klient') return companies().map(function (c) { return { id: 'klient:' + c.id, label: c.name, icon: 'building', match: function (r) { return rootOf(r).client === c.id; } }; })
      .concat([{ id: 'klient:-', label: 'Bez klienta', icon: 'folder', match: function (r) { return !rootOf(r).client; } }]);
    if (mode === 'dzial') return D.orgUnits.map(function (u) { return { id: 'dzial:' + u.id, label: u.name, icon: 'sitemap', match: function (r) { return rootOf(r).unit === u.id; } }; })
      .concat([{ id: 'dzial:-', label: 'Bez działu', icon: 'folder', match: function (r) { return !rootOf(r).unit; } }]);
    return [];
  }
  function buildRows() {
    projects.forEach(function (r) { r.treeKey = treeKey(r); });
    if (grouping === 'brak') { projects.forEach(function (r) { r.__gi = 0; r.__gid = null; }); return projects.slice(); }
    var out = [];
    groupsOf(grouping).forEach(function (g, gi) {
      var kids = projects.filter(g.match);
      if (!kids.length) return;
      out.push({ id: 'g-' + g.id, __group: true, __gi: gi, gid: g.id, label: g.label, icon: g.icon, ptype: g.ptype, kids: kids });
      kids.forEach(function (r) { r.__gi = gi; r.__gid = g.id; out.push(r); });
    });
    return out;
  }

  // ----- sorting inside groups: the key carries the group index, the header always leads its group, a child follows its parent -----
  var ctrl = null;
  function dir() { return ctrl && ctrl.sortDir < 0 ? -1 : 1; }
  function gkey(r, v) {
    var pre = String(dir() < 0 ? 900 - (r.__gi || 0) : 100 + (r.__gi || 0));
    if (r.__group) return pre + (dir() < 0 ? '￿' : ' ');
    return pre + '|' + v;
  }
  function pad(n) { return ('0000' + n).slice(-5); }

  // ----- cells -----
  function moduleIcons(r) {
    var mods = D.modules.filter(function (m) { return r.modules.indexOf(m.id) >= 0; });
    var shown = mods.slice(0, 6);
    return '<span class="p02-mods">' + shown.map(function (m) { return '<span class="p02-mod" data-tip="' + esc(m.label) + '">' + icon(m.icon) + '</span>'; }).join('') +
      (mods.length > shown.length ? '<span class="p02-mod-more" data-tip="' + esc(mods.slice(6).map(function (m) { return m.label; }).join(', ')) + '">+' + (mods.length - shown.length) + '</span>' : '') + '</span>';
  }
  function stateChip(r, always) {
    if (!always && status === stateOf(r)) return '';
    if (r.status === 'archived') return PJ.st('muted', 'zarchiwizowany', 'archive');
    if (r.life === 'ended') return PJ.st('muted', 'zakończony', 'flag');
    return '';
  }
  function nameCell(r) {
    if (r.__group) {
      var vis = visibleKids(r);
      return '<span class="p02-group-label"><span class="p02-chev' + (collapsed[r.gid] ? ' is-closed' : '') + '">' + icon('chevron-d') + '</span><span class="cell-ico"' + (r.ptype ? ' data-ptype="' + r.ptype + '"' : '') + '>' + icon(r.icon) + '</span>' +
        '<b>' + esc(r.label) + '</b><span class="p02-group-n">' + vis + (vis !== r.kids.length ? ' z ' + r.kids.length : '') + '</span></span>';
    }
    var t = D.types[r.type], par = parentOf(r), kids = childrenOf(r).filter(inStatus), showTree = par && matches(par);
    var toggle = kids.length ? '<button class="p02-tree-btn' + (treeClosed[r.id] ? ' is-closed' : '') + '" type="button" data-p02-tree="' + r.id + '" aria-expanded="' + !treeClosed[r.id] + '" aria-label="' + (treeClosed[r.id] ? 'Pokaż' : 'Zwiń') + ' podprojekty: ' + esc(r.name) + '" data-tip="' + kids.length + ' ' + PJ.plural(kids.length, 'podprojekt', 'podprojekty', 'podprojektów') + '">' + icon('chevron-d') + '</button>' : '';
    return (showTree ? '<span class="p02-tree" aria-hidden="true"></span>' : '') + toggle + '<span class="cell-ico" data-ptype="' + r.type + '">' + icon(t.icon) + '</span><span class="cell-2"><span class="cell-title">' + esc(r.name) + (r.fav ? ' <span class="p02-star" data-tip="Ulubiony">' + icon('star', 'icon-sm') + '</span>' : '') + '</span>' +
      '<span class="cell-sub">' + (r.key ? '<span class="pj-key">' + r.key + '</span> · ' : '') + esc(t.label) + (par && !showTree ? ' · podprojekt ' + esc(par.name) : '') + (kids.length ? ' · ' + kids.length + ' ' + PJ.plural(kids.length, 'podprojekt', 'podprojekty', 'podprojektów') : '') + '</span></span>' + stateChip(r);
  }
  function clientCell(r) {
    if (r.__group) return '';
    if (!r.client) return '<span class="pj-muted">-</span>';
    var c = companyOf(r.client), k = r.contract ? D.contract(r.contract) : null;
    return '<span class="cell-2"><span class="cell-title p02-small"><button class="pj-link" type="button" data-peek="company:' + c.id + '" data-entity="company:' + c.id + '">' + esc(c.short) + '</button></span><span class="cell-sub">' + (k ? esc(k.id + ' · ' + D.plans[k.plan].name) : 'bez umowy') + '</span></span>';
  }
  function tasksCell(r) {
    if (r.__group) return '';
    if (!r.modules.some(function (m) { return m === 'zadania' || m === 'sla'; }) && !descendantsOf(r).length) return '<span class="pj-muted" data-tip="Projekt bez modułu Zadania">-</span>';
    var c = countsOf(r);
    var tip = 'Otwarte: ' + c.own.open + ' w projekcie' + (descendantsOf(r).length ? ', ' + c.sub.open + ' w podprojektach' : '') + '. Moje: ' + c.mine + '. Po terminie: ' + c.overdue + '.';
    return '<span class="p02-cnt" data-tip="' + esc(tip) + '" data-tip-wide><b class="p02-cnt-n">' + c.open + '</b><span class="cell-2"><span class="p02-cnt-l">moje ' + c.mine + '</span><span class="cell-sub' + (c.overdue ? ' p02-late' : '') + '">po terminie ' + c.overdue + '</span></span></span>';
  }
  function healthCell(r) {
    if (r.__group) return '';
    var w = isActive(r) ? worst(r.health) : null, tone = w ? w.dim.tone : 'muted', text = w ? w.dim.text : quietSentence(r);
    var tip = isActive(r) ? DIMS.filter(function (d) { return r.health[d[0]]; }).map(function (d) { return d[1] + ': ' + r.health[d[0]].text; }).join(' · ') : '';
    return '<span class="p02-health" data-tone="' + tone + '"' + (tip ? ' data-tip="' + esc(tip) + '" data-tip-wide' : '') + '><i aria-label="' + TONE_TEXT[tone] + '"></i><span class="cell-2"><span class="cell-title p02-small">' + esc(text) + '</span>' +
      (w && w.second ? '<span class="cell-sub">' + esc(w.second.text) + '</span>' : '<span class="cell-sub">' + (w ? DIMS.filter(function (d) { return d[0] === w.key; })[0][1] : r.status === 'archived' ? esc(r.archived.why) : r.life === 'ended' ? esc(r.ended.why) : TONE_TEXT[tone]) + '</span>') + '</span></span>';
  }
  function nextCell(r) {
    if (r.__group) return '';
    if (!r.next || !isActive(r)) return '<span class="pj-muted">-</span>';
    var parts = r.next.split(' · ');
    return '<span class="cell-2"><span class="cell-title p02-small">' + esc(parts[0]) + '</span><span class="cell-sub">' + esc(parts.slice(1).join(' · ')) + '</span></span>';
  }
  function pmCell(r) { return r.__group ? '' : PJ.avatar(r.pm, { size: 'sm' }); }

  var columns = [
    { key: 'name', label: 'Projekt', flex: 220, ideal: 290, grow: 2, priority: 1, sort: function (r) { return gkey(r, r.treeKey || r.name || ''); }, render: nameCell },
    { key: 'client', label: 'Klient', width: 140, priority: 4, sort: function (r) { return gkey(r, r.client ? companyOf(r.client).short : '~'); }, render: clientCell },
    { key: 'tasks', label: 'Zadania', width: 134, priority: 2, sort: function (r) { return gkey(r, r.__group ? '' : pad(99999 - countsOf(r).open)); }, render: tasksCell },
    { key: 'modules', label: 'Moduły', width: 136, priority: 5, sort: function (r) { return gkey(r, pad(r.modules ? 99 - r.modules.length : 0)); }, render: function (r) { return r.__group ? '' : moduleIcons(r); } },
    { key: 'health', label: 'Zdrowie', flex: 200, ideal: 240, grow: 2, priority: 1, sort: function (r) { return gkey(r, r.__group ? '' : String(TONE_ORDER[toneOf(r)])); }, render: healthCell },
    { key: 'next', label: 'Następny kamień milowy', width: 170, priority: 3, sort: function (r) { return gkey(r, r.next || '~'); }, render: nextCell },
    { key: 'pm', label: 'PM', width: 56, align: 'center', priority: 3, sort: function (r) { return gkey(r, r.__group ? '' : (D.person(r.pm) || {}).name || ''); }, render: pmCell },
    { key: 'more', label: '', width: 40, priority: 1, sort: false, render: function (r) { return r.__group ? '' : '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="projekt" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];

  // ----- filter: state segment, chips, collapsed groups and closed subtrees -----
  var values = {};
  function inStatus(r) { return status === 'all' || stateOf(r) === status; }
  function matches(r) {
    if (!inStatus(r)) return false;
    if (values.funkcja && myFns(r.id).indexOf(values.funkcja) < 0) return false;
    if (values.zdrowie && toneOf(r) !== values.zdrowie && !(values.zdrowie === 'ok' && toneOf(r) === 'muted')) return false;
    if (values.typ && r.type !== values.typ) return false;
    if (values.pm && r.pm !== values.pm) return false;
    if (values.ulubione && !r.fav) return false;
    return true;
  }
  function hiddenByTree(r) { var p = parentOf(r); while (p) { if (treeClosed[p.id] && matches(p)) return true; p = parentOf(p); } return false; }
  function visibleKids(g) { return g.kids.filter(matches).length; }
  function rowFilter(r) {
    if (r.__group) return visibleKids(r) > 0;
    if (!matches(r) || hiddenByTree(r)) return false;
    return !(r.__gid && collapsed[r.__gid] && grouping !== 'brak');
  }

  function foot(view, all) {
    var rows = projects.filter(inStatus), shown = view.filter(function (r) { return !r.__group; }).length, c = { bad: 0, warn: 0 }, open = 0, late = 0;
    rows.forEach(function (r) { var t = isActive(r) ? toneOf(r) : 'muted'; if (c[t] !== undefined) c[t]++; if (!parentOf(r)) { var k = countsOf(r); open += k.open; late += k.overdue; } });
    return (shown !== rows.length ? '<span>Pokazano <b>' + shown + '</b> z ' + rows.length + '</span><span class="pj-sep-dot"></span>' : '') +
      '<span><b>' + rows.length + '</b> ' + PJ.plural(rows.length, 'projekt', 'projekty', 'projektów') + '</span><span class="pj-sep-dot"></span>' +
      '<span class="p02-foot-dot" data-tone="bad"><i></i>' + c.bad + ' z problemem</span><span class="pj-sep-dot"></span><span class="p02-foot-dot" data-tone="warn"><i></i>' + c.warn + ' wymaga uwagi</span>' +
      '<span class="pj-sep-dot"></span><span>zadań i zgłoszeń otwartych: <b>' + open + '</b>' + (late ? ', po terminie <b class="p02-late">' + late + '</b>' : '') + '</span>';
  }

  ctrl = PJ.table(body, {
    name: 'projekty', label: 'Projekty organizacji', rows: buildRows(), columns: columns, foot: foot,
    search: function (r) { return r.__group ? r.kids.map(searchText).join(' ') : searchText(r); },
    rowClass: function (r) { return r.__group ? 'is-group' : isActive(r) ? '' : 'is-dim'; },
    onOpen: function (r) { if (r.__group) toggleGroup(r); else showProject(r); },
    onEnter: function (r) { if (r.__group) toggleGroup(r); else openProject(r); },
    empty: function () { return '<div class="pj-empty">' + icon('folder') + '<b>Żaden projekt nie pasuje</b><span>Zmień stan, filtry albo wyszukiwanie.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p02="clear">Wyczyść filtry</button></div></div>'; }
  });
  ctrl.refresh();
  function searchText(r) { var c = r.client ? companyOf(r.client) : null, p = parentOf(r); return r.name + ' ' + (r.key || '') + ' ' + (c ? c.name + ' ' + c.short : '') + ' ' + D.types[r.type].label + ' ' + (D.person(r.pm) || {}).name + (p ? ' ' + p.name : ''); }
  function toggleGroup(g) { collapsed[g.gid] = !collapsed[g.gid]; PJ.ui.set('collapsed', collapsed); ctrl.setFilter(rowFilter); }
  function rebuild() { ctrl.setRows(buildRows()); ctrl.setFilter(rowFilter); markStatus(); }

  // ----- state segment with counts -----
  var seg = doc.querySelector('[data-p02="status"]');
  function markStatus() {
    var n = { active: 0, archived: 0, ended: 0, all: projects.length };
    projects.forEach(function (r) { n[stateOf(r)]++; });
    seg.innerHTML = STATUS.map(function (s) {
      return '<button type="button" data-status="' + s[0] + '" class="' + (s[0] === status ? 'active' : '') + '" aria-pressed="' + (s[0] === status) + '">' + s[1] + '<span class="p02-seg-n">' + n[s[0]] + '</span></button>';
    }).join('');
    // the same filter as one chip where the work area is narrow (panel of context open, 1440 and 1280)
    var cur = STATUS.filter(function (s) { return s[0] === status; })[0];
    statusChip.innerHTML = icon('filter') + '<span class="p02-sc-l">Stan:</span><b>' + cur[1] + '</b><span class="p02-seg-n">' + n[status] + '</span>' + icon('chevron-d');
    statusChip.counts = n;
  }
  var statusChip = doc.querySelector('[data-p02="status-chip"]');
  function setStatus(v) { status = v; PJ.ui.set('status', status); buildChips(); rebuild(); }
  statusChip.addEventListener('click', function () {
    PJ.menu(statusChip, [{ header: 'Stan projektów' }].concat(STATUS.map(function (s) { return { label: s[1], checked: s[0] === status, end: String(statusChip.counts[s[0]]), run: function () { setStatus(s[0]); } }; })));
  });
  seg.addEventListener('click', function (e) {
    var b = e.target.closest('[data-status]');
    if (!b) return;
    setStatus(b.getAttribute('data-status'));
  });

  // ----- filter chips: my function pinned, the rest under "+ Filtr" -----
  var chipsHost = doc.querySelector('[data-p02="chips"]');
  function buildChips() {
    var fresh = chipsHost.cloneNode(false);
    chipsHost.replaceWith(fresh);
    chipsHost = fresh;
    var pool = projects.filter(inStatus), cnt = function (fn) { return pool.filter(fn).length; };
    var mine = {};
    pool.forEach(function (r) { myFns(r.id).forEach(function (f) { mine[f] = (mine[f] || 0) + 1; }); });
    var chips = PJ.filterChips(chipsHost, {
      name: 'projekty',
      defs: [
        { key: 'funkcja', label: 'Moja funkcja', icon: 'user', pinned: true, options: FUNCTIONS.filter(function (f) { return mine[f]; }).map(function (f) { return { v: f, label: f, count: mine[f] }; }) },
        { key: 'zdrowie', label: 'Zdrowie', icon: 'activity', options: ['bad', 'warn', 'info', 'ok'].map(function (t) { return { v: t, label: TONE_TEXT[t], count: cnt(function (r) { return toneOf(r) === t || (t === 'ok' && toneOf(r) === 'muted'); }) }; }) },
        { key: 'typ', label: 'Szablon', icon: 'layers', options: Object.keys(D.types).map(function (k) { return { v: k, label: D.types[k].label, count: cnt(function (r) { return r.type === k; }) }; }).filter(function (o) { return o.count; }) },
        { key: 'pm', label: 'PM', icon: 'crown', options: D.people.filter(function (p) { return pool.some(function (r) { return r.pm === p.id; }); }).map(function (p) { return { v: p.id, label: p.name, count: cnt(function (r) { return r.pm === p.id; }) }; }) },
        { key: 'ulubione', label: 'Ulubione', icon: 'star', options: [{ v: 'tak', label: 'Tylko ulubione', count: cnt(function (r) { return r.fav; }) }] }
      ],
      onChange: function (v) { values = v; ctrl.setFilter(rowFilter); ctrl.refresh(); }
    });
    values = chips.values();
    ctrl.setFilter(rowFilter);
  }
  markStatus();
  buildChips();

  // =============================================================================
  // Context panel: the project with Przegląd, Podprojekty and Moduły
  // =============================================================================
  function openHref(r) {
    if (!r.src) return null;
    if (r.type === 'dokumenty') return 'p03-dane.html?scene=wiedza';
    return r.id === 'nextapp' ? 'p03-dane.html' : 'p03-dane.html?projekt=' + r.id;
  }
  function settingsHref(r) { return r.src ? (r.id === 'nextapp' ? 'p04-ustawienia.html' : 'p04-ustawienia.html?projekt=' + r.id) : null; }
  function openProject(r) {
    var h = openHref(r);
    if (h) location.href = h;
    else PJ.toast(r.name + ': ' + (r.status === 'archived' ? 'zarchiwizowany, otwiera się tylko do odczytu' : 'zakończony, otwiera się tylko do odczytu') + ' (dane tego projektu są poza zestawem)', { tone: 'info', icon: 'lock' });
  }
  function props(rows) { return '<dl class="pj-props">' + rows.filter(function (x) { return x[1]; }).map(function (x) { return '<dt>' + esc(x[0]) + '</dt><dd>' + x[1] + '</dd>'; }).join('') + '</dl>'; }
  function stateBox(r) {
    if (r.status === 'archived') return '<div class="pj-box p02-statebox"><div class="pj-box-title">' + icon('archive') + 'Zarchiwizowany ' + F.date(r.archived.at) + ' · ' + esc(D.person(r.archived.by).name) + '</div><div class="pj-box-text">' + esc(r.archived.why) + '. Projekt jest tylko do odczytu, dane i historia zostają.</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p02-act="restore" data-ref="' + r.id + '">' + icon('restore') + 'Przywróć z archiwum</button></div></div>';
    if (r.life === 'ended') return '<div class="pj-box p02-statebox"><div class="pj-box-title">' + icon('flag') + 'Zakończony ' + F.date(r.ended.at) + ' · ' + esc(D.person(r.ended.by).name) + '</div><div class="pj-box-text">' + esc(r.ended.why) + '. Zadania i dane zostają, automaty stoją.</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p02-act="life" data-ref="' + r.id + '">' + icon('play') + 'Wznów projekt…</button></div></div>';
    return '';
  }
  function kpis(r) {
    var c = countsOf(r);
    return '<div class="p02-kpis"><div class="p02-kpi"><b>' + c.open + '</b><span>otwartych</span></div><div class="p02-kpi"><b>' + c.mine + '</b><span>moich</span></div><div class="p02-kpi' + (c.overdue ? ' is-bad' : '') + '"><b>' + c.overdue + '</b><span>po terminie</span></div></div>' +
      (descendantsOf(r).length ? '<div class="p02-kpi-note">razem z podprojektami; w samym projekcie ' + c.own.open + ' otwartych</div>' : '');
  }
  function showProject(r, o) {
    var t = D.types[r.type], c = r.client ? companyOf(r.client) : null, tone = isActive(r) ? toneOf(r) : 'muted', par = parentOf(r), kids = childrenOf(r), oh = openHref(r), sh = settingsHref(r);
    PJ.ctx({
      type: t.label, icon: t.icon, key: r.key || '', title: r.name, ref: r.src ? 'project:' + r.id : null,
      sub: (isActive(r) ? PJ.st(tone === 'muted' ? 'muted' : tone, TONE_TEXT[tone]) : stateChip(r, true)) + (c ? '<span>' + esc(c.name) + '</span>' : '<span>' + esc((r.src && r.src.product) || D.org.short) + '</span>'),
      menu: function () { return projectMenu(r); },
      tabs: [
        { id: 'przeglad', label: 'Przegląd', render: function () {
          var dims = isActive(r) ? DIMS.map(function (d) {
            var h = r.health[d[0]];
            return '<div class="p02-dim" data-tone="' + (h ? h.tone : 'none') + '">' + icon(d[2]) + '<span class="cell-2"><span class="p02-dim-label">' + d[1] + '</span><span class="p02-dim-text">' + (h ? esc(h.text) : 'nie dotyczy tego projektu') + '</span></span><i></i></div>';
          }).join('') : '';
          return stateBox(r) + (r.modules.indexOf('zadania') >= 0 || r.modules.indexOf('sla') >= 0 || kids.length ? '<section><div class="pj-sec-title">' + icon('board') + 'Zadania</div>' + kpis(r) + '</section>' : '') +
            (dims ? '<section><div class="pj-sec-title">' + icon('activity') + 'Zdrowie</div><div class="p02-dims">' + dims + '</div></section>' : '') +
            props([['Szablon', esc(t.label)], ['Klient', c ? coLink(c, c.name) : ''], ['Umowa', r.contract ? esc(r.contract + ' · ' + D.plans[D.contract(r.contract).plan].name) : ''],
              ['Rodzic', par ? '<button class="pj-link" type="button" data-p02-act="show" data-ref="' + par.id + '">' + esc(par.name) + '</button>' : ''], ['PM', PJ.who(r.pm)], ['Moja funkcja', esc(myFns(r.id).join(', ') || 'nie jestem członkiem')],
              ['Repozytorium', r.src && r.src.repo ? '<span class="pj-key">' + esc(r.src.repo.url) + '</span>' : ''], ['Następne', isActive(r) ? esc(r.next || '') : ''], ['Opis', esc(r.about || (r.src && r.src.about) || '')]]) +
            '<div class="pj-actions">' + (oh ? '<a class="btn btn-sm" href="' + oh + '" data-same-tab>' + icon('arrow-r') + 'Otwórz projekt</a>' : '') + (sh ? '<a class="btn btn-sm" href="' + sh + '" data-same-tab>' + icon('settings') + 'Ustawienia</a>' : '') + '</div>';
        } },
        { id: 'podprojekty', label: 'Podprojekty', n: kids.length, render: function () {
          var list = kids.map(function (k) {
            var kc = countsOf(k);
            return '<div class="p02-kid"><span class="cell-ico" data-ptype="' + k.type + '">' + icon(D.types[k.type].icon) + '</span><button class="cell-2 p02-kid-main" type="button" data-p02-act="show" data-ref="' + k.id + '"><span class="cell-title">' + esc(k.name) + '</span><span class="cell-sub">' + (k.key ? '<span class="pj-key">' + k.key + '</span> · ' : '') + esc(D.types[k.type].label) + ' · ' + kc.open + ' otwartych' + (kc.overdue ? ', ' + kc.overdue + ' po terminie' : '') + '</span></button>' + stateChip(k, true) +
              '<button class="pj-icon-btn is-sm" type="button" data-menu="projekt" data-ref="' + k.id + '" aria-label="Więcej: ' + esc(k.name) + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
          }).join('');
          return (list ? '<div class="p02-kids">' + list + '</div>' : '<div class="pj-empty p02-kids-empty">' + icon('git-branch') + '<b>Bez podprojektów</b><span>' + (r.type === 'klient' ? 'Wdrożenie i Utrzymanie klienta to podprojekty tego projektu.' : 'Podprojekt dziedziczy moduły i członków rodzica; możesz je nadpisać.') + '</span></div>') +
            (isActive(r) ? '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p02-act="child" data-ref="' + r.id + '">' + icon('plus') + 'Dodaj podprojekt</button></div>' : '');
        } },
        { id: 'moduly', label: 'Moduły', n: r.modules.length, render: function () {
          var groups = {};
          D.modules.forEach(function (m) { (groups[m.group] = groups[m.group] || []).push(m); });
          return Object.keys(groups).map(function (g) {
            return '<section><div class="pj-sec-title">' + esc(g) + '</div>' + groups[g].map(function (m) {
              var on = r.modules.indexOf(m.id) >= 0;
              return '<div class="p02-modrow' + (on ? '' : ' is-off') + '">' + icon(m.icon) + '<span>' + esc(m.label) + (m.app ? ' <span class="pj-muted">· ' + esc(m.app) + '</span>' : '') + '</span>' + (on ? PJ.st('ok', 'włączony') : PJ.st('muted', 'wyłączony')) + '</div>';
            }).join('') + '</section>';
          }).join('') + (sh ? '<div class="pj-actions"><a class="btn btn-sm" href="' + sh + '" data-same-tab>' + icon('settings') + 'Zmień moduły w ustawieniach</a></div>' : '');
        } }
      ].concat(PJ.projectSales(r.id) ? [{ id: 'sprzedaz', label: 'Ze sprzedaży', render: function () { return PJ.projectSales(r.id); } }] : [])
    }, o);
  }

  // =============================================================================
  // Project menu (row, panel, subproject list)
  // =============================================================================
  function deleteHref(r) { return r.id === 'nextapp' ? 'p28-kosz.html?scene=blokada' : 'p28-kosz.html?scene=usun-projekt&projekt=' + r.id; }
  function projectMenu(r) {
    var active = isActive(r), oh = openHref(r), sh = settingsHref(r);
    return [{ header: r.name }].concat(
      oh ? [{ label: 'Otwórz projekt', icon: 'arrow-r', href: oh }] : [{ label: 'Otwórz (tylko do odczytu)', icon: 'eye', run: function () { openProject(r); } }],
      sh ? [{ label: 'Ustawienia projektu', icon: 'settings', href: sh }] : [],
      [{ sep: true }],
      [{ label: 'Dodaj podprojekt…', icon: 'plus', disabled: active ? undefined : 'Projekt ' + (r.status === 'archived' ? 'zarchiwizowany' : 'zakończony') + ': najpierw ' + (r.status === 'archived' ? 'przywróć' : 'wznów'), run: function () { newProject({ parent: r.id }); } },
        { label: 'Przenieś pod innego rodzica…', icon: 'move', disabled: active ? undefined : 'Przenosić można tylko aktywne projekty', run: function () { moveWindow(r); } },
        r.status === 'archived' ? null : { label: r.life === 'ended' ? 'Wznów projekt…' : 'Zakończ projekt…', icon: r.life === 'ended' ? 'play' : 'flag', run: function () { lifecycleWindow(r); } }].filter(Boolean),
      [{ sep: true },
        { label: r.fav ? 'Usuń z ulubionych' : 'Dodaj do ulubionych', icon: 'star', run: function () { setFav(r, !r.fav); } },
        { label: 'Zmień PM', icon: 'crown', disabled: active ? undefined : 'Projekt tylko do odczytu', items: [{ header: 'PM projektu' }].concat(D.people.filter(function (p) { return p.id !== r.pm && p.id !== 'mk'; }).map(function (p) {
          return { label: p.name, html: PJ.avatar(p.id, { size: 'sm' }), end: p.fn, run: function () { var was = r.pm; r.pm = p.id; refreshRow(r); PJ.toast('PM projektu ' + r.name + ': ' + p.name, { undo: function () { r.pm = was; refreshRow(r); } }); } };
        })) },
        { label: 'Eksportuj archiwum…', icon: 'download', run: function () { if (sh) location.href = sh + (sh.indexOf('?') > 0 ? '&' : '?') + 'scene=eksport'; else PJ.toast('Eksport zarchiwizowanego projektu: archiwum powstaje z kopii tylko do odczytu', { tone: 'info', icon: 'download' }); } },
        { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/' + r.id, 'Link do projektu skopiowany'); } },
        { sep: true },
        r.status === 'archived' ? { label: 'Przywróć z archiwum', icon: 'restore', run: function () { restore(r); } } : { label: 'Archiwizuj…', icon: 'archive', run: function () { archiveWindow(r); } },
        { label: 'Usuń trwale…', icon: 'trash', danger: true, href: deleteHref(r) }]);
  }
  PJ.registerMenu('projekt', function (anchor, id) { var r = byId(id); return r ? projectMenu(r) : []; });
  function refreshRow(r) { ctrl.update(r.id); if (ctrl.active() === r.id) showProject(r, { open: false }); }
  function refreshAll(r) { rebuild(); buildChips(); if (r && ctrl.active() === r.id) showProject(r, { open: false }); }
  function setFav(r, on) { r.fav = on; refreshRow(r); PJ.toast(on ? 'Dodano do ulubionych: ' + r.name : 'Usunięto z ulubionych: ' + r.name, { icon: 'star', undo: function () { r.fav = !on; refreshRow(r); } }); }

  // =============================================================================
  // Archive (PJ.impactWindow) and restore
  // =============================================================================
  function archiveWindow(r) {
    var kids = descendantsOf(r).filter(isActive), c = countsOf(r), blocks = [];
    var cases = r.src ? D.psirt.filter(function (x) { return (x.products || []).indexOf(r.id) >= 0; }) : [];
    if (cases.length) blocks.push('Otwarta sprawa PSIRT ' + cases.map(function (x) { return x.key; }).join(', ') + ': CRA wymaga obsługi podatności przez cały okres wsparcia produktu.');
    var tickets = [r].concat(kids).reduce(function (a, x) { return a.concat(x.type === 'utrzymanie' && x.src ? D.ticketsOf(x.id) : []); }, []);
    if (tickets.length) blocks.push(tickets.length + ' ' + PJ.plural(tickets.length, 'otwarte zgłoszenie', 'otwarte zgłoszenia', 'otwartych zgłoszeń') + ' pod SLA (' + tickets.slice(0, 4).map(function (t) { return t.key; }).join(', ') + (tickets.length > 4 ? '…' : '') + '): zgłoszenia się zamyka, nie archiwizuje razem z projektem.');
    var scopeHtml = kids.length ? '<section class="p02-scope"><div class="pj-sec-title">' + icon('git-branch') + 'Zakres</div><div class="segmented" data-p02w="scope"><button type="button" class="active" data-scope="node">Sam projekt</button><button type="button" data-scope="tree">Z podprojektami (' + kids.length + ')</button></div>' +
      '<ul class="p02-scope-list" data-p02w="nodes"><li>' + esc(r.name) + '</li></ul><span class="pj-form-hint" data-p02w="scopehint">Podprojekty zostają aktywne; ich rodzic będzie tylko do odczytu.</span></section>' : '';
    var w = PJ.impactWindow({
      title: 'Archiwizować projekt?', icon: D.types[r.type].icon, windowIcon: 'archive', name: r.name,
      kicker: esc(D.types[r.type].label) + (r.key ? ' · ' + r.key : '') + (c.open ? ' · ' + c.open + ' otwartych zadań' : '') + (r.client ? ' · ' + esc(companyOf(r.client).short) : ''),
      goneTitle: 'Zatrzyma się', goneIcon: 'pause',
      gone: [['edit', 'Edycja: projekt przechodzi w tryb tylko do odczytu', 'zadania, dane i ustawienia można przeglądać, nie zmieniać'],
        ['zap', 'Automaty projektu', 'przetwarzanie danych, harmonogramy, webhooki git i przypomnienia'],
        ['users', 'Powiadomienia członków', 'projekt znika z „Mojej pracy”; zostaje w filtrze Zarchiwizowane']],
      stays: [['database', 'Dane, zadania, rozmowy Chatu i historia', 'bez zmian; wyszukiwanie w Chacie nadal działa'], ['users', 'Członkowie i funkcje', 'wrócą razem z projektem'], ['audit', 'Wpis w dzienniku audytu', 'kto, kiedy i z jakim zakresem']],
      extra: scopeHtml, undo: 'Przywrócenie z filtra „Zarchiwizowane” oddaje projekt w tym samym stanie. Archiwizacja nie usuwa niczego.',
      blocks: blocks, blockTitle: 'Archiwizacja zablokowana', blockTip: 'Najpierw usuń blokady',
      confirm: 'Archiwizuj', confirmIcon: 'archive',
      onConfirm: function (bd) {
        var tree = !!(bd.querySelector('[data-scope="tree"].active'));
        var list = [r].concat(tree ? kids : []), stamp = { at: TODAY, by: meId(), why: 'zarchiwizowany ręcznie' };
        list.forEach(function (x) { x.status = 'archived'; x.archived = stamp; });
        if (status !== 'all' && status !== 'archived' && ctrl.active() === r.id) PJ.ctx(null);
        refreshAll(r);
        PJ.toast('Zarchiwizowano: ' + r.name + (list.length > 1 ? ' i ' + (list.length - 1) + ' ' + PJ.plural(list.length - 1, 'podprojekt', 'podprojekty', 'podprojektów') : '') + '. Tylko do odczytu', { icon: 'archive', undo: function () { list.forEach(function (x) { x.status = 'active'; x.archived = null; }); refreshAll(r); } });
      }
    });
    var segEl = w.el.querySelector('[data-p02w="scope"]');
    if (segEl) segEl.addEventListener('click', function (e) {
      var b = e.target.closest('[data-scope]');
      if (!b) return;
      segEl.querySelectorAll('[data-scope]').forEach(function (x) { x.classList.toggle('active', x === b); });
      var tree = b.getAttribute('data-scope') === 'tree';
      w.el.querySelector('[data-p02w="nodes"]').innerHTML = [r].concat(tree ? kids : []).map(function (x) { return '<li>' + esc(fullName(x)) + '</li>'; }).join('');
      w.el.querySelector('[data-p02w="scopehint"]').textContent = tree ? 'Cały poddrzewo przejdzie w tryb tylko do odczytu.' : 'Podprojekty zostają aktywne; ich rodzic będzie tylko do odczytu.';
    });
    return w;
  }
  function restore(r) {
    var was = r.archived;
    r.status = 'active'; r.archived = null;
    if (status === 'archived' && ctrl.active() === r.id) PJ.ctx(null);
    refreshAll(r);
    PJ.toast('Przywrócono z archiwum: ' + r.name + '. Projekt jest znów aktywny', { icon: 'restore', undo: function () { r.status = 'archived'; r.archived = was; refreshAll(r); } });
  }

  // =============================================================================
  // Move under another parent
  // =============================================================================
  function moveWindow(r) {
    var below = descendantsOf(r).map(function (x) { return x.id; });
    var targets = projects.filter(function (x) { return isActive(x) && x.id !== r.id && below.indexOf(x.id) < 0 && depthOf(x) + 1 + heightOf(r) <= 4; });
    var cur = r.parentId || '';
    var w = PJ.window({
      title: 'Przenieś projekt', icon: 'move',
      body: '<div class="p02-move"><div class="p02-chosen">' + '<span class="cell-ico" data-ptype="' + r.type + '">' + icon(D.types[r.type].icon) + '</span><span class="cell-2"><b>' + esc(r.name) + '</b><span class="cell-sub">obecnie: ' + esc(parentOf(r) ? fullName(parentOf(r)) : 'projekt główny') + '</span></span></div>' +
        '<div class="pj-form"><label for="p02-mv">Nowy rodzic</label><select class="select" id="p02-mv" data-p02w="to"><option value="">Projekt główny (bez rodzica)</option>' + targets.map(function (x) { return '<option value="' + x.id + '"' + (x.id === cur ? ' selected' : '') + '>' + esc(fullName(x)) + '</option>'; }).join('') + '</select></div>' +
        '<div data-p02w="preview"></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p02w="go">' + icon('move') + 'Przenieś</button>',
      onOpen: function (bd) {
        var sel = bd.querySelector('[data-p02w="to"]'), go = bd.querySelector('[data-p02w="go"]');
        function preview() {
          var to = sel.value ? byId(sel.value) : null, same = (sel.value || '') === cur;
          var add = to ? teamOf(to.id).filter(function (m) { return !teamOf(r.id).some(function (x) { return x.id === m.id; }); }) : [];
          bd.querySelector('[data-p02w="preview"]').innerHTML = same ? '<p class="pj-muted">Wybierz innego rodzica.</p>' :
            '<div class="pj-box"><div class="pj-box-title">' + icon('git-branch') + 'Po przeniesieniu</div><ul class="p02-effects">' +
            '<li>Ścieżka: <b>' + esc(to ? fullName(to) + ' › ' + r.name : r.name) + '</b></li>' +
            (to ? '<li>Dostęp dziedziczony dostaną: ' + (add.length ? add.map(function (m) { return esc(D.person(m.id).name); }).join(', ') : 'nikt nowy') + '</li><li>Moduły i typy zadań: z rodzica, jeśli projekt dziedziczy (Ustawienia → Podstawowe → Dziedziczenie)</li>' : '<li>Projekt przestaje dziedziczyć moduły, typy zadań i członków</li>') +
            (to && to.client && to.client !== r.client ? '<li>Klient zmieni się na ' + esc(companyOf(to.client).name) + '</li>' : '') +
            '<li>Klucze zadań się nie zmieniają' + (r.key ? ' (' + r.key + '-…)' : '') + '</li></ul></div>';
          go.setAttribute('aria-disabled', same ? 'true' : 'false');
          if (same) go.setAttribute('data-tip', 'Wybierz innego rodzica'); else go.removeAttribute('data-tip');
        }
        sel.addEventListener('change', preview);
        preview();
        go.addEventListener('click', function () {
          if (go.getAttribute('aria-disabled') === 'true') return;
          var was = { parentId: r.parentId, client: r.client }, to = sel.value ? byId(sel.value) : null;
          w.close();
          r.parentId = to ? to.id : null;
          if (to && to.client) r.client = to.client;
          if (to) treeClosed[to.id] = false;
          refreshAll(r);
          ctrl.activate(r.id, { open: false });
          PJ.toast(r.name + ' → ' + (to ? fullName(to) : 'projekt główny'), { icon: 'move', undo: function () { r.parentId = was.parentId; r.client = was.client; refreshAll(r); } });
        });
      }
    });
    return w;
  }
  function depthOf(r) { var d = 1, p = parentOf(r); while (p) { d++; p = parentOf(p); } return d; }
  function heightOf(r) { var k = childrenOf(r); return k.length ? 1 + Math.max.apply(null, k.map(heightOf)) : 0; }

  // =============================================================================
  // End / resume: blocking tasks, reason, the prefix typed (obecne Projekty: openProjectLifecycleWindow)
  // =============================================================================
  function lifecycleWindow(r) {
    var ended = r.life === 'ended', prefix = r.key || r.name;
    var work = ownWork(r), blockers = ended ? [] : work.tasks.map(function (t) { return { ref: 'task:' + t.key, e: t }; }).concat(work.tickets.map(function (t) { return { ref: 'ticket:' + t.key, e: t }; }));
    var kids = ended ? [] : childrenOf(r).filter(isActive), done = [];
    var exclusive = teamOf(r.id).filter(function (m) { return !projects.some(function (x) { return x.id !== r.id && isActive(x) && teamOf(x.id).some(function (y) { return y.id === m.id; }); }); });
    function blockList() {
      if (!blockers.length) return '<div class="p02-noblock">' + icon('check-circle') + '<span>Brak otwartych zadań. Projekt można zakończyć.</span></div>';
      return '<div class="p02-blocks">' + blockers.map(function (b, i) {
        var info = PJ.entityInfo(b.ref), e = b.e;
        return '<div class="p02-block"><span class="pj-type" data-t="' + (info.t || 'task') + '">' + icon(info.icon || 'check-square') + '</span><span class="cell-2"><span class="cell-title"><button class="pj-link pj-key" type="button" data-open-tab="' + b.ref + '">' + esc(info.key) + '</button> ' + esc(info.title) + '</span><span class="cell-sub">' + esc(info.sub) + (e.due ? ' · termin ' + F.date(e.due) : '') + '</span></span>' +
          (e.who ? PJ.avatar(e.who, { size: 'sm' }) : '<span class="pj-muted p02-nobody">-</span>') +
          '<button class="btn btn-sm btn-ghost" type="button" data-p02l="drop" data-i="' + i + '"' + (b.ref.indexOf('ticket:') === 0 ? ' aria-disabled="true" data-tip="Zgłoszenie pod SLA zamyka koordynator w SLA (powód, odbiór)"' : '') + '>Niekontynuowane…</button>' +
          '<button class="btn btn-sm btn-ghost" type="button" data-p02l="move" data-i="' + i + '"' + (b.ref.indexOf('ticket:') === 0 ? ' aria-disabled="true" data-tip="Zgłoszenie zostaje w projekcie z umową"' : '') + '>Przenieś…</button></div>';
      }).join('') + '</div>';
    }
    var w = PJ.window({
      title: ended ? 'Wznowić projekt?' : 'Zakończyć projekt?', icon: ended ? 'play' : 'flag', size: 'lg',
      body: '<div class="p02-life"><div class="p02-chosen"><span class="cell-ico" data-ptype="' + r.type + '">' + icon(D.types[r.type].icon) + '</span><span class="cell-2"><b>' + esc(fullName(r)) + '</b><span class="cell-sub">' + (r.key ? '<span class="pj-key">' + r.key + '</span> · ' : '') + esc(D.types[r.type].label) + '</span></span></div>' +
        (ended ? '<p class="p02-life-intro">Wznowienie przywraca edycję, automaty i powiadomienia. Członkowie wracają z funkcjami sprzed zakończenia.</p>' :
          '<p class="p02-life-intro">Zakończony projekt jest tylko do odczytu: zadania, dane i historia zostają, automaty i harmonogramy stają. Członkowie bez innych projektów tracą dostęp do Projektów.</p>' +
          '<div class="p02-life-kpis"><div class="p02-kpi' + (blockers.length ? ' is-bad' : '') + '"><b data-p02l="n">' + blockers.length + '</b><span>otwartych zadań</span></div><div class="p02-kpi"><b>' + exclusive.length + '</b><span>' + PJ.plural(exclusive.length, 'osoba straci', 'osoby stracą', 'osób straci') + ' dostęp</span></div><div class="p02-kpi' + (kids.length ? ' is-bad' : '') + '"><b>' + kids.length + '</b><span>aktywnych podprojektów</span></div></div>' +
          (kids.length ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('git-branch') + 'Najpierw zakończ podprojekty</div><div class="pj-box-text">' + kids.map(function (k) { return '<button class="pj-link" type="button" data-p02l="kid" data-ref="' + k.id + '">' + esc(k.name) + '</button>'; }).join(', ') + '</div></div>' : '') +
          '<section><div class="pj-sec-title">' + icon('lock') + 'Blokujące zadania<span class="pj-spacer"></span><span class="pj-muted p02-life-hint">zamknij, oznacz jako niekontynuowane albo przenieś</span></div><div data-p02l="list">' + blockList() + '</div></section>') +
        '<div class="pj-form p02-life-form"><label for="p02-why">Powód</label><textarea class="textarea" id="p02-why" rows="2" data-p02l="why" placeholder="' + (ended ? 'np. klient zamówił rozbudowę' : 'np. odbiór końcowy, przejście do utrzymania') + '"></textarea>' +
        '<label for="p02-pfx">Potwierdzenie</label><span class="p02-confirm"><input class="input mono" id="p02-pfx" data-p02l="pfx" autocomplete="off" spellcheck="false" placeholder="' + esc(prefix) + '"><span class="pj-form-hint">Wpisz prefiks projektu: <b>' + esc(prefix) + '</b></span></span></div></div>',
      foot: '<span class="p02-foot-hint" data-p02l="hint"></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn ' + (ended ? 'btn-primary' : 'btn-danger') + '" type="button" data-p02l="go">' + icon(ended ? 'play' : 'flag') + (ended ? 'Wznów projekt' : 'Zakończ projekt') + '</button>',
      onOpen: function (bd) {
        var go = bd.querySelector('[data-p02l="go"]'), why = bd.querySelector('[data-p02l="why"]'), pfx = bd.querySelector('[data-p02l="pfx"]'), hint = bd.querySelector('[data-p02l="hint"]');
        function check() {
          var reason = !blockers.length && !kids.length ? (!why.value.trim() ? 'Wpisz powód' : pfx.value.trim() !== prefix ? 'Wpisz prefiks ' + prefix : '') : blockers.length ? 'Najpierw zamknij ' + blockers.length + ' ' + PJ.plural(blockers.length, 'zadanie', 'zadania', 'zadań') : 'Najpierw zakończ podprojekty';
          go.setAttribute('aria-disabled', reason ? 'true' : 'false');
          if (reason) go.setAttribute('data-tip', reason); else go.removeAttribute('data-tip');
          hint.textContent = reason;
          pfx.classList.toggle('is-ok', pfx.value.trim() === prefix);
        }
        function redraw() { var l = bd.querySelector('[data-p02l="list"]'); if (l) l.innerHTML = blockList(); var n = bd.querySelector('[data-p02l="n"]'); if (n) { n.textContent = blockers.length; n.parentNode.classList.toggle('is-bad', !!blockers.length); } check(); }
        function take(i, text) {
          var b = blockers.splice(i, 1)[0];
          done.push(b);
          redraw();
          PJ.toast(text, { undo: function () { blockers.splice(i, 0, b); done.splice(done.indexOf(b), 1); if (bd.isConnected) redraw(); } });
        }
        bd.addEventListener('input', check);
        bd.addEventListener('click', function (e) {
          var k = e.target.closest('[data-p02l="kid"]');
          if (k) { w.close(); var kr = byId(k.getAttribute('data-ref')); ctrl.activate(kr.id, { open: false }); showProject(kr); return; }
          var b = e.target.closest('[data-p02l="drop"], [data-p02l="move"]');
          if (!b || b.getAttribute('aria-disabled') === 'true') return;
          var i = +b.getAttribute('data-i'), it = blockers[i], key = it.e.key;
          if (b.getAttribute('data-p02l') === 'drop') {
            var pw = PJ.window({ title: 'Niekontynuowane: ' + key, icon: 'x-circle', size: 'sm',
              body: '<div class="pj-form"><label for="p02-nk">Powód</label><textarea class="textarea" id="p02-nk" rows="3" data-f="r" autofocus placeholder="Dlaczego zadanie nie będzie kontynuowane?"></textarea><span class="pj-form-hint span">Zadanie zamyka się bez wykonania; powód trafia do historii zadania.</span></div>',
              foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-f="ok">Zapisz</button>',
              onOpen: function (pb) { pb.querySelector('[data-f="ok"]').addEventListener('click', function () { var t = pb.querySelector('[data-f="r"]'); if (!t.value.trim()) { t.focus(); PJ.toast('Wpisz powód', { tone: 'warn' }); return; } pw.close(); take(i, key + ': niekontynuowane (' + t.value.trim() + ')'); }); } });
          } else {
            var dest = projects.filter(function (x) { return isActive(x) && x.id !== r.id && x.modules.indexOf('zadania') >= 0 && x.key; });
            PJ.menu(b, [{ header: 'Przenieś ' + key + ' do projektu' }].concat(dest.map(function (x) {
              return { label: fullName(x), end: x.key, run: function () { take(i, key + ' → projekt ' + x.name + '; stary klucz zostaje aliasem'); } };
            })));
          }
        });
        go.addEventListener('click', function () {
          if (go.getAttribute('aria-disabled') === 'true') return;
          var reason = why.value.trim(), before = { life: r.life, ended: r.ended };
          w.close();
          if (ended) { r.life = 'active'; r.ended = null; } else { r.life = 'ended'; r.ended = { at: TODAY, by: meId(), why: reason }; }
          refreshAll(r);
          PJ.toast(ended ? 'Wznowiono projekt ' + r.name : 'Zakończono projekt ' + r.name + '. Tylko do odczytu', { icon: ended ? 'play' : 'flag', undo: function () { r.life = before.life; r.ended = before.ended; refreshAll(r); } });
        });
        check();
      }
    });
    return w;
  }

  // =============================================================================
  // Import of a project archive: file, upload, preview of the tree, the vectors decision, progress with a log
  // =============================================================================
  // The archive of the scene (one file of the mockup): a knowledge base tree exported from another node of the organisation
  var ARCHIVE = { file: 'normy-dcim.tfproj.zip', bytes: 412000000, exported: '2026-11-28T16:40', from: 'instancja działu DCIM (dcim-lab)', version: 3, type: 'dokumenty', template: 'dokumenty', name: 'Normy i przepisy DCIM',
    modules: ['dane', 'chat', 'dokumentacja'],
    tree: [{ name: 'Normy i przepisy DCIM', prefix: 'NOR', to: 'NOR', priv: false, state: 'aktywny', tasks: 0 }, { name: 'EN 50600 - komentarze', prefix: 'EN', to: 'EN2', priv: true, state: 'zakończony', tasks: 6 }],
    inv: [['database', 'Elementy danych', 38], ['layers', 'Fragmenty', 2140], ['graph', 'Fakty w grafie', 6420], ['message', 'Rozmowy Chatu', 11], ['board', 'Zadania', 6], ['book', 'Dokumenty', 3]],
    vectors: { model: 'bge-m3', dim: 1024, metric: 'cosine', reusable: true, alias: 'rag-embeddings', reindex: 'ok. 1 h 50 min na węźle atlas' } };
  function importWindow(o) {
    o = o || {};
    var st = { step: o.step || 'pick', vectors: 'reuse', busy: false };
    var w = PJ.window({
      title: 'Import archiwum projektu', icon: 'upload', size: 'lg',
      body: '<div data-p02i="body"></div>',
      foot: '<span class="p02-foot-hint" data-p02i="hint"></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Zamknij</button><button class="btn btn-primary" type="button" data-p02i="next"></button>',
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p02i="body"]'), next = bd.querySelector('[data-p02i="next"]'), hint = bd.querySelector('[data-p02i="hint"]');
        function fileCard() { return '<div class="p02-file">' + icon('archive') + '<span class="cell-2"><b>' + esc(ARCHIVE.file) + '</b><span class="cell-sub">' + F.bytes(ARCHIVE.bytes) + ' · wyeksportowano ' + F.dt(ARCHIVE.exported) + ' · ' + esc(ARCHIVE.from) + '</span></span></div>'; }
        function render() {
          next.hidden = false;
          if (st.step === 'pick') {
            host.innerHTML = '<p class="p02-life-intro">Import tworzy nowy projekt (z podprojektami) z archiwum eksportu. Sumy SHA-256 z manifestu są sprawdzane po rozpakowaniu; dowiązania symboliczne i ścieżki spoza archiwum są odrzucane.</p>' +
              '<button class="p02-drop" type="button" data-p02i="pick">' + icon('upload') + '<b>Upuść plik .tfproj.zip albo wybierz z dysku</b><span>Archiwum z „Eksportuj projekt” w ustawieniach projektu</span></button>' + (st.file ? fileCard() : '') + '<div class="pj-progress p02-upbar" data-p02i="up" hidden><i style="--p:0"></i></div>';
            next.innerHTML = icon('search') + 'Analizuj archiwum';
            next.setAttribute('aria-disabled', st.file ? 'false' : 'true');
            if (st.file) next.removeAttribute('data-tip'); else next.setAttribute('data-tip', 'Najpierw wybierz plik');
            hint.textContent = 'Plik wysyła się w kawałkach po 512 KiB.';
          } else if (st.step === 'preview') {
            var v = ARCHIVE.vectors;
            host.innerHTML = fileCard() +
              '<div class="p02-imp-head"><span class="cell-ico" data-ptype="' + ARCHIVE.type + '">' + icon(D.types[ARCHIVE.type].icon) + '</span><span class="cell-2"><b>' + esc(ARCHIVE.name) + '</b><span class="cell-sub">' + esc(D.types[ARCHIVE.type].label) + ' · archiwum w wersji ' + ARCHIVE.version + '</span></span>' +
              '<span class="p02-imp-mods">' + ARCHIVE.modules.map(function (m) { var md = D.modules.filter(function (x) { return x.id === m; })[0]; return '<span class="p02-chip">' + icon(md.icon) + esc(md.label) + '</span>'; }).join('') + '</span></div>' +
              '<section><div class="pj-sec-title">' + icon('git-branch') + 'Drzewo projektów<span class="pj-spacer"></span><span class="pj-muted p02-life-hint">prefiks zajęty dostaje kolejny numer</span></div><table class="pj-matrix p02-imp-tree"><thead><tr><th>Projekt</th><th>Prefiks</th><th>Prywatny</th><th>Stan</th><th>Zadania</th></tr></thead><tbody>' +
              ARCHIVE.tree.map(function (n, i) { return '<tr><td>' + (i ? '<span class="p02-imp-indent">↳ </span>' : '') + esc(n.name) + '</td><td><span class="pj-key">' + n.prefix + '</span>' + (n.to !== n.prefix ? ' → <span class="pj-key">' + n.to + '</span>' : '') + '</td><td>' + (n.priv ? 'tak' : 'nie') + '</td><td>' + esc(n.state) + '</td><td>' + n.tasks + '</td></tr>'; }).join('') + '</tbody></table></section>' +
              '<section><div class="pj-sec-title">' + icon('package') + 'Zawartość</div><div class="p02-inv">' + ARCHIVE.inv.map(function (x) { return '<span class="p02-inv-i">' + icon(x[0]) + '<b>' + F.int(x[2]) + '</b>' + esc(x[1]) + '</span>'; }).join('') + '</div></section>' +
              '<section><div class="pj-sec-title">' + icon('layers') + 'Wektory</div><div class="p02-vec" role="radiogroup" aria-label="Wektory">' +
              '<button class="p02-vopt' + (st.vectors === 'reuse' ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + (st.vectors === 'reuse') + '" data-p02i="v" data-v="reuse"' + (v.reusable ? '' : ' aria-disabled="true" data-tip="Inny model embeddingów: wektorów nie da się użyć"') + '><b>Użyj wektorów z archiwum</b><span>Archiwum: ' + esc(v.model) + ', ' + v.dim + ' wymiarów, ' + esc(v.metric) + '. Alias <span class="pj-key">' + esc(v.alias) + '</span> wskazuje ten sam model, więc import jest od razu gotowy do wyszukiwania.</span></button>' +
              '<button class="p02-vopt' + (st.vectors === 'reindex' ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + (st.vectors === 'reindex') + '" data-p02i="v" data-v="reindex"><b>Przelicz od nowa z plików</b><span>Pełne przetworzenie ' + F.int(ARCHIVE.inv[1][2]) + ' fragmentów: ' + esc(v.reindex) + '. Graf zostaje oznaczony do przeliczenia embeddingów.</span></button></div></section>' +
              '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Po imporcie</div><div class="pj-box-text">Sekrety są wyczyszczone (tokeny git, hasła środowisk): ustaw je ponownie. Środowiska wracają do akceptacji, harmonogramy są wyłączone.</div></div>' +
              '<div class="pj-form p02-imp-form"><label for="p02-in">Nazwa projektu</label><input class="input" id="p02-in" data-p02i="name" value="' + esc(ARCHIVE.name) + '"><span class="pj-form-hint span">Nazwa jest wolna; podprojekty zachowują nazwy z archiwum.</span></div>';
            next.innerHTML = icon('check') + 'Importuj';
            next.setAttribute('aria-disabled', 'false'); next.removeAttribute('data-tip');
            hint.textContent = ARCHIVE.tree.length + ' ' + PJ.plural(ARCHIVE.tree.length, 'projekt', 'projekty', 'projektów') + ' · ' + F.bytes(ARCHIVE.bytes);
          } else if (st.step === 'apply') {
            host.innerHTML = fileCard() + '<div class="p02-phase" data-p02i="phase">Rozpakowanie i sprawdzenie sum</div><div class="pj-progress p02-upbar" data-p02i="bar"><i style="--p:0"></i></div><pre class="p02-log" data-p02i="log"></pre><div data-p02i="done"></div>';
            next.hidden = true;
            hint.textContent = '';
            runApply();
          }
        }
        var PHASES = ['Rozpakowanie i sprawdzenie sum SHA-256 (412 plików)', 'Baza projektu: migracje i przydział prefiksów (EN → EN2, bo EN ma Energetyka Centrum)', 'Pliki danych: 38 elementów', st.vectors === 'reuse' ? 'Wektory: przeniesione bez zmian (bge-m3, 1024)' : 'Wektory: kolejka ponownego przetwarzania', 'Graf TentaGraf: 6 420 faktów', 'Członkowie: Ty jako właściciel; nazwiska z archiwum jako odnośniki'];
        function runApply() {
          var log = bd.querySelector('[data-p02i="log"]'), bar = bd.querySelector('[data-p02i="bar"] i'), phase = bd.querySelector('[data-p02i="phase"]'), k = 0;
          PHASES[3] = st.vectors === 'reuse' ? 'Wektory: przeniesione bez zmian (bge-m3, 1024)' : 'Wektory: kolejka ponownego przetwarzania (' + ARCHIVE.vectors.reindex + ')';
          function step() {
            if (!bd.isConnected) return;
            if (k >= PHASES.length) { finish(); return; }
            log.textContent += F.dt(D.NOW).slice(-5) + '  ' + PHASES[k] + '\n';
            phase.textContent = PHASES[k];
            k++;
            bar.style.setProperty('--p', k / PHASES.length);
            if (reduce) step(); else setTimeout(step, 380);
          }
          step();
        }
        function finish() {
          var name = (st.name || ARCHIVE.name).trim() || ARCHIVE.name;
          bd.querySelector('[data-p02i="phase"]').textContent = 'Gotowe';
          bd.querySelector('[data-p02i="done"]').innerHTML = '<div class="pj-box p02-done">' + icon('check-circle') + '<span>Zaimportowano <b>' + esc(name) + '</b> z podprojektem. ' + (st.vectors === 'reuse' ? 'Wyszukiwanie działa od razu.' : 'Wyszukiwanie ruszy po przetworzeniu.') + '</span><button class="btn btn-sm btn-primary" type="button" data-p02i="show">Pokaż w portfelu</button></div>';
          var r = rowOf({ id: 'import-' + (++seq), name: name, type: ARCHIVE.type, key: ARCHIVE.tree[0].to, pm: meId(), modules: ARCHIVE.modules, about: 'Zaimportowany z ' + ARCHIVE.file }, true);
          var kid = rowOf({ id: 'import-' + (++seq), name: ARCHIVE.tree[1].name, type: ARCHIVE.type, key: ARCHIVE.tree[1].to, pm: meId(), modules: ARCHIVE.modules, parent: r.id, lifecycle: 'ended', ended: { at: '2025-12-12', by: meId(), why: 'zakończony przed eksportem' }, priv: true }, true);
          TEAM[r.id] = [meId()]; TEAM[kid.id] = [meId()];
          projects.push(r, kid);
          refreshAll(r);
          st.created = [r, kid];
          PJ.toast('Zaimportowano ' + name + ' z archiwum', { icon: 'upload', undo: function () { [r, kid].forEach(function (x) { projects.splice(projects.indexOf(x), 1); }); if (ctrl.active() === r.id) PJ.ctx(null); refreshAll(); } });
        }
        host.addEventListener('click', function (e) {
          var t = e.target;
          if (t.closest('[data-p02i="pick"]')) { st.file = true; render(); return; }
          var v = t.closest('[data-p02i="v"]');
          if (v && v.getAttribute('aria-disabled') !== 'true') { st.vectors = v.getAttribute('data-v'); render(); return; }
          if (t.closest('[data-p02i="show"]')) { w.close(); var r = st.created[0]; if (status !== 'all' && status !== 'active') { status = 'active'; PJ.ui.set('status', status); rebuild(); } ctrl.activate(r.id, { open: false }); showProject(r); }
        });
        host.addEventListener('input', function (e) { if (e.target.matches('[data-p02i="name"]')) st.name = e.target.value; });
        next.addEventListener('click', function () {
          if (next.getAttribute('aria-disabled') === 'true') return;
          if (st.step === 'pick') {
            var bar = host.querySelector('[data-p02i="up"]'), k = 0;
            next.setAttribute('aria-disabled', 'true');
            if (bar) bar.hidden = false;
            var tick = function () { if (!bd.isConnected) return; k += 0.25; if (bar) bar.firstChild.style.setProperty('--p', Math.min(1, k)); if (k >= 1) { st.step = 'preview'; render(); } else setTimeout(tick, 140); };
            if (reduce) { st.step = 'preview'; render(); } else tick();
          } else if (st.step === 'preview') {
            if (!(st.name === undefined ? ARCHIVE.name : st.name).trim()) { PJ.toast('Wpisz nazwę projektu', { tone: 'warn' }); return; }
            st.step = 'apply'; render();
          }
        });
        if (st.step === 'preview') st.file = true;
        render();
      }
    });
    return w;
  }

  // =============================================================================
  // "Nowy projekt": every entry point (toolbar, menu "Dodaj podprojekt", palette, scene
  // nowy) opens the wizard P35 with ?rodzic= or ?szablon=; a won deal goes through the handover S02
  // =============================================================================
  var seq = 0;
  // a company of Kontakty opens its card
  function coLink(c, text) { return '<button class="pj-link" type="button" data-peek="company:' + c.id + '" data-entity="company:' + c.id + '">' + esc(text) + '</button>'; }
  function companies() { return D.companies; }
  function companyOf(id) { id = String(id).replace(/^company:/, ''); return companies().filter(function (c) { return c.id === id; })[0] || null; }
  function wizardHref(preset) {
    preset = preset || {};
    var q = [];
    if (preset.parent) q.push('rodzic=' + encodeURIComponent(preset.parent));
    if (preset.template) q.push('szablon=' + encodeURIComponent(preset.template));
    return 'p35-nowy-projekt.html' + (q.length ? '?' + q.join('&') : '');
  }
  function newProject(preset, replace) { var href = wizardHref(preset); if (replace) location.replace(href); else location.href = href; }
  PJ.command('new.project', { title: 'Nowy projekt', icon: 'folder', run: function () { newProject(); } });
  PJ.command('import.project', { title: 'Importuj archiwum projektu', icon: 'upload', run: function () { importWindow(); } });

  // =============================================================================
  // Toolbar and panel events
  // =============================================================================
  doc.addEventListener('click', function (e) {
    var t = e.target;
    if (!t.closest) return;
    var tb = t.closest('[data-p02-tree]');
    if (tb) { var id = tb.getAttribute('data-p02-tree'); treeClosed[id] = !treeClosed[id]; PJ.ui.set('treeClosed', treeClosed); ctrl.setFilter(rowFilter); ctrl.refresh(); return; }
    var a = t.closest('[data-p02-act]');
    if (a) {
      var r = byId(a.getAttribute('data-ref')), what = a.getAttribute('data-p02-act');
      if (!r) return;
      if (what === 'restore') restore(r);
      else if (what === 'life') lifecycleWindow(r);
      else if (what === 'child') newProject({ parent: r.id });
      else if (what === 'show') { if (!inStatus(r)) { status = 'all'; PJ.ui.set('status', status); rebuild(); } ctrl.activate(r.id, { open: false }); showProject(r); }
      return;
    }
    var b = t.closest('[data-p02]');
    if (!b) return;
    var k = b.getAttribute('data-p02');
    if (k === 'cols') ctrl.columnsMenu(b);
    else if (k === 'new') newProject();
    else if (k === 'group') PJ.menu(b, groupItems(b));
    else if (k === 'more') PJ.menu(b, [{ label: 'Grupowanie', icon: 'layers', items: groupItems(doc.querySelector('[data-p02="group"]')) }, { label: 'Kolumny…', icon: 'columns', run: function () { ctrl.columnsMenu(b); } }, { sep: true },
      { label: 'Importuj archiwum projektu…', icon: 'upload', run: function () { importWindow(); } },
    ].concat(PJ.canApp('sprzedaz') ? [{ label: 'Z wygranej szansy…', icon: 'trending-up', href: 's02-przekazanie.html?jako=' + D.me }] : [], [
      { sep: true }, { label: 'Kosz organizacji', icon: 'trash', href: 'p28-kosz.html?scene=kosz' }]));
    else if (k === 'clear') { var all = PJ.ui.get('filters', {}); delete all.projekty; PJ.ui.set('filters', all); status = 'all'; PJ.ui.set('status', status); buildChips(); rebuild(); var s = doc.querySelector('[data-pj-search="projekty"]'); if (s) { s.value = ''; ctrl.setSearch(''); } }
  });
  function groupItems(btn) {
    return [{ header: 'Grupowanie' }].concat(['szablon', 'klient', 'dzial', 'brak'].map(function (g) {
      return { label: GROUP_LABEL[g], checked: grouping === g, run: function () { grouping = g; PJ.ui.set('grouping', g); btn.setAttribute('data-tip', 'Grupowanie: ' + GROUP_LABEL[g]); rebuild(); } };
    }));
  }
  doc.querySelector('[data-p02="group"]').setAttribute('data-tip', 'Grupowanie: ' + GROUP_LABEL[grouping]);
  PJ.on('me', function () { buildChips(); ctrl.refresh(); });

  // =============================================================================
  // Scenes
  // =============================================================================
  function pick(id) { var r = byId(id); ctrl.activate(r.id, { open: false, scroll: true }); showProject(r, { open: PJ.bp() === 'wide' }); return r; }
  // the former scenes of the window "Nowy projekt" lead to the wizard (old links keep working)
  // a link to one project opens its card, also when a filter kept in the browser would hide it
  if (sc.param('projekt') && byId(sc.param('projekt')) && !sc.param('scene')) {
    var asked = byId(sc.param('projekt')); if (!inStatus(asked)) { status = 'all'; PJ.ui.set('status', status); rebuild(); }
    ctrl.activate(asked.id, { open: false, scroll: true }); showProject(asked, { open: true });
  }
  else if (sc.scene === 'nowy') newProject({}, true);
  else if (sc.scene === 'z-szansy') location.replace('s02-przekazanie.html');
  else if (sc.scene === 'przenies') { pick('rd'); moveWindow(byId('rd')); var mv = doc.querySelector('[data-p02w="to"]'); if (mv) { mv.value = 'nextapp'; mv.dispatchEvent(new Event('change')); } }
  else if (sc.scene === 'zakoncz') { pick('wd'); lifecycleWindow(byId('wd')); }
  else if (sc.scene === 'archiwizuj') { pick('przetargi'); archiveWindow(byId('przetargi')); }
  else if (sc.scene === 'archiwum') pick('przetargi-2025');
  else if (sc.scene === 'import') importWindow({ step: 'preview' });
})();
