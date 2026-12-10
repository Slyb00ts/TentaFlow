// ===== File: p19.js - P19 Telefon: three working phone frames (Moja praca PM, ticket EC-121, CRA 72 h notification) =====
// There is no .pj-shell on this page, so pj.js only exposes PJ.D; every frame has its own small controller here: sheets
// from the bottom, toasts inside the frame, screens switched in place. Data and clocks come from PJ_DATA (D.time.clock).
(function () {
  'use strict';
  var D = window.PJ_DATA, F = D.fmt, doc = document;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  function esc(s) { return String(s === undefined || s === null ? '' : s).replace(/[&<>"]/g, function (c) { return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]; }); }
  function icon(n, cls) { return '<svg class="icon' + (cls ? ' ' + cls : '') + '" aria-hidden="true"><use href="#i-' + n + '"/></svg>'; }
  function ring(def, size) {
    var c = D.time.clock(def), dash = c.status === 'met' ? 100 : Math.round(c.v * 100);
    return { c: c, html: '<span class="pj-clock is-' + c.status + (size ? ' p19-ring-' + size : '') + '"><svg viewBox="0 0 36 36" aria-hidden="true"><circle class="tr" cx="18" cy="18" r="14"/><circle class="ar" cx="18" cy="18" r="14" pathLength="100" stroke-dasharray="' + dash + ' 100"/></svg>' + (size ? '' : '<span class="pj-clock-t">' + esc(c.text) + '</span>') + '</span>' };
  }
  function prio(p) { return '<span class="pj-prio" data-p="' + p + '">' + p + '</span>'; }
  function statusBar(dark) { return '<div class="p19-status' + (dark ? ' is-lock' : '') + '"><span>10:30</span><span class="p19-island"></span><span class="p19-sig"><i></i><i></i><i></i><i></i>5G<b class="p19-bat"><i></i></b></span></div>'; }

  // ----- per-frame controller: sheet, toast -----
  function Frame(el) {
    this.el = el;
    this.sheetEl = null;
  }
  Frame.prototype.sheet = function (title, html, onOpen) {
    this.closeSheet(true);
    var host = doc.createElement('div');
    host.className = 'p19-sheet-host';
    host.innerHTML = '<div class="p19-scrim" data-close></div><section class="p19-sheet" role="dialog" aria-label="' + esc(title) + '"><div class="p19-grab"><i></i></div><header class="p19-sheet-head"><b>' + esc(title) + '</b><button class="p19-icon" type="button" data-close aria-label="Zamknij">' + icon('x') + '</button></header><div class="p19-sheet-body">' + html + '</div></section>';
    this.el.appendChild(host);
    this.sheetEl = host;
    var self = this;
    host.addEventListener('click', function (e) { if (e.target.closest('[data-close]')) self.closeSheet(); });
    if (onOpen) onOpen(host);
  };
  Frame.prototype.closeSheet = function (now) {
    var h = this.sheetEl;
    if (!h) return;
    this.sheetEl = null;
    if (now || reduce) { h.remove(); return; }
    h.classList.add('is-out');
    setTimeout(function () { h.remove(); }, 200);
  };
  Frame.prototype.toast = function (text, undo) {
    var old = this.el.querySelector('.p19-toast');
    if (old) old.remove();
    var t = doc.createElement('div');
    t.className = 'p19-toast';
    t.setAttribute('role', 'status');
    t.innerHTML = icon('check-circle') + '<span>' + esc(text) + '</span>' + (undo ? '<button type="button" class="p19-undo">Cofnij</button>' : '');
    this.el.appendChild(t);
    var timer = setTimeout(function () { t.remove(); }, undo ? 7000 : 3600);
    if (undo) t.querySelector('.p19-undo').addEventListener('click', function () { clearTimeout(timer); t.remove(); undo(); });
  };

  // =============================================================================
  // Frame 1: Moja praca (PM, Anna Kowalska)
  // =============================================================================
  function refInfo(ref) {
    var i = ref.indexOf(':'), kind = ref.slice(0, i), e = D.entity(ref);
    if (kind === 'ticket') return { icon: 'briefcase', t: 'client', key: e.key, title: e.title, sub: D.client(e.client).short + ' · ' + e.p, e: e };
    if (kind === 'release') return { icon: 'rocket', key: e.v, title: 'NextApp ' + e.v, sub: 'wydanie ' + e.type, e: e };
    if (kind === 'milestone') return { icon: 'milestone', key: '', title: e.title, sub: 'Realizacja - wdrożenie DCIM · Energetyka', e: e };
    return { icon: 'file', key: '', title: ref, sub: '', e: e };
  }
  function dueText(iso) {
    var days = Math.round((D.time.toMin(iso.slice(0, 10)) - D.time.toMin(D.NOW.slice(0, 10))) / 1440);
    return 'termin ' + F.date(iso) + (days === 0 ? ' · dziś' : days === 1 ? ' · jutro' : ' · za ' + days + ' dni');
  }
  function renderWork(f) {
    var w = D.work.pm, unread = D.facts.inbox.unread;
    f.el.innerHTML = statusBar() + '<header class="p19-bar"><button class="p19-icon" type="button" data-act="menu" aria-label="Menu TentaFlow">' + icon('menu') + '</button><span class="p19-bar-title"><b>Moja praca</b><span>NextApp · PM</span></span>' +
      '<button class="p19-icon" type="button" data-act="search" aria-label="Szukaj">' + icon('search') + '</button><span class="p19-avatar">AK</span></header>' +
      '<main class="p19-scroll"><div class="p19-h"><b>Na dziś</b><span>' + w.today.length + ' pozycji z terminem</span></div>' +
      w.today.map(function (it, i) {
        var info = refInfo(it.ref), foot = it.clock ? ring(info.e.clocks[it.clock]).html : '<span class="p19-due">' + icon('calendar') + dueText(it.due) + '</span>';
        return '<button class="p19-card" type="button" data-i="' + i + '"><span class="p19-card-top"><span class="cell-ico"' + (info.t ? ' data-t="' + info.t + '"' : '') + '>' + icon(info.icon) + '</span>' + (info.key ? '<span class="pj-key">' + esc(info.key) + '</span>' : '') + '<span class="p19-card-sub">' + esc(info.sub) + '</span></span>' +
          '<span class="p19-card-title">' + esc(info.title) + '</span><span class="p19-card-why">' + esc(it.why) + '</span><span class="p19-card-foot">' + foot + '</span></button>';
      }).join('') +
      '<div class="p19-h"><b>Kolejki</b></div><div class="p19-queues">' + w.queues.slice(0, 4).map(function (qd) { return '<button class="p19-queue" type="button" data-q="' + qd.id + '">' + icon(qd.icon) + '<span>' + esc(qd.title) + '</span><b>' + (qd.refs ? qd.refs.length : qd.load.length) + '</b>' + icon('chevron-r') + '</button>'; }).join('') + '</div></main>' +
      '<nav class="p19-tabs" aria-label="Nawigacja"><button type="button" class="is-on" data-tab="praca">' + icon('check-square') + '<span>Moja praca</span></button><button type="button" data-tab="zadania">' + icon('board') + '<span>Zadania</span></button>' +
      '<button type="button" data-tab="skrzynka">' + icon('inbox') + '<span>Skrzynka</span><b class="p19-badge">' + unread + '</b></button><button type="button" data-tab="wiecej">' + icon('more') + '<span>Więcej</span></button></nav>';
  }
  function workSheet(f, it) {
    var info = refInfo(it.ref), e = info.e, body = '<div class="p19-sheet-key">' + (info.key ? '<span class="pj-key">' + esc(info.key) + '</span>' : '') + esc(info.sub) + '</div><h3 class="p19-sheet-title">' + esc(info.title) + '</h3><p class="p19-p">' + esc(it.why) + '.</p>';
    if (e.clocks) body += '<div class="p19-clocks">' + ['reaction', 'workaround', 'resolve'].filter(function (k) { return e.clocks[k] && !e.clocks[k].na; }).map(function (k) { return '<div class="p19-clockrow"><span>' + esc(e.clocks[k].label) + '</span>' + ring(e.clocks[k]).html + '</div>'; }).join('') + '</div>';
    else if (it.due) body += '<div class="p19-clockrow"><span>Termin</span><span class="p19-due">' + icon('calendar') + dueText(it.due) + '</span></div>';
    body += '<div class="p19-sheet-acts"><button class="p19-btn is-primary" type="button" data-sheet="open">' + icon('arrow-r') + 'Otwórz</button><button class="p19-btn" type="button" data-sheet="remind">' + icon('bell') + 'Przypomnij za 1 h</button></div>';
    f.sheet(info.key || 'Szczegóły', body, function (host) {
      host.addEventListener('click', function (ev) {
        var b = ev.target.closest('[data-sheet]');
        if (!b) return;
        f.closeSheet();
        if (b.getAttribute('data-sheet') === 'remind') f.toast('Przypomnienie o ' + (info.key || info.title) + ' o 11:30', function () { f.toast('Przypomnienie usunięte'); });
        else if (it.ref === 'ticket:EC-121') { frames.zgloszenie.el.classList.remove('p19-pulse'); void frames.zgloszenie.el.offsetWidth; frames.zgloszenie.el.classList.add('p19-pulse'); f.toast('EC-121 otwarte obok, w ramce 2'); }
        else f.toast('Otwarto ' + (info.key || info.title) + ' (pełny widok w aplikacji)');
      });
    });
  }
  function bindWork(f) {
    f.el.addEventListener('click', function (e) {
      var t = e.target, n;
      if ((n = t.closest('.p19-card'))) { workSheet(f, D.work.pm.today[+n.getAttribute('data-i')]); return; }
      if ((n = t.closest('[data-q]'))) {
        var qd = D.work.pm.queues.filter(function (x) { return x.id === n.getAttribute('data-q'); })[0];
        f.sheet(qd.title, (qd.refs || []).map(function (r) { var i = refInfoAny(r); return '<div class="p19-li">' + icon(i.icon) + '<span class="cell-2"><span class="cell-title">' + esc(i.title) + '</span><span class="cell-sub">' + esc(i.sub) + '</span></span></div>'; }).join('') ||
          qd.load.map(function (id) { var p = D.person(id); return '<div class="p19-li"><span class="pj-av av-' + p.av + ' is-sm">' + p.initials + '</span><span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub">obciążenie ' + p.load + '%</span></span></div>'; }).join(''));
        return;
      }
      if ((n = t.closest('[data-tab]'))) {
        var tab = n.getAttribute('data-tab');
        f.el.querySelectorAll('[data-tab]').forEach(function (b) { b.classList.toggle('is-on', b === n); });
        if (tab === 'skrzynka') f.sheet('Skrzynka', D.inbox.map(function (x) { return '<div class="p19-li' + (x.unread ? ' is-unread' : '') + '">' + icon(x.icon) + '<span class="cell-2"><span class="cell-title">' + esc(x.text) + '</span><span class="cell-sub">' + F.timeOrDt(x.at) + '</span></span></div>'; }).join(''), function (h) { h.addEventListener('click', function (ev) { if (ev.target.closest('[data-close]')) resetTab(f); }); });
        else if (tab === 'wiecej') f.sheet('Więcej', ['Projekty', 'Umowy i SLA', 'SLA', 'PSIRT', 'Ustawienia'].map(function (x) { return '<button class="p19-li is-btn" type="button" data-more="' + x + '">' + icon('chevron-r') + '<span class="cell-title">' + x + '</span></button>'; }).join(''), function (h) { h.addEventListener('click', function (ev) { var m = ev.target.closest('[data-more]'); if (m) { f.closeSheet(); resetTab(f); f.toast(m.getAttribute('data-more') + ': pełny widok w aplikacji'); } else if (ev.target.closest('[data-close]')) resetTab(f); }); });
        else if (tab === 'zadania') { f.toast('Zadania: ' + D.facts.tasks.open + ' otwartych w NextApp'); }
        else { f.closeSheet(); var sc = f.el.querySelector('.p19-scroll'); if (sc) sc.scrollTop = 0; f.toast('Moja praca odświeżona ' + F.timeOrDt(D.NOW)); }
        return;
      }
      if ((n = t.closest('[data-act]'))) {
        var a = n.getAttribute('data-act');
        if (a === 'menu') f.sheet('TentaFlow', ['Pulpit', 'Serwisy', 'Projekty', 'Notatki', 'Agenci'].map(function (x) { return '<div class="p19-li' + (x === 'Projekty' ? ' is-unread' : '') + '">' + icon(x === 'Projekty' ? 'folder' : 'chevron-r') + '<span class="cell-title">' + x + '</span></div>'; }).join(''));
        else f.sheet('Szukaj', '<label class="p19-search">' + icon('search') + '<input type="text" placeholder="Zadanie po kluczu, klient, projekt" aria-label="Szukaj"></label><div class="p19-hint">Ostatnie: EC-121, NA-231, SEC-2026-014</div>');
      }
    });
  }
  function resetTab(f) { f.el.querySelectorAll('[data-tab]').forEach(function (b) { b.classList.toggle('is-on', b.getAttribute('data-tab') === 'praca'); }); }
  function refInfoAny(ref) {
    var kind = ref.split(':')[0], e = D.entity(ref);
    if (kind === 'ticket' || kind === 'release' || kind === 'milestone') return refInfo(ref);
    if (kind === 'risk') return { icon: 'alert', title: e.title, sub: e.level === 'high' ? 'ryzyko wysokie' : 'ryzyko średnie' };
    if (kind === 'roadmap') return { icon: 'roadmap', title: e.title, sub: Math.round(e.progress * 100) + '% zrobione' };
    if (kind === 'commitment') return { icon: 'flag', title: e.title, sub: D.client(e.client).short + (e.due ? ' · do ' + F.date(e.due) : '') };
    return { icon: 'file', title: ref, sub: '' };
  }

  // =============================================================================
  // Frame 2: ticket EC-121 (P1, Energetyka)
  // =============================================================================
  var t121 = D.ticket('EC-121'), wkMet = null, escalated = false;
  function renderTicket(f) {
    var c = t121.clocks, wk = wkMet ? { label: c.workaround.label, due: c.workaround.due, cal: '24/7', met: { at: wkMet, by: 'pz' } } : c.workaround, big = ring(wk, 'xl'), client = D.client(t121.client), contact = client.contacts[0];
    var proc = D.proc(t121.proc), at = proc.steps.map(function (s) { return s.id; }).indexOf(t121.step);
    f.el.innerHTML = statusBar() + '<header class="p19-bar"><button class="p19-icon" type="button" data-act="back" aria-label="Wstecz">' + icon('arrow-l') + '</button><span class="p19-bar-title"><b>EC-121 ' + prio(t121.p) + '</b><span>' + esc(client.short) + ' · Premium 24/7</span></span>' +
      '<button class="p19-icon" type="button" data-act="more" aria-label="Więcej">' + icon('more') + '</button></header>' +
      '<main class="p19-scroll"><h2 class="p19-title">' + esc(t121.title) + '</h2><div class="p19-meta">zgłoszone ' + F.timeOrDt(t121.reported) + ' · ' + icon('activity', 'icon-sm') + 'monitoring' + (escalated ? ' · <b class="p19-esc">eskalowane do PM</b>' : '') + '</div>' +
      '<section class="p19-bigclock is-' + big.c.status + '">' + big.html + '<div class="p19-bigclock-t"><span>Obejście</span><b>' + esc(big.c.text) + '</b><span>' + (wkMet ? 'czas: 4 h, liczone 24/7' : 'termin ' + F.dt(wk.due) + ' · 24/7 · zużyte ' + Math.round((big.c.used || 0) * 100) + '%') + '</span></div></section>' +
      '<div class="p19-clocks">' + ['reaction', 'resolve'].map(function (k) { return '<div class="p19-clockrow"><span>' + esc(c[k].label) + '</span>' + ring(c[k]).html + '</div>'; }).join('') + '</div>' +
      '<section class="p19-proc"><div class="p19-proc-head">' + icon('workflow') + '<b>' + esc(proc.name) + '</b><span>krok ' + (at + 1) + ' z ' + proc.steps.length + '</span></div><div class="p19-steps">' + proc.steps.map(function (s, i) { return '<i class="' + (i < at ? 'is-done' : i === at ? 'is-cur' : '') + '"></i>'; }).join('') + '</div>' +
      '<div class="p19-proc-foot"><span class="pj-av av-3 is-sm">PZ</span>' + esc(proc.steps[at].label) + ' · Piotr Zieliński</div></section>' +
      '<section class="p19-contact"><span class="cell-2"><span class="cell-title">' + esc(contact.name) + '</span><span class="cell-sub">kontakt ' + esc(contact.role) + ' · ' + esc(contact.email) + '</span></span><button class="p19-icon is-tint" type="button" data-act="call" aria-label="Zadzwoń">' + icon('phone') + '</button><button class="p19-icon is-tint" type="button" data-act="mail" aria-label="E-mail">' + icon('mail') + '</button></section></main>' +
      '<footer class="p19-actions"><button class="p19-btn is-primary" type="button" data-act="workaround"' + (wkMet ? ' aria-disabled="true"' : '') + '>' + icon(wkMet ? 'check' : 'zap') + (wkMet ? 'Obejście dostarczone ' + F.timeOrDt(wkMet) : 'Dostarcz obejście') + '</button>' +
      '<div class="p19-actions-row"><button class="p19-btn" type="button" data-act="update">' + icon('send') + 'Aktualizacja</button><button class="p19-btn" type="button" data-act="escalate">' + icon('arrow-up') + 'Eskaluj</button></div></footer>';
  }
  function bindTicket(f) {
    f.el.addEventListener('click', function (e) {
      var n = e.target.closest('[data-act]');
      if (!n || n.closest('.p19-sheet-host')) return;
      var a = n.getAttribute('data-act');
      if (a === 'back') { f.el.classList.remove('p19-pulse'); void f.el.offsetWidth; f.el.classList.add('p19-pulse'); f.toast('Powrót do listy: Moja praca (ramka 1)'); }
      else if (a === 'more') f.sheet('EC-121', ['Przypisz', 'Zmień priorytet', 'Pauza: czeka na klienta', 'Powiąż z zadaniem'].map(function (x) { return '<button class="p19-li is-btn" type="button" data-more="' + x + '">' + icon('chevron-r') + '<span class="cell-title">' + x + '</span></button>'; }).join(''), function (h) { h.addEventListener('click', function (ev) { var m = ev.target.closest('[data-more]'); if (m) { f.closeSheet(); f.toast(m.getAttribute('data-more') + ': EC-121'); } }); });
      else if (a === 'call') f.sheet('Zadzwoń', '<div class="p19-li">' + icon('phone') + '<span class="cell-2"><span class="cell-title">Tomasz Grabowski</span><span class="cell-sub">Energetyka · kontakt techniczny</span></span></div><div class="p19-sheet-acts"><button class="p19-btn is-primary" type="button" data-s="call">' + icon('phone') + 'Połącz</button><button class="p19-btn" type="button" data-s="note">' + icon('edit') + 'Zanotuj rozmowę</button></div>',
        function (h) { h.addEventListener('click', function (ev) { var s = ev.target.closest('[data-s]'); if (!s) return; f.closeSheet(); f.toast(s.getAttribute('data-s') === 'call' ? 'Połączenie: rozmowa trafi do historii EC-121' : 'Notatka z rozmowy dodana do EC-121'); }); });
      else if (a === 'mail' || a === 'update') f.sheet('Aktualizacja dla klienta', '<textarea class="p19-text" aria-label="Treść aktualizacji">Diagnozujemy brak odczytów EMI z serwerowni B. Obejście (ręczny odczyt z bramy Modbus) dostarczymy do 13:58.</textarea><div class="p19-hint">E-mail do: t.grabowski@energetyka-centrum.pl. Klient nie ma dostępu do TentaFlow.</div><div class="p19-sheet-acts"><button class="p19-btn is-primary" type="button" data-s="send">' + icon('send') + 'Wyślij e-mail</button></div>',
        function (h) { h.addEventListener('click', function (ev) { if (ev.target.closest('[data-s]')) { f.closeSheet(); f.toast('E-mail wysłany do kontaktu technicznego Energetyki', function () { f.toast('Wysyłka wycofana'); }); } }); });
      else if (a === 'escalate') f.sheet('Eskaluj', [['rk', 'Robert Krawczyk', 'koordynator zgłoszeń'], ['ak', 'Anna Kowalska', 'PM'], ['mk', 'Magdalena Kamińska', 'Dyrektor Działu Realizacji']].map(function (p, i) { return '<button class="p19-li is-btn" type="button" data-esc="' + p[0] + '"><span class="pj-av av-' + D.person(p[0]).av + ' is-sm">' + D.person(p[0]).initials + '</span><span class="cell-2"><span class="cell-title">' + p[1] + '</span><span class="cell-sub">' + p[2] + (i === 1 ? ' · następny w łańcuchu' : '') + '</span></span></button>'; }).join('') + '<div class="p19-hint">E-mail eskalacyjny jest obowiązkowy przy SLA.</div>',
        function (h) { h.addEventListener('click', function (ev) { var b = ev.target.closest('[data-esc]'); if (!b) return; f.closeSheet(); escalated = true; renderTicket(f); f.toast('Eskalowano do: ' + D.person(b.getAttribute('data-esc')).name + ' (e-mail i powiadomienie)', function () { escalated = false; renderTicket(f); }); }); });
      else if (a === 'workaround') {
        if (n.getAttribute('aria-disabled') === 'true') { f.toast('Obejście już dostarczone'); return; }
        f.sheet('Dostarcz obejście', '<textarea class="p19-text" aria-label="Opis obejścia">Ręczny odczyt EMI z bramy Modbus serwerowni B co 15 min do czasu naprawy kolektora.</textarea><div class="p19-hint">Zegar obejścia zatrzyma się teraz; klient dostanie e-mail z opisem.</div><div class="p19-sheet-acts"><button class="p19-btn is-primary" type="button" data-s="ok">' + icon('check') + 'Dostarczone</button></div>',
          function (h) { h.addEventListener('click', function (ev) { if (!ev.target.closest('[data-s]')) return; f.closeSheet(); wkMet = D.NOW; renderTicket(f); f.toast('Obejście dostarczone 10:30, zegar zatrzymany', function () { wkMet = null; renderTicket(f); }); }); });
      }
    });
  }

  // =============================================================================
  // Frame 3: lock screen notification, then the PSIRT case (Joanna Mazur, Security)
  // =============================================================================
  var cra = { unlocked: false, remind: null };
  var p14 = D.psirt.filter(function (p) { return p.key === 'SEC-2026-014'; })[0];
  function renderCra(f) {
    if (!cra.unlocked) {
      f.el.classList.add('is-lock');
      f.el.innerHTML = statusBar(true) + '<div class="p19-lock"><div class="p19-lock-time"><span>czwartek, 3 grudnia</span><b>10:30</b></div>' +
        '<div class="p19-notes"><article class="p19-note is-main"><header>' + icon('lock') + '<b>TentaFlow</b><span>teraz</span></header>' +
        '<div class="p19-note-title">Termin w sprawie poufnej</div><div class="p19-note-text">Otwórz, aby zobaczyć.</div>' +
        '<div class="p19-note-acts"><button type="button" data-cra="open">' + icon('unlock') + 'Otwórz sprawę</button><button type="button" data-cra="remind">' + icon('bell') + (cra.remind ? 'Przypomnę o ' + cra.remind : 'Przypomnij za 4 h') + '</button></div></article>' +
        '<article class="p19-note"><header>' + icon('shield') + '<b>TentaFlow</b><span>09:52</span></header><div class="p19-note-text">Decyzja czeka na Ciebie. Otwórz, aby zobaczyć.</div></article></div>' +
        '<div class="p19-lock-foot"><button class="p19-icon is-glass" type="button" data-cra="torch" aria-label="Latarka">' + icon('zap') + '</button><span>Przesuń w górę, aby odblokować</span><button class="p19-icon is-glass" type="button" data-cra="open" aria-label="Odblokuj">' + icon('unlock') + '</button></div></div>';
      return;
    }
    f.el.classList.remove('is-lock');
    var cl = p14.clocks, rep = ring(cl.report, 'xl');
    var fields = [['CVE / EUVD ID', true, p14.cve + ' (zarezerwowany)'], ['Severity and impact', true, 'High, CVSS 8.1'], ['Information on the malicious actor', true, 'aktywnie wykorzystywana (SOC Energetyka)'], ['Corrective or mitigating measures', true, 'reguła WAF udostępniona 02.12 18:30'], ['Member States concerned', false, 'do uzupełnienia: PL i kraje klientów']];
    f.el.innerHTML = statusBar() + '<header class="p19-bar"><button class="p19-icon" type="button" data-cra="lock" aria-label="Zablokuj">' + icon('arrow-l') + '</button><span class="p19-bar-title"><b>' + esc(p14.key) + ' <span class="p19-conf">' + icon('lock', 'icon-sm') + 'poufna</span></b><span>Podatność (PSIRT, CRA) · prowadzi JM</span></span></header>' +
      '<main class="p19-scroll"><h2 class="p19-title">' + esc(p14.title) + '</h2>' +
      '<section class="p19-bigclock is-' + rep.c.status + '">' + rep.html + '<div class="p19-bigclock-t"><span>Zgłoszenie 72 h do ENISA</span><b>' + esc(rep.c.text) + '</b><span>termin ' + F.dt(cl.report.due) + ' · 24/7</span></div></section>' +
      '<ol class="p19-axis"><li class="is-done"><b>Wczesne ostrzeżenie 24 h</b><span>wysłane ' + F.dt(cl.early.met.at) + ' · ' + esc(cl.early.receipt) + '</span></li><li class="is-cur"><b>Zgłoszenie 72 h</b><span>do ' + F.dt(cl.report.due) + '</span></li><li><b>Raport końcowy</b><span>do ' + F.dt(cl.final.due) + ' (14 dni od środka zaradczego)</span></li></ol>' +
      '<section class="p19-fields"><div class="p19-h"><b>Pola do ENISA SRP</b><span>' + fields.filter(function (x) { return x[1]; }).length + ' z ' + fields.length + ' gotowe</span></div>' +
      fields.map(function (x) { return '<div class="p19-field' + (x[1] ? '' : ' is-todo') + '">' + icon(x[1] ? 'check-circle' : 'circle') + '<span class="cell-2"><span class="cell-title" lang="en">' + esc(x[0]) + '</span><span class="cell-sub">' + esc(x[2]) + '</span></span></div>'; }).join('') +
      '<div class="p19-hint">SRP działa tylko po angielsku, bez API, z logowaniem EU Login i MFA: wyślesz zgłoszenie z komputera.</div></section></main>' +
      '<footer class="p19-actions"><button class="p19-btn is-primary" type="button" data-cra="desk">' + icon('monitor') + 'Otwórz na komputerze</button><div class="p19-actions-row"><button class="p19-btn" type="button" data-cra="remind">' + icon('bell') + (cra.remind ? 'Przypomnę o ' + cra.remind : 'Przypomnij za 4 h') + '</button><button class="p19-btn" type="button" data-cra="call">' + icon('phone') + 'CSIRT NASK</button></div></footer>';
  }
  function bindCra(f) {
    f.el.addEventListener('click', function (e) {
      var n = e.target.closest('[data-cra]');
      if (!n || n.closest('.p19-sheet-host')) return;
      var a = n.getAttribute('data-cra');
      if (a === 'open') { cra.unlocked = true; renderCra(f); f.toast('Odblokowano (Face ID)'); }
      else if (a === 'lock') { cra.unlocked = false; renderCra(f); }
      else if (a === 'remind') { var was = cra.remind; cra.remind = cra.remind ? null : '14:30'; renderCra(f); f.toast(cra.remind ? 'Przypomnienie o terminie 72 h o 14:30' : 'Przypomnienie usunięte', function () { cra.remind = was; renderCra(f); }); }
      else if (a === 'torch') { n.classList.toggle('is-on'); f.toast(n.classList.contains('is-on') ? 'Latarka włączona' : 'Latarka wyłączona'); }
      else if (a === 'desk') f.sheet('Na komputerze', '<p class="p19-p">Link do szkicu zgłoszenia trafi do Twojej skrzynki w TentaFlow na komputerze. Pola są gotowe do skopiowania, po jednym.</p><div class="p19-sheet-acts"><button class="p19-btn is-primary" type="button" data-s="send">' + icon('send') + 'Wyślij link</button></div>',
        function (h) { h.addEventListener('click', function (ev) { if (ev.target.closest('[data-s]')) { f.closeSheet(); f.toast('Link wysłany: otwórz Skrzynkę na komputerze'); } }); });
      else if (a === 'call') f.toast('Koordynator: ' + p14.coordinator + ' (kontakt w sprawie)');
    });
  }

  // =============================================================================
  // Boot and scaling
  // =============================================================================
  var frames = {};
  doc.querySelectorAll('.p19-app[data-frame]').forEach(function (el) { frames[el.getAttribute('data-frame')] = new Frame(el); });
  renderWork(frames.praca); bindWork(frames.praca);
  renderTicket(frames.zgloszenie); bindTicket(frames.zgloszenie);
  renderCra(frames.cra); bindCra(frames.cra);
  var stage = doc.querySelector('[data-p19="stage"]'), row = doc.querySelector('[data-p19="row"]');
  function fit() {
    row.style.transform = 'none';
    var w = row.offsetWidth, h = row.offsetHeight, s = Math.min(1, (stage.clientWidth - 24) / w, (stage.clientHeight - 20) / h);
    row.style.transform = 'scale(' + s + ')';
    row.style.marginBottom = (h * (s - 1)) + 'px';
  }
  fit();
  if (window.ResizeObserver) new ResizeObserver(fit).observe(stage); else window.addEventListener('resize', fit);
  doc.addEventListener('click', function (e) { if (e.target.closest && e.target.closest('[data-p19-reset]')) location.reload(); });
})();
