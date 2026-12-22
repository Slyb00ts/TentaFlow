// ===== File: p27.js - P27 Skrzynka: the platform inbox, notifications of every application (Projekty, Kontakty, Sprzedaż, Notatki, Serwisy, System) =====
// Platform screen like P20: "Skrzynka" (bell + unread count) is in the TentaFlow sidebar of every screen (pj.js); here the project panel is replaced by the
// inbox filters (kind, application, archive). Every notification carries an application and object tag; "Otwórz" opens the object
// in a new tab of its application. Channel settings per application and kind (in app, e-mail); SLA and CRA escalations always e-mail.
// The Projekty notifications are PJ_DATA.inbox (their unread flags are the one truth: unread = PJ_DATA.facts.inbox.unread);
// the other applications' notifications are PJ_DATA.platformInbox. ?projekt=<id> opens the inbox filtered to that project
// (project panel → Dla mnie → Skrzynka). Scenes: domyslna | wymaga | kontakty | archiwum | ustawienia.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var me = D.person(D.me);
  function q(k) { return doc.querySelector('[data-p27="' + k + '"]'); }

  // =============================================================================
  // Applications and kinds
  // =============================================================================
  var APPS = {
    projekty: { label: 'Projekty', icon: 'folder' }, kontakty: { label: 'Kontakty', icon: 'users' }, sprzedaz: { label: 'Sprzedaż', icon: 'trending-up' },
    notatki: { label: 'Notatki', icon: 'note' }, serwisy: { label: 'Serwisy', icon: 'services' }, system: { label: 'System', icon: 'settings' }
  };
  var APP_ORDER = ['projekty', 'kontakty', 'sprzedaz', 'notatki', 'serwisy', 'system'];
  var KIND = { mention: 'wzmianka', deadline: 'termin', event: 'zdarzenie' };

  // Projekty notifications of PJ_DATA.inbox: kind, escalation and action from PJ_DATA.inboxKind; the rest is PJ_DATA.platformInbox
  var INBOX_KIND = D.inboxKind;
  var EXTRA = D.platformInbox;
  function projectOfRef(ref) {
    var info = ref && PJ.entityInfo(ref);
    if (!info) return null;
    var e = info.e;
    switch (info.kind) {
      case 'ticket': return e.project;
      case 'mr': return e.project || 'nextapp';
      case 'milestone': return 'wd';
      case 'risk': return e.ref && e.ref.indexOf('project:') === 0 ? e.ref.slice(8) : 'nextapp';
      case 'install': return { energetyka: 'ec', wodociagi: 'wm', szpital: 'sw' }[e.client];
      case 'offer': return D.deal(e.deal).project;
      case 'person': return null;
      default: return 'nextapp';
    }
  }
  var LIST = D.inbox.map(function (n) {
    var k = INBOX_KIND[n.id] || ['event', null, false];
    return { id: n.id, src: n, app: 'projekty', at: n.at, kind: k[0], esc: k[1], action: k[2], icon: n.icon, ref: n.ref, text: n.text };
  }).concat(EXTRA.map(function (x) { x.src = { unread: false }; return x; }));
  LIST.forEach(function (n) {
    n.project = n.app === 'projekty' ? projectOfRef(n.ref) : null;
    var info = n.ref ? PJ.entityInfo(n.ref) : null;
    if (info && !n.obj) n.obj = (info.key || info.title);
    if (info && info.e.conf) n.conf = true;
    n.archived = !!n.archived;
  });
  LIST.sort(function (a, b) { return a.at < b.at ? 1 : a.at > b.at ? -1 : 0; });
  function unread(n) { return !!n.src.unread; }
  function setUnread(n, v) { n.src.unread = v; }
  function unreadCount() { return LIST.filter(function (n) { return unread(n) && !n.archived; }).length; }
  function tagOf(n) { var p = n.project && D.project(n.project); return [APPS[n.app].label, p ? p.name : null, n.obj].filter(Boolean).join(' · '); }

  // =============================================================================
  // Channel settings: in the app and e-mail, per application and kind. Escalations of SLA and CRA always go by e-mail.
  // =============================================================================
  var LOCK_TIP = 'Eskalacje SLA i CRA idą zawsze e-mailem: terminy z umów i z CRA nie mogą zależeć od tego, czy ktoś otworzy aplikację';
  var CHANNELS = [
    ['projekty', 'action', 'Wymaga działania', 1, 1], ['projekty', 'mention', 'Wzmianki', 1, 0], ['projekty', 'sla', 'Eskalacje SLA (zagrożone, przekroczone)', 1, 1, true],
    ['projekty', 'cra', 'Terminy CRA (24 h, 72 h, raport końcowy)', 1, 1, true], ['projekty', 'event', 'Zdarzenia zadań i wydań', 1, 0],
    ['kontakty', 'event', 'Wiadomości od kontaktów', 1, 1], ['kontakty', 'mention', 'Wzmianki', 1, 0],
    ['sprzedaz', 'event', 'Zmiany etapów szans', 1, 0], ['sprzedaz', 'deadline', 'Terminy ofert', 1, 1],
    ['notatki', 'mention', 'Wzmianki', 1, 0], ['notatki', 'event', 'Udostępnienia', 1, 0],
    ['serwisy', 'event', 'Aktualizacje usług i baz', 1, 0], ['serwisy', 'action', 'Brakujące usługi', 1, 1],
    ['system', 'event', 'Integracje', 1, 0], ['system', 'security', 'Bezpieczeństwo konta', 1, 1]
  ];
  var chan = PJ.ui.get('channels', null) || {};
  CHANNELS.forEach(function (c) { var k = c[0] + ':' + c[1]; if (!chan[k]) chan[k] = { app: !!c[3], mail: !!c[4] }; if (c[5]) chan[k].mail = true; });
  var extras = PJ.ui.get('channelExtras', null) || { digest: true, quiet: true };
  function chanKey(n) { return n.app + ':' + (n.esc || (n.kind === 'mention' ? 'mention' : n.action && (n.app === 'projekty' || n.app === 'serwisy') ? 'action' : n.app === 'system' && n.obj === 'Twoje konto' ? 'security' : n.kind === 'deadline' && n.app === 'sprzedaz' ? 'deadline' : 'event')); }
  function mailed(n) { if (n.esc) return true; var c = chan[chanKey(n)]; return !!(c && c.mail); }
  function toggleHtml(key, field, on, locked, label) {
    return '<button class="toggle' + (on ? ' on' : '') + (locked ? ' is-locked' : '') + '" type="button" role="switch" aria-checked="' + on + '" aria-label="' + esc(label) + '"' + (locked ? ' aria-disabled="true" data-tip="' + esc(LOCK_TIP) + '"' : ' data-ch="' + esc(key) + '" data-field="' + field + '"') + '></button>';
  }
  function settingsWindow(focusKey) {
    var body = '<div class="p27-set"><p class="p27-set-intro">Powiadomienie w aplikacji trafia do tej Skrzynki; e-mail idzie na <span class="pj-key">' + esc(me.email) + '</span>. Zmiany zapisują się od razu.</p>' +
      '<table class="pj-matrix p27-set-table"><thead><tr><th>Aplikacja i rodzaj</th><th class="is-c">W aplikacji</th><th class="is-c">E-mail</th></tr></thead><tbody>' +
      APP_ORDER.map(function (a) {
        return '<tr class="p27-set-app"><td colspan="3">' + icon(APPS[a].icon) + esc(APPS[a].label) + '</td></tr>' + CHANNELS.filter(function (c) { return c[0] === a; }).map(function (c) {
          var k = c[0] + ':' + c[1], v = chan[k];
          return '<tr data-row="' + esc(k) + '"' + (k === focusKey ? ' class="is-focus"' : '') + '><td>' + esc(c[2]) + (c[5] ? ' <span class="st conf p27-lockchip">' + icon('lock') + 'zawsze e-mail</span>' : '') + '</td><td class="is-c">' + toggleHtml(k, 'app', v.app, c[5], c[2] + ': w aplikacji') + '</td><td class="is-c">' + toggleHtml(k, 'mail', v.mail, c[5], c[2] + ': e-mail') + '</td></tr>';
        }).join('');
      }).join('') + '</tbody></table>' +
      '<div class="p27-set-extra"><div class="toggle-row">' + '<button class="toggle' + (extras.digest ? ' on' : '') + '" type="button" role="switch" aria-checked="' + extras.digest + '" data-extra="digest" aria-label="Podsumowanie dnia"></button><span><b>Podsumowanie dnia e-mailem o 8:00</b><br><span class="pj-muted">nieprzeczytane z poprzedniego dnia, bez eskalacji (te przychodzą od razu)</span></span></div>' +
      '<div class="toggle-row"><button class="toggle' + (extras.quiet ? ' on' : '') + '" type="button" role="switch" aria-checked="' + extras.quiet + '" data-extra="quiet" aria-label="Cisza nocna"></button><span><b>Cisza nocna 20:00-7:00</b><br><span class="pj-muted">e-maile czekają do rana; eskalacje SLA (plan 24/7) i CRA przychodzą zawsze</span></span></div></div></div>';
    var w = PJ.window({ title: 'Ustawienia kanałów', icon: 'bell', size: 'lg', body: body, foot: '<span class="p27-set-note">' + icon('info', 'icon-sm') + 'Klient nie dostaje powiadomień z TentaFlow; do klienta wychodzą tylko e-maile procedur.</span><button class="btn btn-primary" type="button" data-window-close>Gotowe</button>',
      onOpen: function (bd) {
        bd.addEventListener('click', function (e) {
          var t = e.target.closest('[data-ch]'), x = e.target.closest('[data-extra]');
          if (t) {
            var k = t.getAttribute('data-ch'), f = t.getAttribute('data-field'), was = chan[k][f];
            setChan(k, f, !was, bd);
            var c = CHANNELS.filter(function (r) { return r[0] + ':' + r[1] === k; })[0];
            PJ.toast(APPS[c[0]].label + ' · ' + c[2] + ': ' + (f === 'app' ? 'w aplikacji ' : 'e-mail ') + (was ? 'wyłączony' : 'włączony'), { undo: function () { setChan(k, f, was, bd); } });
          } else if (x) {
            var key = x.getAttribute('data-extra'), before = extras[key];
            setExtra(key, !before, bd);
            PJ.toast((key === 'digest' ? 'Podsumowanie dnia ' : 'Cisza nocna ') + (before ? 'wyłączona' : 'włączona'), { undo: function () { setExtra(key, before, bd); } });
          }
        });
        var f = bd.querySelector('tr.is-focus');
        if (f) f.scrollIntoView({ block: 'center' });
      } });
    return w;
  }
  function setChan(k, f, v, bd) {
    chan[k][f] = v; PJ.ui.set('channels', chan);
    var b = bd && bd.isConnected && bd.querySelector('[data-ch="' + k + '"][data-field="' + f + '"]');
    if (b) { b.classList.toggle('on', v); b.setAttribute('aria-checked', String(v)); }
    renderList();
  }
  function setExtra(k, v, bd) {
    extras[k] = v; PJ.ui.set('channelExtras', extras);
    var b = bd && bd.isConnected && bd.querySelector('[data-extra="' + k + '"]');
    if (b) { b.classList.toggle('on', v); b.setAttribute('aria-checked', String(v)); }
  }

  // =============================================================================
  // Left column: filters instead of the project panel
  // =============================================================================
  var FILTERS = [
    { id: 'all', label: 'Wszystkie', icon: 'inbox', fn: function () { return true; } },
    { id: 'action', label: 'Wymaga działania', icon: 'zap', fn: function (n) { return n.action; } },
    { id: 'mention', label: 'Wzmianki', icon: 'at', fn: function (n) { return n.kind === 'mention'; } },
    { id: 'deadline', label: 'Terminy (SLA, CRA)', icon: 'timer', fn: function (n) { return n.kind === 'deadline'; } }
  ];
  APP_ORDER.forEach(function (a) { FILTERS.push({ id: 'app:' + a, label: APPS[a].label, icon: APPS[a].icon, app: true, fn: function (n) { return n.app === a; } }); });
  var SCENE_FILTER = { wymaga: 'action', kontakty: 'app:kontakty', archiwum: 'archive' };
  var current = SCENE_FILTER[sc.scene] || (sc.param('scene') ? 'all' : PJ.ui.get('filter', 'all'));
  function countIn(f) { return LIST.filter(function (n) { return !n.archived && f.fn(n); }); }
  function navBtn(id, label, ic, list) {
    var un = list.filter(unread).length;
    return '<button class="pj-nav-item' + (id === current ? ' active' : '') + '" type="button" data-p27-f="' + id + '"' + (id === current ? ' aria-current="true"' : '') + '>' + icon(ic) + '<span class="pj-nav-label">' + esc(label) + '</span>' +
      (un ? '<span class="pj-nav-count is-alert" data-tip="nieprzeczytane">' + un + '</span>' : '<span class="pj-nav-count">' + list.length + '</span>') + '</button>';
  }
  function renderSide() {
    var side = doc.querySelector('.pj-side');
    if (!side) return;
    Array.prototype.slice.call(side.children).forEach(function (c) { if (!c.classList.contains('pj-resize')) c.remove(); });
    side.insertAdjacentHTML('beforeend', '<header class="pj-side-head p27-side-head"><span class="pj-switch-ico">' + icon('bell') + '</span><span class="cell-2"><span class="pj-switch-name">Skrzynka</span><span class="pj-switch-sub">powiadomienia wszystkich aplikacji</span></span>' +
      '<div class="pj-side-head-acts"><button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń filtry" data-tip="Zwiń filtry" data-kbd="Mod+\\">' + icon('panel-left') + '</button></div></header>' +
      '<div class="pj-side-scroll" data-p27="side"></div>' +
      '<div class="pj-side-foot"><button class="pj-nav-item" type="button" data-p27="settings">' + icon('settings') + '<span class="pj-nav-label">Ustawienia kanałów</span></button></div>');
    renderFilters();
  }
  function renderFilters() {
    var host = q('side');
    if (!host) return;
    host.innerHTML = '<section class="pj-sec" data-open="true"><div class="pj-sec-title p27-sec">Rodzaj</div><div class="pj-sec-body">' + FILTERS.filter(function (f) { return !f.app; }).map(function (f) { return navBtn(f.id, f.label, f.icon, countIn(f)); }).join('') + '</div></section>' +
      '<section class="pj-sec" data-open="true"><div class="pj-sec-title p27-sec">Aplikacja</div><div class="pj-sec-body">' + FILTERS.filter(function (f) { return f.app; }).map(function (f) { return navBtn(f.id, f.label, f.icon, countIn(f)); }).join('') + '</div></section>' +
      '<section class="pj-sec" data-open="true"><div class="pj-sec-body">' + navBtn('archive', 'Archiwum', 'archive', LIST.filter(function (n) { return n.archived; })) + '</div></section>';
  }

  // =============================================================================
  // The list, grouped by day
  // =============================================================================
  var chips = null, filterVals = {}, query = '', activeId = null;
  var WEEKDAY = ['niedziela', 'poniedziałek', 'wtorek', 'środa', 'czwartek', 'piątek', 'sobota'];
  function dayLabel(iso) {
    var d = iso.slice(0, 10), diff = Math.round((D.time.toMin(D.NOW.slice(0, 10)) - D.time.toMin(d)) / 1440);
    if (diff === 0) return 'Dziś';
    if (diff === 1) return 'Wczoraj';
    return WEEKDAY[new Date(D.time.toMin(d) * 60000).getUTCDay()] + ' ' + F.date(d);
  }
  function visible() {
    var f = FILTERS.filter(function (x) { return x.id === current; })[0], qf = PJ.fold(query.trim());
    return LIST.filter(function (n) {
      if (current === 'archive' ? !n.archived : n.archived || !f.fn(n)) return false;
      if (filterVals.projekt && n.project !== filterVals.projekt) return false;
      if (filterVals.stan && (filterVals.stan === 'unread') !== unread(n)) return false;
      return !qf || PJ.fold(n.text + ' ' + tagOf(n)).indexOf(qf) >= 0;
    });
  }
  function rowHtml(n) {
    var un = unread(n), mail = mailed(n), arch = current === 'archive';
    return '<div class="p27-row' + (un ? ' is-unread' : '') + (n.id === activeId ? ' is-active' : '') + '" role="listitem" data-n="' + esc(n.id) + '">' +
      '<div class="p27-hit" role="button" tabindex="0" data-p27-open="' + esc(n.id) + '" aria-label="' + esc((un ? 'Nieprzeczytane: ' : '') + n.text) + '">' +
      '<span class="p27-dot" aria-hidden="true"></span><span class="p27-ico" data-app="' + n.app + '">' + icon(n.icon || APPS[n.app].icon) + '</span>' +
      '<span class="cell-2"><span class="p27-text">' + esc(n.text) + (n.conf ? ' ' + icon('lock', 'icon-sm p27-lock') : '') + '</span>' +
      '<span class="p27-tag"><span class="p27-app" data-app="' + n.app + '">' + esc(APPS[n.app].label) + '</span>' + esc(tagOf(n).replace(APPS[n.app].label, '').replace(/^ · /, '')) + '<span class="pj-sep-dot"></span>' + n.at.slice(11) + '</span></span>' +
      '<span class="p27-meta">' + (n.action ? PJ.st('warn', 'wymaga działania') : '') + (n.esc ? PJ.st('bad', n.esc === 'sla' ? 'eskalacja SLA' : 'termin CRA') : '') +
      (mail ? '<span class="p27-mail" data-tip="' + esc(n.esc ? 'Wysłane też e-mailem (eskalacja zawsze e-mailem)' : 'Wysłane też e-mailem na ' + me.email) + '">' + icon('mail') + '</span>' : '') + '</span></div>' +
      '<span class="p27-acts"><button class="pj-icon-btn is-sm" type="button" data-p27-act="open" data-id="' + esc(n.id) + '" aria-label="Otwórz w aplikacji" data-tip="Otwórz w aplikacji ' + esc(APPS[n.app].label) + ' (nowa karta)">' + icon('external') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-p27-act="read" data-id="' + esc(n.id) + '" aria-label="' + (un ? 'Oznacz jako przeczytane' : 'Oznacz jako nieprzeczytane') + '" data-tip="' + (un ? 'Oznacz jako przeczytane' : 'Oznacz jako nieprzeczytane') + '">' + icon(un ? 'check' : 'circle-dot') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-p27-act="' + (arch ? 'restore' : 'archive') + '" data-id="' + esc(n.id) + '" aria-label="' + (arch ? 'Przywróć do skrzynki' : 'Archiwizuj') + '" data-tip="' + (arch ? 'Przywróć do skrzynki' : 'Archiwizuj') + '">' + icon(arch ? 'restore' : 'archive') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p27-row" data-ref="' + esc(n.id) + '" data-menu-align="end" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></span></div>';
  }
  function renderList() {
    var list = visible(), host = q('list'), html = '', day = null;
    list.forEach(function (n) {
      var d = dayLabel(n.at);
      if (d !== day) { html += '<div class="p27-day" role="presentation">' + esc(d) + '</div>'; day = d; }
      html += rowHtml(n);
    });
    var f = current === 'archive' ? { label: 'Archiwum' } : FILTERS.filter(function (x) { return x.id === current; })[0];
    if (!list.length) html = '<div class="pj-empty">' + icon(current === 'archive' ? 'archive' : 'check-circle') + '<b>' + (current === 'archive' ? 'Archiwum jest puste' : 'Nic tu nie ma') + '</b><span>' + (query || filterVals.projekt || filterVals.stan ? 'Zmień filtry albo wyszukiwanie.' : 'Wszystko z „' + esc(f.label) + '” jest załatwione.') + '</span></div>';
    host.innerHTML = '<div class="p27-inner">' + html + '</div><div class="pj-table-foot p27-foot"><span><b>' + list.length + '</b> ' + PJ.plural(list.length, 'powiadomienie', 'powiadomienia', 'powiadomień') + ' · ' + esc(f.label) + '</span><span class="pj-sep-dot"></span><span>archiwizacja zostawia powiadomienie w Archiwum; nic nie znika samo</span></div>';
    PJ.hydrate(host);
    renderCounts();
  }
  function renderCounts() {
    var n = unreadCount();
    q('meta').innerHTML = n ? '<b>' + n + '</b> ' + PJ.plural(n, 'nieprzeczytane', 'nieprzeczytane', 'nieprzeczytanych') : 'wszystko przeczytane';
    PJ.setInboxCount(n);
    var all = q('read-all');
    if (n) { all.removeAttribute('aria-disabled'); all.removeAttribute('data-tip'); } else { all.setAttribute('aria-disabled', 'true'); all.setAttribute('data-tip', 'Wszystkie powiadomienia są przeczytane'); }
    renderFilters();
  }
  function byId(id) { return LIST.filter(function (n) { return n.id === id; })[0]; }

  // ----- actions -----
  function openTarget(n) {
    if (n.ref) { PJ.openTab({ ref: n.ref }); return; }
    if (n.href) { PJ.openTab({ id: 'n:' + n.id, icon: APPS[n.app].icon, title: n.obj, href: n.href }); return; }
    PJ.toast('Otwieranie w aplikacji ' + APPS[n.app].label + ': ' + n.obj + ' (nowa karta; aplikacja jest poza tym zestawem mockupów)', { tone: 'info', icon: 'external' });
  }
  function markRead(n, v, quiet) {
    var was = unread(n);
    if (was === v) return;
    setUnread(n, v);
    renderList();
    if (activeId === n.id) showCtx(n, false);
    if (!quiet) PJ.toast(v ? 'Oznaczono jako nieprzeczytane' : 'Oznaczono jako przeczytane', { undo: function () { setUnread(n, was); renderList(); } });
  }
  function archive(n, v) {
    n.archived = v;
    if (v && unread(n)) setUnread(n, false);
    if (activeId === n.id) { activeId = null; PJ.ctx(null); }
    renderList();
    PJ.toast(v ? 'Zarchiwizowano: ' + n.text.slice(0, 48) + (n.text.length > 48 ? '…' : '') : 'Przywrócono do skrzynki', { icon: v ? 'archive' : 'restore', undo: function () { n.archived = !v; renderList(); } });
  }
  function readAll() {
    var list = LIST.filter(function (n) { return unread(n) && !n.archived; });
    if (!list.length) return;
    list.forEach(function (n) { setUnread(n, false); });
    renderList();
    PJ.toast('Przeczytane: ' + list.length + ' ' + PJ.plural(list.length, 'powiadomienie', 'powiadomienia', 'powiadomień'), { undo: function () { list.forEach(function (n) { setUnread(n, true); }); renderList(); } });
  }
  PJ.registerMenu('p27-row', function (anchor, id) {
    var n = byId(id);
    if (!n) return [];
    return [{ header: tagOf(n) },
      { label: 'Otwórz w aplikacji ' + APPS[n.app].label, icon: 'external', run: function () { openTarget(n); } },
      { label: unread(n) ? 'Oznacz jako przeczytane' : 'Oznacz jako nieprzeczytane', icon: unread(n) ? 'check' : 'circle-dot', run: function () { markRead(n, !unread(n)); } },
      n.archived ? { label: 'Przywróć do skrzynki', icon: 'restore', run: function () { archive(n, false); } } : { label: 'Archiwizuj', icon: 'archive', run: function () { archive(n, true); } },
      { sep: true },
      { label: 'Ustaw kanały dla: ' + APPS[n.app].label, icon: 'bell', run: function () { settingsWindow(chanKey(n)); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/skrzynka/' + n.id, 'Link do powiadomienia skopiowany'); } }];
  });

  // ----- context panel: the notification, then the tabs of the object (Projekty objects) -----
  function showCtx(n, open) {
    var view = n.ref ? PJ.viewOf(n.ref) : null;
    var delivery = '<span>w aplikacji ' + F.timeOrDt(n.at) + '</span>' + (mailed(n) ? '<span>e-mail ' + esc(me.email) + ' ' + F.timeOrDt(n.at) + (n.esc ? ' (eskalacja: zawsze)' : '') + '</span>' : '<span class="pj-muted">e-mail wyłączony w ustawieniach</span>');
    var why = n.app === 'projekty' ? (n.kind === 'mention' ? 'Ktoś Cię wspomniał.' : n.esc === 'cra' ? 'Jesteś PM produktu z otwartą sprawą PSIRT; terminy CRA dostaje PM i Security.' : n.esc === 'sla' ? 'Jesteś PM projektu z umową SLA; eskalacja SLA idzie do PM i koordynatora zgłoszeń.' : 'Jesteś członkiem projektu ' + ((D.project(n.project) || {}).name || '') + '.')
      : n.app === 'kontakty' ? 'Jesteś opiekunem tego kontaktu.' : n.app === 'sprzedaz' ? 'Obserwujesz tę szansę.' : n.app === 'notatki' ? 'Ktoś Cię wspomniał w notatce, do której masz dostęp.' : n.app === 'serwisy' ? 'Moduł Bezpieczeństwo Twojego projektu korzysta z tej usługi.' : 'Dotyczy Twojego konta lub integracji organizacji.';
    var tab = { id: 'powiadomienie', label: 'Powiadomienie', render: function () {
      return '<div class="p27-ctx-text">' + esc(n.text) + '</div>' +
        '<dl class="pj-props"><dt>Aplikacja</dt><dd><span class="p27-app" data-app="' + n.app + '">' + esc(APPS[n.app].label) + '</span></dd><dt>Obiekt</dt><dd>' + esc(tagOf(n).replace(/^[^·]+· /, '')) + '</dd>' +
        '<dt>Rodzaj</dt><dd>' + esc(KIND[n.kind]) + (n.action ? ' · wymaga działania' : '') + '</dd>' + (n.actor ? '<dt>Od</dt><dd>' + PJ.who(n.actor, { size: 'sm' }) + '</dd>' : '') +
        '<dt>Doręczono</dt><dd class="p27-deliv">' + delivery + '</dd><dt>Dlaczego</dt><dd>' + esc(why) + '</dd></dl>' +
        '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p27-act="open" data-id="' + esc(n.id) + '">' + icon('external') + 'Otwórz w aplikacji ' + esc(APPS[n.app].label) + '</button>' +
        '<button class="btn btn-sm" type="button" data-p27-act="read" data-id="' + esc(n.id) + '">' + icon(unread(n) ? 'check' : 'circle-dot') + (unread(n) ? 'Przeczytane' : 'Nieprzeczytane') + '</button>' +
        '<button class="btn btn-sm" type="button" data-p27-act="' + (n.archived ? 'restore' : 'archive') + '" data-id="' + esc(n.id) + '">' + icon(n.archived ? 'restore' : 'archive') + (n.archived ? 'Przywróć' : 'Archiwizuj') + '</button></div>';
    } };
    PJ.ctx({ type: 'Powiadomienie · ' + APPS[n.app].label, icon: n.icon || APPS[n.app].icon, key: view ? view.key : '', title: view ? view.title : n.obj, conf: n.conf, ref: n.ref || null,
      openTab: n.ref ? null : (n.href ? { id: 'n:' + n.id, icon: APPS[n.app].icon, title: n.obj, href: n.href } : null),
      sub: '<span class="p27-app" data-app="' + n.app + '">' + esc(APPS[n.app].label) + '</span>' + F.timeOrDt(n.at) + (n.esc ? PJ.st('bad', n.esc === 'sla' ? 'eskalacja SLA' : 'termin CRA') : ''),
      menu: function () { return [{ label: 'Otwórz w aplikacji ' + APPS[n.app].label, icon: 'external', run: function () { openTarget(n); } }, { label: 'Ustaw kanały dla: ' + APPS[n.app].label, icon: 'bell', run: function () { settingsWindow(chanKey(n)); } }, { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/skrzynka/' + n.id, 'Link do powiadomienia skopiowany'); } }]; },
      tabs: [tab].concat(view ? view.tabs : []) }, { tab: 'powiadomienie', open: open });
  }
  function select(n) {
    activeId = n.id;
    if (unread(n)) { setUnread(n, false); }
    renderList();
    showCtx(n);
  }

  // ----- events -----
  doc.addEventListener('click', function (e) {
    var t = e.target.closest && e.target.closest('[data-p27-f], [data-p27-act], [data-p27-open], [data-p27="settings"], [data-p27="read-all"]');
    if (!t) return;
    if (t.hasAttribute('data-p27-f')) { current = t.getAttribute('data-p27-f'); PJ.ui.set('filter', current); activeId = null; PJ.ctx(null); renderList(); return; }
    if (t.getAttribute('data-p27') === 'settings') { settingsWindow(); return; }
    if (t.getAttribute('data-p27') === 'read-all') { readAll(); return; }
    if (t.hasAttribute('data-p27-open')) { select(byId(t.getAttribute('data-p27-open'))); return; }
    var n = byId(t.getAttribute('data-id')), act = t.getAttribute('data-p27-act');
    if (!n) return;
    if (act === 'open') { if (unread(n)) markRead(n, false, true); openTarget(n); }
    else if (act === 'read') markRead(n, !unread(n));
    else if (act === 'archive') archive(n, true);
    else if (act === 'restore') archive(n, false);
  });
  q('search').addEventListener('input', function (e) { query = e.target.value; renderList(); });
  PJ.on('ctx', function (v) { if (!v && activeId) { activeId = null; doc.querySelectorAll('.p27-row.is-active').forEach(function (r) { r.classList.remove('is-active'); }); } });

  // chips: project (Projekty notifications) and read state
  var projIds = {};
  LIST.forEach(function (n) { if (n.project) projIds[n.project] = (projIds[n.project] || 0) + 1; });
  var askedProject = sc.param('projekt') && D.project(sc.param('projekt')) ? sc.param('projekt') : null;
  if (askedProject && !projIds[askedProject]) projIds[askedProject] = 0;
  chips = PJ.filterChips(q('chips'), {
    name: 'skrzynka:' + sc.scene + (askedProject ? ':' + askedProject : ''), value: askedProject ? { projekt: askedProject } : undefined,
    defs: [{ key: 'stan', label: 'Stan', icon: 'circle-dot', pinned: true, options: [{ v: 'unread', label: 'Nieprzeczytane' }, { v: 'read', label: 'Przeczytane' }] },
      { key: 'projekt', label: 'Projekt', icon: 'folder', options: D.projects.filter(function (p) { return projIds[p.id] !== undefined; }).map(function (p) { return { v: p.id, label: p.fullName, count: projIds[p.id] }; }) }],
    onChange: function (v) { filterVals = v; renderList(); }
  });
  filterVals = chips.values();

  renderSide();
  renderList();
  // Scenes: domyslna (nothing selected) | wymaga (first item opened) | kontakty (filter Kontakty) | archiwum | ustawienia (window)
  if (sc.scene === 'wymaga') { var first = visible()[0]; if (first) select(first); }
  else if (sc.scene === 'ustawienia') settingsWindow('projekty:sla');
})();
