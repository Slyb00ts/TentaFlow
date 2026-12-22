// ===== File: sales.js - Sprzedaż: who sees which deals, by the organisation structure =====
// One rule for every screen of Sprzedaż (P30, P31, P36): a person sees their own deals, the deals of everybody below
// them in the structure (units they head, with sub-units) and the deals whose team they are on. Every number on those
// screens is counted over that set, so a director's funnel is the sum of the funnels below. The scope picker only
// narrows the set (a unit, one person); it never widens it.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, esc = PJ.esc, icon = PJ.icon;
  var STAGES = [
    { id: 'lead', label: 'Lead', color: 'var(--s-lead)' }, { id: 'kwalifikacja', label: 'Kwalifikacja', color: 'var(--s-kwal)' },
    { id: 'oferta', label: 'Oferta', color: 'var(--s-oferta)' }, { id: 'commit', label: 'Commit', color: 'var(--s-commit)' },
    { id: 'wygrana', label: 'Wygrana', color: 'var(--s-wygrana)' }, { id: 'przegrana', label: 'Przegrana', color: 'var(--s-przegrana)' }
  ];
  var TODAY = D.NOW.slice(0, 10);
  // the mockup signs in a sales director on the screens of Sprzedaż; a scene or ?jako= picks another seat of the structure
  var AS = { 'lejek-zarzad': 'mk', 'lejek-kierownik': 'ib', 'lejek-handlowiec': 'kw' };
  var sc = PJ.scene();
  PJ.setMe((sc.param && sc.param('jako')) || AS[sc.scene] || 'dh');

  function unit(id) { return D.orgUnits.filter(function (u) { return u.id === id; })[0] || null; }
  function childUnits(id) { return D.orgUnits.filter(function (u) { return u.parent === id; }); }
  function direct(id) { var u = unit(id); return u ? (u.head ? [u.head] : []).concat(u.members).filter(function (x, i, a) { return a.indexOf(x) === i; }) : []; }
  function peopleOf(id) { return childUnits(id).reduce(function (a, c) { return a.concat(peopleOf(c.id)); }, direct(id)).filter(function (x, i, a) { return a.indexOf(x) === i; }); }
  function subtree(id) { return childUnits(id).reduce(function (a, c) { return a.concat(subtree(c.id)); }, [id]); }
  // units the person heads, without the ones that sit under another unit they head
  function headed(me) {
    var mine = D.orgUnits.filter(function (u) { return u.head === me; });
    return mine.filter(function (u) { return !mine.some(function (o) { return o !== u && subtree(o.id).indexOf(u.id) >= 0; }); });
  }
  function visiblePeople(me) { return headed(me).reduce(function (a, u) { return a.concat(peopleOf(u.id)); }, [me]).filter(function (x, i, a) { return a.indexOf(x) === i; }); }
  function visible(d) { var me = D.me; return visiblePeople(me).indexOf(d.owner) >= 0 || d.team.some(function (t) { return t[0] === me; }); }
  function homeUnit(person) { return D.orgUnits.filter(function (u) { return u.parent && direct(u.id).indexOf(person) >= 0; }).sort(function (a, b) { return subtree(a.id).length - subtree(b.id).length; })[0] || null; }

  var KEY = 'pj.sales.scope';
  function scope() {
    var s; try { s = JSON.parse(localStorage.getItem(KEY) || 'null'); } catch (e) { s = null; }
    var ok = s && s.me === D.me && (s.k === 'all' || (s.k === 'unit' && headed(D.me).some(function (h) { return subtree(h.id).indexOf(s.id) >= 0; })) || (s.k === 'person' && visiblePeople(D.me).indexOf(s.id) >= 0));
    return ok ? s : { k: 'all', me: D.me };
  }
  function setScope(s) { s.me = D.me; try { localStorage.setItem(KEY, JSON.stringify(s)); } catch (e) { /* private mode: the scope lasts for the page */ } if (api.onChange) api.onChange(); }
  function inScope(d) {
    if (!visible(d)) return false;
    var s = scope();
    return s.k === 'all' || (s.k === 'unit' ? peopleOf(s.id).indexOf(d.owner) >= 0 : d.owner === s.id);
  }
  function rootLabel() { var h = headed(D.me); return !h.length ? 'Moje szanse' : h[0].parent ? h[0].name : 'Cała firma'; }
  function label() { var s = scope(); return s.k === 'unit' ? unit(s.id).name : s.k === 'person' ? (s.id === D.me ? 'Tylko moje' : D.person(s.id).name) : rootLabel(); }
  function count(fn) { return D.deals.filter(visible).filter(fn).length; }
  function pickerHtml() {
    var lead = headed(D.me).length > 0;
    return '<button class="btn btn-sm pj-scope" type="button"' + (lead ? ' data-menu="sales-scope"' : ' data-tip="Widzisz szanse, których jesteś właścicielem albo członkiem zespołu szansy"') + '>' + icon(lead ? 'users' : 'user') +
      '<span>' + esc(label()) + '</span>' + (lead ? icon('chevron-d') : '') + '</button>';
  }
  PJ.registerMenu('sales-scope', function () {
    var items = [{ header: 'Widzisz swoje i wszystko w dół struktury' }, { label: rootLabel(), icon: 'layers', end: String(count(function () { return true; })), run: function () { setScope({ k: 'all' }); } }];
    function pad(n, html) { return '<span style="padding-left:' + n * 14 + 'px">' + html + '</span>'; }
    function walk(u, depth) {
      var ppl = peopleOf(u.id);
      if (!count(function (d) { return ppl.indexOf(d.owner) >= 0; })) return;
      if (depth) items.push({ label: u.name, labelHtml: pad(depth, '<b>' + esc(u.name) + '</b>'), icon: 'users', end: String(count(function (d) { return ppl.indexOf(d.owner) >= 0; })), run: function () { setScope({ k: 'unit', id: u.id }); } });
      direct(u.id).forEach(function (p) {
        var n = count(function (d) { return d.owner === p; });
        if (n) items.push({ label: D.person(p).name, labelHtml: pad(depth + 1, esc(D.person(p).name) + (u.head === p ? ' <span class="pj-muted">kieruje</span>' : '')), icon: 'user', end: String(n), run: function () { setScope({ k: 'person', id: p }); } });
      });
      childUnits(u.id).forEach(function (c) { walk(c, depth + 1); });
    }
    headed(D.me).forEach(function (u) { walk(u, 0); });
    return items;
  });

  function stage(id) { return STAGES.filter(function (s) { return s.id === id; })[0]; }
  function stageIdx(id) { return STAGES.map(function (s) { return s.id; }).indexOf(id); }
  // the furthest stage of the funnel a deal got to: a won deal passed all, a lost one stopped where it was lost
  function reached(d) { return d.stage === 'wygrana' ? 4 : d.stage === 'przegrana' ? stageIdx(d.lostAt || 'lead') : stageIdx(d.stage); }
  function isOpen(d) { return d.stage !== 'wygrana' && d.stage !== 'przegrana'; }
  function age(d) { return Math.max(0, Math.round((new Date(TODAY) - new Date(d.since || TODAY)) / 864e5)); }

  function chip(id) { var s = stage(id); return '<span class="pj-stage" style="--c:' + s.color + '">' + esc(s.label) + '</span>'; }
  // who sees a deal by the structure: its owner, then the head of every unit above the owner, up to the root
  function chain(person) {
    var out = [{ person: person, unit: null }], u = homeUnit(person);
    for (; u; u = unit(u.parent)) if (u.head && !out.some(function (x) { return x.person === u.head; })) out.push({ person: u.head, unit: u });
    return out;
  }

  // ----- Hints: plain rules over what is written on a deal; no mailbox is read, so "contact" means an entry somebody made -----
  var QUIET = 14, OFFER_QUIET = 7, STUCK = 30, DRAFT_OLD = 5;
  function gap(iso) { return Math.round((new Date(TODAY) - new Date(iso.slice(0, 10))) / 864e5); }
  function daysWord(n) { return n + ' ' + PJ.plural(n, 'dzień', 'dni', 'dni'); }
  // the last thing that happened on a deal: a done activity of the deal or of its offers
  function lastContact(d) {
    return D.activities.filter(function (a) {
      return (a.ref === 'deal:' + d.id || d.offers.some(function (o) { return a.ref === 'offer:' + o; })) && a.state !== 'zaplanowana' && a.at <= D.NOW;
    }).sort(function (a, b) { return a.at < b.at ? 1 : -1; })[0] || null;
  }
  // d is a deal (or a working copy of one); o.contact is a newer entry of the screen: {at, title}
  function hints(d, o) {
    o = o || {};
    if (!isOpen(d)) return [];
    var out = [], n = d.next, last = lastContact(d), offer = d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null;
    if (o.contact && (!last || o.contact.at > last.at)) last = o.contact;
    var quiet = gap(last ? last.at : d.since || TODAY), lastTxt = last ? 'ostatni wpis: ' + last.title + ' (' + D.fmt.date(last.at.slice(0, 10)) + ')' : 'od wejścia w etap nie zapisano żadnego kontaktu';
    function add(id, tone, ic, title, why) { out.push({ id: id, tone: tone, icon: ic, title: title, why: why }); }
    if (n && gap(n.due) > 0) add('step-late', 'bad', 'clock', 'Krok po terminie: ' + n.what, 'termin minął ' + daysWord(gap(n.due)) + ' temu (' + D.fmt.date(n.due) + ')');
    if (!n) add('no-step', 'warn', 'calendar', 'Brak następnego kroku', 'szansa bez zaplanowanego ruchu starzeje się w etapie');
    var sent = offer && offer.state === 'wysłana' && gap(offer.date) >= OFFER_QUIET && (!last || last.at.slice(0, 10) <= offer.date);
    if (sent) add('offer-quiet', 'warn', 'file-text', 'Oferta ' + offer.version + ' wysłana ' + daysWord(gap(offer.date)) + ' temu, bez odpowiedzi', 'po wysyłce nie zapisano żadnego kontaktu z klientem');
    else if (quiet >= QUIET) add('quiet', 'warn', 'phone', 'Brak kontaktu od ' + daysWord(quiet), lastTxt);
    if (gap(d.close) > 0) add('close-past', 'bad', 'flag', 'Planowane zamknięcie minęło ' + daysWord(gap(d.close)) + ' temu', 'data ' + D.fmt.date(d.close) + ' zaniża wiarygodność prognozy');
    else if (gap(d.close) > -30 && stageIdx(d.stage) < 2) add('close-early', 'warn', 'flag', 'Zamknięcie za ' + daysWord(-gap(d.close)) + ', a szansa jest na etapie ' + stage(d.stage).label, 'przed zamknięciem potrzebna jest jeszcze oferta z akceptacją budżetu');
    if (offer && (offer.state === 'robocza' || offer.state === 'odrzucona') && gap(offer.date) >= DRAFT_OLD) add('draft-old', 'info', 'edit', 'Oferta ' + offer.version + ' jest wersją roboczą od ' + daysWord(gap(offer.date)), 'klient jeszcze jej nie dostał');
    if (stageIdx(d.stage) >= 2 && !(d.people || []).some(function (p) { return p[1] === 'decydent'; })) add('no-decider', 'info', 'contact', 'Nie wiadomo, kto decyduje u klienta', 'na etapie ' + stage(d.stage).label + ' szansa nie ma osoby z rolą decydenta');
    if (age(d) > STUCK && !o.moved) add('stuck', 'info', 'hourglass', daysWord(age(d)) + ' w etapie ' + stage(d.stage).label, 'ponad ' + STUCK + ' dni bez zmiany etapu');
    var rank = { bad: 0, warn: 1, info: 2 };
    return out.sort(function (a, b) { return rank[a.tone] - rank[b.tone]; });
  }

  var api = { hints: hints, lastContact: lastContact, STAGES: STAGES, chip: chip, chain: chain, TODAY: TODAY, stage: stage, stageIdx: stageIdx, reached: reached, isOpen: isOpen, age: age, unit: unit, childUnits: childUnits, direct: direct, peopleOf: peopleOf,
    headed: headed, homeUnit: homeUnit, visible: visible, inScope: inScope, scope: scope, setScope: setScope, label: label, rootLabel: rootLabel, pickerHtml: pickerHtml, onChange: null,
    deals: function () { return D.deals.filter(inScope); } };
  PJ.sales = api;
})();
