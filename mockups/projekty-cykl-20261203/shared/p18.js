// ===== File: p18.js - P18 Chat projektu: a private conversation with the data of NextApp, answers with footnotes =====
// Behaviour kept from the current Projekty chat (project-studio.js renderChat, chatStatusText, updateChatMetrics,
// lib/chat-metrics.js, groupCitations): the stage of the RAG flow as one status line that stays after the last token while
// the footnotes are checked; streaming with a caret and three dots before the first token; decode speed of THIS conversation
// (current tok/s, average of n, sparkline, TTFT, tooltip); footnotes grouped by data element with the pseudo-source
// "streszczenie elementu"; the answer replaced by the version with corrected footnotes; private conversations (new, rename,
// delete), the 50 latest messages, Stop in place of Send, copy, Enter / Shift+Enter, a counter from 50% and a warning from 90%
// of 24 000 characters. A footnote opens the element in the context panel (Fragmenty, highlighted). Model and flow come from
// the project settings (P04, Dane i wyszukiwanie), never from the chat.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var body = doc.querySelector('[data-p18="body"]'), bar = doc.querySelector('[data-p18="toolbar"]');
  // the project of the panel: NextApp (conversations below) or another project with conversations in PJ_DATA.chats
  var PID = PJ.project().id, items = D.itemsOf(PID);
  var MAX = 24000, HISTORY = 50;
  function pl(n, a, b, c) { return PJ.plural(n, a, b, c); }
  function q(sel, root) { return (root || body).querySelector(sel); }

  // =============================================================================
  // Conversations (private to the signed-in person); text tokens: [n] footnote, {kind:id|label} link
  // A footnote is [itemId, fragment] or [itemId, 'summary'] (the pseudo-source: the summary of a whole element)
  // =============================================================================
  var A2 = 'Obecny import trzyma cały arkusz w pamięci w jednej transakcji: przy limicie 2 GB proces zatrzymuje się po około 100 tys. wierszy [1]. ' +
    'Specyfikacja 2.5 przewiduje paczki po 50 000 wierszy z zapisem postępu po każdej paczce [2], a import 200 tys. wierszy ma trwać mniej niż 6 minut [3]. Zespół przyjął to rozwiązanie na przeglądzie architektury 28.11 [6].\n' +
    'Poprawka jest w {task:NA-231}: w linii 2.5 już scalona, backport do 2.4 czeka na review w {mr:mr-481|MR !481} i trafi do {release:2.4.4} planowanego na 10.12.\n' +
    'Energetyka przyjęła obejście (import w paczkach po 50 tys.) warunkowo do 08.12 [4] i pyta o wcześniejsze wydanie dla linii 2.4 [5]. Termin rozwiązania {ticket:EC-118} mija 08.12 08:50, więc 2.4.4 wypada po terminie; rozważ wydanie poprawki 2.4.3-hotfix.1 tylko dla Energetyki.';
  // what the model wrote before the footnote check: one reference outside the fragments it was given
  var A2_RAW = A2.replace('około 100 tys. wierszy [1].', 'około 100 tys. wierszy [1][7].');
  var A2_CITES = { 1: ['d-arch', 3], 2: ['d-spec', 0], 3: ['d-spec', 1], 4: ['d-meet-ec', 0], 5: ['d-meet-ec', 1], 6: ['d-arch', 'summary'] };
  var A2_FIX = 'Przypisy sprawdzone: usunięto 1 odwołanie spoza źródeł odpowiedzi; tekst zastąpiony wersją zapisaną.';
  var convs = [
    { id: 'c1', title: 'Import OPC i termin dla Energetyki', at: '2026-12-03T10:24', msgs: [
      { id: 'm1', role: 'user', at: '2026-12-03T10:21', text: 'Jakie są wymagania wydajnościowe importu OPC w 2.5?' },
      { id: 'm2', role: 'ai', at: '2026-12-03T10:21', text: 'Specyfikacja 2.5 wymaga, żeby import 200 tys. wierszy kończył się w mniej niż 6 minut na serwerze referencyjnym [1]. Wiersze są dzielone na paczki po 50 000 i zapisywane w jednej transakcji na paczkę, a postęp zapisuje się po każdej paczce [2].', cites: { 1: ['d-spec', 1], 2: ['d-spec', 0] } },
      { id: 'm3', role: 'user', at: '2026-12-03T10:24', text: 'Dlaczego import zawiesza się przy dużych arkuszach i kiedy będzie poprawka dla Energetyki?' },
      { id: 'm4', role: 'ai', at: '2026-12-03T10:24', text: A2, cites: A2_CITES, fix: A2_FIX }
    ] },
    { id: 'c2', title: 'Wymagania wydajnościowe widoku szafy', at: '2026-12-02T15:10', msgs: [
      { id: 'm5', role: 'user', at: '2026-12-02T15:09', text: 'Jakie są wymagania wydajnościowe widoku szafy?' },
      { id: 'm6', role: 'ai', at: '2026-12-02T15:10', text: 'Odświeżenie widoku szafy z 42 urządzeniami ma trwać poniżej 2 sekund przy 50 jednoczesnych użytkownikach [1]. Kafelki mocy na nakładce Góra szafy odświeżają się co 30 sekund [2].', cites: { 1: ['d-spec', 5], 2: ['d-spec', 2] } }
    ] },
    { id: 'c3', title: 'Co blokuje wydanie 2.5.0?', at: '2026-12-01T11:40', msgs: [
      { id: 'm7', role: 'user', at: '2026-12-01T11:39', text: 'Co blokuje wydanie 2.5.0?' },
      { id: 'm8', role: 'ai', at: '2026-12-01T11:40', text: 'Plan wydania wymienia bramki: testy regresji, bezpieczeństwo, changelog, dokumentację i zatwierdzenie Release Managera [1]. Bramka bezpieczeństwa {release:2.5.0} czeka na decyzję w sprawie {finding:F-1042} (High). Wymagania ASVS L2 są źródłem dowodów dla Załącznika I CRA [2].', cites: { 1: ['d-plan250', 0], 2: ['d-asvs', 2] } }
    ] },
    { id: 'c4', title: 'Rola Audytor w 2.5', at: '2026-11-28T09:15', msgs: [
      { id: 'm9', role: 'user', at: '2026-11-28T09:14', text: 'Co może rola Audytor?' },
      { id: 'm10', role: 'ai', at: '2026-11-28T09:15', text: 'Rola Audytor ma dostęp tylko do odczytu do wszystkich modułów poza ustawieniami systemowymi, a eksport raportów wymaga zakresu reports.export [1]. Rolę dodaje zadanie {task:NA-225}.', cites: { 1: ['d-spec', 3] } }
    ] }
  ];
  // a long conversation: 58 messages, the view shows the 50 latest (as the history request of the current chat)
  (function longConv() {
    if (PID !== 'nextapp') return;
    var sec = items.filter(function (it) { return !it.generated && it.state === 'gotowe' && it.labels.some(function (l) { return l === 'bezpieczeństwo' || l === 'cra' || l === 'umowa'; }); });
    var asks = ['Co mówi', 'Podsumuj', 'Jakie wymagania ma', 'Na co uważać w'], msgs = [];
    for (var i = 0; i < 29; i++) {
      var it = sec[i % sec.length], s = String(it.summary).split(/(?<=[.!?])\s+(?=[A-ZĄĆĘŁŃÓŚŹŻ0-9])/), k = i % Math.max(1, s.length), mm = 10 + i;
      var at = '2026-11-26T' + ('0' + (9 + Math.floor(mm / 60))).slice(-2) + ':' + ('0' + mm % 60).slice(-2);
      msgs.push({ id: 'l' + i + 'q', role: 'user', at: at, text: asks[i % 4] + ' „' + it.name + '”?' }, { id: 'l' + i + 'a', role: 'ai', at: at, text: s[k].replace(/\.$/, '') + ' [1].', cites: { 1: [it.id, k] } });
    }
    convs.push({ id: 'c5', title: 'Przegląd dokumentów bezpieczeństwa i umów', at: '2026-11-26T09:38', msgs: msgs });
  })();
  if (PID !== 'nextapp') convs = (D.chats[PID] || []).slice();
  // a deep link (?rozmowa=c2) opens that conversation, as links from notifications and from the "Użycie" tab of an element do
  var current = sc.param('rozmowa') || PJ.ui.get('conv', 'c1');
  if (!convs.some(function (c) { return c.id === current; })) current = convs.length ? convs[0].id : null;
  function conv() { return convs.filter(function (c) { return c.id === current; })[0]; }
  var scope = PJ.ui.get('scope', { labels: [] });
  var streaming = null, activeCite = null, listQuery = '';

  // =============================================================================
  // Decode speed and TTFT of ONE conversation, measured from its own stream (lib/chat-metrics.js): a sample per second over
  // a window of at least 400 ms, the last 40 samples, the whole-turn speed when the answer was too short to sample
  // =============================================================================
  var MIN_WINDOW = 400, MAX_SAMPLES = 40;
  var metrics = { c1: { values: [44.1, 47.8, 49.2, 46.5, 48.9, 47.3, 45.8, 49.6, 48.2, 46.9, 47.7, 48.4], ttft: 3120 }, c2: { values: [51.2, 50.4, 52.8, 49.9, 51.6], ttft: 2480 } };
  function metricsOf(id) { return metrics[id] = metrics[id] || { values: [], ttft: null }; }
  function pushRate(m, rate) { if (!isFinite(rate) || rate <= 0) return; m.values.push(rate); if (m.values.length > MAX_SAMPLES) m.values.shift(); }
  function stats(m) { var v = m.values; if (!v.length) return null; var sum = v.reduce(function (a, b) { return a + b; }, 0); return { cur: v[v.length - 1], avg: sum / v.length, n: v.length }; }
  function meter() { var now = performance.now(); return { start: now, first: null, last: null, tokens: 0, wAt: null, wTok: 0, sampled: false }; }
  function meterDelta(mt, n) { var t = performance.now(); if (mt.first === null) { mt.first = t; mt.wAt = t; } mt.last = t; mt.tokens += n; }
  function meterSample(mt) { if (mt.first === null) return null; var t = performance.now(), span = t - mt.wAt; if (span < MIN_WINDOW) return null; var rate = (mt.tokens - mt.wTok) * 1000 / span; mt.wAt = t; mt.wTok = mt.tokens; mt.sampled = true; return rate; }
  function meterOverall(mt) { if (mt.first === null || mt.tokens < 2) return null; var span = mt.last - mt.first; return span < MIN_WINDOW ? null : (mt.tokens - 1) * 1000 / span; }
  function rate1(v) { return v.toFixed(1).replace('.', ','); }
  function spark(values, avg) {
    var W = 64, H = 22;
    if (!values.length) return '<line class="avg" x1="0" x2="' + W + '" y1="' + H / 2 + '" y2="' + H / 2 + '"/>';
    var lo = Math.min.apply(null, values.concat([avg])), hi = Math.max.apply(null, values.concat([avg])), span = Math.max(hi - lo, 8);
    var y = function (v) { return (H - 3 - ((v - lo) / span) * (H - 6)).toFixed(1); }, step = values.length > 1 ? W / (values.length - 1) : 0, last = values.length - 1;
    return '<line class="avg" x1="0" x2="' + W + '" y1="' + y(avg) + '" y2="' + y(avg) + '"/><polyline points="' + values.map(function (v, i) { return (i * step).toFixed(1) + ',' + y(v); }).join(' ') + '"/><circle cx="' + (last * step).toFixed(1) + '" cy="' + y(values[last]) + '" r="2.4"/>';
  }
  var TIP_BODY = 'Prędkość decode tej rozmowy: liczba tokenów generowanych na sekundę w odpowiedziach tylko tej sesji (okno ok. 1 s, próbka co sekundę). To nie jest przepustowość całego serwera ani suma ruchu innych użytkowników: ich zapytania nie zmieniają tej liczby. Pomiar żyje tylko w tej karcie.';
  var TIP_EMPTY = 'Liczy tokeny na sekundę wyłącznie z tej rozmowy, nie sumuje ruchu innych użytkowników. Pomiar pojawi się po pierwszej odpowiedzi.';
  function metricsHtml() {
    var m = metricsOf(current || 'new'), s = stats(m);
    return '<div class="p18-met' + (s ? ' has-data' : '') + '" tabindex="0" data-tip-wide data-tip="' + esc(s ? TIP_BODY : TIP_EMPTY) + '"><span class="p18-met-k">' + icon('gauge') + 'Decode<span class="p18-met-scope"> · ta rozmowa</span></span>' +
      '<span class="p18-met-v"><b data-p18m="cur">' + (s ? rate1(s.cur) : '-') + '</b><small>tok/s</small></span><span class="p18-met-sub" data-p18m="sub">' + (s ? 'śr. <b>' + rate1(s.avg) + '</b> · n=<b>' + s.n + '</b>' : '') + '</span>' +
      '<svg class="p18-spark" viewBox="0 0 64 22" aria-hidden="true" data-p18m="spark">' + spark(m.values, s ? s.avg : 0) + '</svg></div>' +
      '<div class="p18-met is-ttft" tabindex="0" data-tip="Czas do pierwszego tokenu ostatniej odpowiedzi w tej rozmowie"><span class="p18-met-k">TTFT</span><span class="p18-met-v"><b data-p18m="ttft">' + (m.ttft ? F.int(m.ttft) : '-') + '</b>' + (m.ttft ? '<small>ms</small>' : '') + '</span></div>';
  }
  function updateMetrics() { var h = q('[data-p18="metrics"]'); if (h) { h.innerHTML = metricsHtml(); } }

  // =============================================================================
  // Text with footnotes and links; footnotes grouped by element under the answer
  // =============================================================================
  var TOKEN = /\[(\d+)\]|\{(\w+):([^}|]+)(?:\|([^}]+))?\}/g;
  function richText(m, text) {
    return text.split('\n').map(function (para) {
      var out = '', last = 0, r;
      TOKEN.lastIndex = 0;
      while ((r = TOKEN.exec(para))) {
        out += esc(para.slice(last, r.index));
        if (r[1]) {
          var n = r[1], c = m.cites && m.cites[n];
          out += c ? '<button class="p18-fn' + (c[1] === 'summary' ? ' is-sum' : '') + (activeCite === m.id + ':' + n ? ' is-active' : '') + '" type="button" data-cite="' + m.id + ':' + n + '" data-peek="item:' + c[0] + '" aria-label="Przypis ' + n + ': ' + esc((c[1] === 'summary' ? 'streszczenie elementu ' : '') + D.item(c[0]).name) + '">' + n + '</button>' : '<span class="p18-fn-raw">[' + n + ']</span>';
        } else { var ref = r[2] + ':' + r[3], info = PJ.entityInfo(ref), label = r[4] || (info ? info.key || info.title : r[3]); out += '<button class="p18-ref" type="button" ' + (r[2] === 'release' || r[2] === 'finding' ? 'data-entity' : 'data-open-tab') + '="' + esc(ref) + '" data-peek="' + esc(ref) + '">' + esc(label) + '</button>'; }
        last = TOKEN.lastIndex;
      }
      return '<p>' + out + esc(para.slice(last)) + '</p>';
    }).join('');
  }
  // one chip per element: "plik · [1] [3]"; the summary of a whole element is its own pseudo-source
  function groupCites(m) {
    var groups = [], byKey = {};
    Object.keys(m.cites || {}).sort(function (a, b) { return a - b; }).forEach(function (n) {
      var c = m.cites[n], sum = c[1] === 'summary', key = (sum ? 'sum:' : 'it:') + c[0];
      if (!byKey[key]) { byKey[key] = { item: D.item(c[0]), sum: sum, ns: [] }; groups.push(byKey[key]); }
      byKey[key].ns.push(n);
    });
    return groups;
  }
  function sourcesHtml(m) {
    var groups = groupCites(m);
    if (!groups.length) return '';
    return '<div class="p18-src"><span class="p18-src-l">Źródła</span>' + groups.map(function (g) {
      var it = g.item, ty = D.itemTypes[it.type] || D.itemTypes.file, on = g.ns.some(function (n) { return activeCite === m.id + ':' + n; });
      return '<span class="p18-src-g' + (g.sum ? ' is-sum' : '') + (on ? ' is-active' : '') + '"><button class="p18-src-name" type="button" data-cite="' + m.id + ':' + g.ns[0] + '" data-peek="item:' + it.id + '"' + (g.sum ? ' data-tip="Streszczenie całego elementu: agent przeczytał je zamiast pojedynczych fragmentów"' : '') + '>' +
        icon(g.sum ? 'sparkles' : ty.icon) + '<span>' + (g.sum ? 'Streszczenie elementu · ' : '') + esc(it.name) + '</span>' + (it.conf ? icon('lock', 'p18-lock') : '') + '</button>' +
        g.ns.map(function (n) { return '<button class="p18-src-n' + (activeCite === m.id + ':' + n ? ' is-active' : '') + '" type="button" data-cite="' + m.id + ':' + n + '" aria-label="Przypis ' + n + '">[' + n + ']</button>'; }).join('') + '</span>';
    }).join('') + '</div>';
  }
  function plain(text) { return text.replace(TOKEN, function (all, n, k, id, label) { return n ? '[' + n + ']' : (label || id); }); }
  function withCaret(html) { return html.replace(/<\/p>$/, '<span class="p18-caret" aria-hidden="true"></span></p>'); }
  function statusHtml(m) {
    var live = streaming && streaming.id === m.id;
    if (!live) return '';
    var steps = (streaming.done || []).join('; ');
    return '<div class="p18-status" role="status"' + (steps ? ' data-tip-wide data-tip="' + esc('Wykonane etapy: ' + steps) + '"' : '') + '>' + (streaming.shown ? '<span class="p18-pulse" aria-hidden="true"></span>' : '<span class="p18-dots" aria-hidden="true"><i></i><i></i><i></i></span>') +
      '<span data-p18="status">' + esc(streaming.status || '') + '</span></div>';
  }
  function msgHtml(m) {
    if (m.role === 'user') return '<article class="p18-msg is-user" data-msg="' + m.id + '"><div class="p18-bubble">' + esc(m.text) + '</div><span class="p18-time">' + F.timeOrDt(m.at) + '</span></article>';
    var live = streaming && streaming.id === m.id;
    return '<article class="p18-msg is-ai" data-msg="' + m.id + '"><span class="p18-ai" aria-hidden="true">' + icon('sparkles') + '</span><div class="p18-ai-body"><div class="p18-ai-head"><b>Chat projektu</b><span class="pj-muted">model lokalny · ' + F.timeOrDt(m.at) + '</span></div>' +
      '<div class="pj-prose p18-text" data-text>' + (live ? (streaming.shown ? withCaret(richText(m, streaming.shown)) : '') : richText(m, m.text)) + '</div>' + statusHtml(m) +
      (live ? '' : (m.fix ? '<div class="p18-fixnote">' + icon('check-circle', 'icon-sm') + esc(m.fix) + '</div>' : '') + sourcesHtml(m) +
        '<div class="p18-acts"><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(plain(m.text)) + '" data-copy-label="Odpowiedź skopiowana" aria-label="Kopiuj odpowiedź" data-tip="Kopiuj">' + icon('copy') + '</button>' +
        '<button class="pj-icon-btn is-sm" type="button" data-p18-note="' + m.id + '" aria-label="Zapisz do Notatek" data-tip="Zapisz do Notatek">' + icon('note') + '</button>' +
        '<button class="pj-icon-btn is-sm" type="button" data-p18-retry="' + m.id + '" aria-label="Odpowiedz ponownie" data-tip="Odpowiedz ponownie">' + icon('refresh') + '</button></div>') + '</div></article>';
  }

  // =============================================================================
  // Layout: toolbar | conversations (a drawer on a narrow screen) | conversation with metrics and composer
  // =============================================================================
  function scopeText() { return scope.labels.length ? scope.labels.length + ' ' + pl(scope.labels.length, 'etykieta', 'etykiety', 'etykiet') + ': ' + scope.labels.join(', ') : 'wszystkie dane'; }
  function inScope(it) { return it.inChat !== false && (!scope.labels.length || it.labels.some(function (l) { return scope.labels.indexOf(l) >= 0; })); }
  function scopeCount() { return items.filter(inScope).length; }
  function toolbar() {
    bar.innerHTML = '<button class="pj-icon-btn p18-drawer-btn" type="button" data-p18-drawer aria-label="Lista rozmów" data-tip="Lista rozmów">' + icon('menu') + '</button>' +
      '<button class="pj-fchip is-on" type="button" data-p18-scope aria-haspopup="menu">' + icon('database') + 'Zakres: <b>' + esc(scopeText()) + '</b>' + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-meta p18-meta" data-tip-wide data-tip="Elementy poufne trafiają tylko do modelu lokalnego; elementy wykluczone z Chatu nie są przeszukiwane.">' + icon('lock', 'icon-sm') + ' <span data-p18="count">' + scopeCount() + '</span> elementów w zakresie</span>' +
      '<a class="pj-toolbar-meta p18-cfg" href="p04-ustawienia.html?scene=dane' + (PID === 'nextapp' ? '' : '&projekt=' + PID) + '" data-tip-wide data-tip="Model i przepływ wybiera się w Ustawieniach projektu, sekcja Dane i wyszukiwanie: przepływ wyszukiwania Wyszukiwanie agentowe, model projektu i TentaGraf w wyszukiwaniu. W Chacie ich się nie zmienia.">' + icon('sliders', 'icon-sm') + ' <span class="p18-cfg-l">Model i przepływ:</span><b>z ustawień projektu</b></a>' +
      '<span class="pj-toolbar-spacer"></span><button class="btn" type="button" data-p18-new>' + icon('plus') + '<span class="pj-btn-text">Nowa rozmowa</span></button>';
  }
  function preview(c) { var m = c.msgs[c.msgs.length - 1]; return m ? (m.role === 'user' ? 'Ty: ' : '') + plain(m.text).replace(/\n/g, ' ') : 'pusta rozmowa'; }
  function listHtml() {
    var qq = PJ.fold(listQuery.trim());
    return convs.filter(function (c) { return !qq || PJ.fold(c.title + ' ' + c.msgs.map(function (m) { return m.text; }).join(' ')).indexOf(qq) >= 0; }).map(function (c) {
      return '<button class="p18-conv-i' + (c.id === current ? ' is-active' : '') + '" type="button" data-conv="' + c.id + '"><span class="p18-conv-top"><span class="cell-title">' + esc(c.title) + '</span><span class="p18-conv-t">' + F.timeOrDt(c.at) + '</span></span><span class="cell-sub">' + esc(preview(c)) + '</span></button>';
    }).join('') || '<div class="pj-empty">' + icon('search') + '<b>Brak rozmów</b></div>';
  }
  function render() {
    var c = conv();
    body.innerHTML = '<div class="p18" data-p18="shell"><aside class="p18-list" aria-label="Rozmowy"><label class="search-box pj-search p18-lsearch"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p18="lsearch" placeholder="Szukaj w rozmowach" aria-label="Szukaj w rozmowach" autocomplete="off" value="' + esc(listQuery) + '"></label>' +
      '<div class="p18-list-items" data-p18="list">' + listHtml() + '</div><div class="p18-list-note">' + icon('lock', 'icon-sm') + ' Rozmowy są prywatne: widzisz tylko własne.</div></aside><div class="p18-scrim" data-p18-scrim></div>' +
      '<section class="p18-conv"><header class="p18-head"><span class="p18-title">' + esc(c ? c.title : 'Nowa rozmowa') + '</span><div class="p18-mets" data-p18="metrics">' + metricsHtml() + '</div>' + (c ? '<button class="pj-icon-btn" type="button" data-menu="p18-conv" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button>' : '') + '</header>' +
      '<div class="p18-scroll" data-p18="scroll"><div class="p18-msgs" data-p18="msgs">' + msgsHtml() + '</div></div>' +
      '<div class="p18-composer"><div class="p18-box"><textarea class="p18-input" data-p18="input" rows="1" maxlength="' + MAX + '" placeholder="' + esc(PID === 'nextapp' ? 'Zapytaj o dane NextApp, np. „Jak działa eksport raportów przez API?”' : 'Zapytaj o dane projektu ' + PJ.project().name) + '" aria-label="Pytanie"></textarea>' +
      '<button class="btn btn-primary p18-send" type="button" data-p18-send aria-label="Wyślij" data-tip="Wyślij">' + icon('send') + '</button></div><div class="p18-hint"><span><kbd>Enter</kbd> wysyła · <kbd>Shift</kbd>+<kbd>Enter</kbd> nowa linia · <span data-tip="Odpowiedź widzi najwyżej ' + HISTORY + ' ostatnich wiadomości tej rozmowy; starsze zostają w historii, ale nie trafiają do kontekstu">historia: ' + HISTORY + ' ostatnich wiadomości</span></span><span class="pj-spacer"></span><span class="p18-count" data-p18="counter" aria-live="polite"></span><span class="p18-hint-scope" data-p18="hscope">Zakres: ' + esc(scopeText()) + '</span></div></div></section></div>';
    PJ.hydrate(body);
    bindInputs();
    setSendState(!!streaming);
    scrollEnd();
  }
  function msgsHtml() {
    var c = conv();
    if (!items.length) return '<div class="pj-empty p18-empty">' + icon('database') + '<b>Chat nie ma jeszcze z czego odpowiadać</b><span>Odpowiedzi opierają się wyłącznie na elementach danych projektu, a ' + esc(PJ.project().name) + ' nie ma żadnych. Dodaj pliki, repozytorium lub stronę w Danych, poczekaj na przetworzenie i wróć tu z pytaniem.</span><div class="pj-actions"><a class="btn btn-primary btn-sm" data-same-tab href="p03-dane.html' + (PID === 'nextapp' ? '' : '?projekt=' + PID) + '">' + icon('database') + 'Dodaj dane</a></div></div>';
    if (!c || !c.msgs.length) return '<div class="pj-empty p18-empty">' + icon('message') + '<b>Zapytaj o dane projektu</b><span>Odpowiedź ma przypisy do elementów danych; klik otwiera fragment. Tytuł rozmowy powstanie z pierwszego pytania.</span><div class="pj-actions">' +
      (PID === 'nextapp' ? ['Jak działa import OPC przy dużych arkuszach?', 'Jakie role ma NextApp 2.5?', 'Jak eksportować raporty przez API?'] : items.slice(0, 3).map(function (it) { return 'Co zawiera „' + it.name + '”?'; })).map(function (s) { return '<button class="btn btn-sm" type="button" data-p18-ask="' + esc(s) + '">' + esc(s) + '</button>'; }).join('') + '</div></div>';
    var shown = c.msgs.slice(-HISTORY);
    return (c.msgs.length > HISTORY ? '<div class="p18-older">' + icon('history', 'icon-sm') + 'Pokazano ' + HISTORY + ' ostatnich wiadomości z ' + c.msgs.length + '. Starsze zostają w rozmowie, ale nie są ładowane do widoku ani do kontekstu odpowiedzi.</div>' : '') + shown.map(msgHtml).join('');
  }
  function renderMsgs() { var h = q('[data-p18="msgs"]'); if (!h) return; h.innerHTML = msgsHtml(); PJ.hydrate(h); }
  function renderMsg(m) { var n = q('[data-msg="' + m.id + '"]'); if (!n) { renderMsgs(); return; } var f = PJ.el(msgHtml(m)); n.replaceWith(f); PJ.hydrate(f); }
  function scrollEnd() { var s = q('[data-p18="scroll"]'); if (s) s.scrollTop = s.scrollHeight; }
  function counter() {
    var inp = q('[data-p18="input"]'), out = q('[data-p18="counter"]');
    if (!inp || !out) return;
    var len = inp.value.length;
    out.textContent = len > MAX * 0.5 ? F.int(len) + ' / ' + F.int(MAX) : '';
    out.classList.toggle('is-warn', len > MAX * 0.9);
    out.title = len > MAX * 0.9 ? 'Zostało ' + F.int(MAX - len) + ' znaków' : '';
    inp.style.height = 'auto'; inp.style.height = Math.min(160, inp.scrollHeight) + 'px';
  }
  function bindInputs() {
    var inp = q('[data-p18="input"]');
    inp.addEventListener('keydown', function (e) { if (e.isComposing || e.key !== 'Enter' || e.shiftKey || e.altKey) return; e.preventDefault(); send(inp.value); });
    inp.addEventListener('input', counter);
    var ls = q('[data-p18="lsearch"]');
    ls.addEventListener('input', function () { listQuery = ls.value; q('[data-p18="list"]').innerHTML = listHtml(); });
  }
  function drawer(open) { var s = q('[data-p18="shell"]'); if (s) s.classList.toggle('is-drawer', open); }

  // =============================================================================
  // Asking: the stages of the search flow, the first token (TTFT), streaming, the footnote check
  // =============================================================================
  var seq = 0;
  function send(text) {
    text = (text || '').trim();
    var inp = q('[data-p18="input"]');
    if (!text) { if (inp) inp.focus(); PJ.toast('Wpisz pytanie o dane projektu', { tone: 'info' }); return; }
    if (text.length > MAX) { PJ.toast('Wiadomość jest za długa (maks. ' + F.int(MAX) + ' znaków)', { tone: 'warn' }); return; }
    if (streaming) { PJ.toast('Poczekaj na koniec odpowiedzi albo ją zatrzymaj', { tone: 'info' }); return; }
    var c = conv();
    if (!c) { c = { id: 'c' + (convs.length + 1) + '-' + (++seq), title: text.length > 60 ? text.slice(0, 57) + '…' : text, at: D.NOW, msgs: [] }; convs.unshift(c); current = c.id; PJ.ui.set('conv', current); }
    var followup = c.msgs.some(function (m) { return m.role === 'ai'; });
    var answer = compose(text);
    c.msgs.push({ id: 'u' + (++seq), role: 'user', at: D.NOW, text: text });
    var m = { id: 'a' + (++seq), role: 'ai', at: D.NOW, text: answer.text, cites: answer.cites };
    c.msgs.push(m);
    c.at = D.NOW;
    if (inp) inp.value = '';
    render();
    stream(m, answer, followup);
  }
  function stagesFor(answer, followup) {
    var n = scopeCount(), out = [];
    if (followup) out.push(['Dopytanie w rozmowie: nowe wyszukiwanie z pytania samodzielnego', 450]);
    out.push(['Osadzanie zapytania (' + D.rag.embeddings + ')', 300], ['Wyszukiwanie w ' + n + ' elementach: znaczenie + słowa (BM25) + TentaGraf', 550], ['Rerank: ' + Math.max(8, answer.found * 6) + ' fragmentów → ' + Math.max(2, Object.keys(answer.cites || {}).length + 2), 400]);
    if (answer.agent) out.push(['Agent badacz uzupełnia kontekst', 450], ['Narzędzie: core.knowledge_search', 600], ['Narzędzie: core.knowledge_file_summaries', 400]);
    out.push(['Układanie kontekstu odpowiedzi', 300]);
    return out;
  }
  function stream(m, answer, followup) {
    var c = conv(), raw = answer.raw || m.text, words = raw.match(/\{[^}]+\}|\[\d+\]|\n|[^\s{[]+\s*|\s+/g) || [], stages = stagesFor(answer, followup);
    var mm = metricsOf(c.id), mt = meter();
    streaming = { id: m.id, shown: '', i: 0, status: stages[0][0], done: [], mt: mt, conv: c.id };
    renderMsg(m); scrollEnd(); setSendState(true);
    if (reduce) { finish(m, answer); return; }
    streaming.sampler = setInterval(function () { var r = meterSample(mt); if (r === null) return; pushRate(mm, r); updateMetrics(); }, 1000);
    var k = 0;
    (function stageTick() {
      if (!streaming || streaming.id !== m.id) return;
      if (k < stages.length) { streaming.status = stages[k][0]; if (k) streaming.done.push(stages[k - 1][0]); setStatus(m); streaming.t = setTimeout(stageTick, stages[k][1]); k++; return; }
      streaming.done.push(stages[k - 1][0]);
      streaming.status = 'Pisanie odpowiedzi (agent rag-odpowiedz)';
      streaming.t = setInterval(function () {
        if (streaming.i >= words.length) { clearInterval(streaming.t); checkFootnotes(m, answer); return; }
        var w = words[streaming.i++], first = mt.first === null;
        meterDelta(mt, Math.max(1, Math.round(w.trim().length / 3.4)));
        if (first) { mm.ttft = Math.round(mt.first - mt.start); updateMetrics(); }
        streaming.shown += w;
        var tx = q('[data-msg="' + m.id + '"] [data-text]');
        if (tx) { tx.innerHTML = withCaret(richText(m, streaming.shown)); if (first) setStatus(m, true); scrollEnd(); }
      }, 32);
    })();
  }
  function setStatus(m, rebuild) {
    var el = q('[data-msg="' + m.id + '"] .p18-status');
    if (rebuild || !el) { if (el) el.outerHTML = statusHtml(m); else { var b = q('[data-msg="' + m.id + '"] [data-text]'); if (b) b.insertAdjacentHTML('afterend', statusHtml(m)); } }
    else { q('[data-p18="status"]', el).textContent = streaming.status; if (streaming.done.length) { el.setAttribute('data-tip', 'Wykonane etapy: ' + streaming.done.join('; ')); el.setAttribute('data-tip-wide', ''); } }
  }
  // the answer stays "in progress" after its last token: the server checks every footnote and may send the corrected text
  function checkFootnotes(m, answer) {
    if (!streaming || streaming.id !== m.id) return;
    streaming.done.push(streaming.status);
    streaming.status = 'Sprawdzanie przypisów';
    setStatus(m);
    streaming.t = setTimeout(function () { finish(m, answer); }, 750);
  }
  function finish(m, answer) {
    var mt = streaming && streaming.mt, cid = streaming && streaming.conv;
    if (streaming) { clearTimeout(streaming.t); clearInterval(streaming.t); clearInterval(streaming.sampler); }
    if (mt && answer) { var mm = metricsOf(cid), r = meterOverall(mt); if (!mt.sampled && r) pushRate(mm, r); }
    streaming = null;
    if (answer && answer.fix) m.fix = answer.fix;
    renderMsg(m); scrollEnd(); setSendState(false); updateMetrics();
    var c = conv(), li = q('[data-p18="list"]');
    if (li && c) li.innerHTML = listHtml();
  }
  function stop() {
    if (!streaming) return;
    var c = convs.filter(function (x) { return x.id === streaming.conv; })[0], m = c && c.msgs.filter(function (x) { return x.id === streaming.id; })[0];
    if (m) { m.text = (streaming.shown || '').replace(/\[\d+\]$/, '').replace(/\s+$/, '') + (streaming.shown ? ' (zatrzymano)' : '(zatrzymano przed pierwszym tokenem)'); m.cites = streaming.shown ? m.cites : {}; }
    finish(m, null);
    PJ.toast('Odpowiedź zatrzymana', { tone: 'info', icon: 'stop' });
  }
  function setSendState(busy) {
    var b = q('[data-p18-send]');
    if (!b) return;
    b.innerHTML = icon(busy ? 'stop' : 'send');
    b.setAttribute('aria-label', busy ? 'Zatrzymaj generowanie' : 'Wyślij');
    b.setAttribute('data-tip', busy ? 'Zatrzymaj generowanie' : 'Wyślij');
    b.toggleAttribute('data-busy', busy);
  }
  // an answer from the elements whose name, labels or summary share the most words with the question
  var STOP = { jak: 1, jaki: 1, jakie: 1, czy: 1, sie: 1, ktore: 1, ktory: 1, dla: 1, przez: 1, oraz: 1, jest: 1, sa: 1, the: 1, co: 1, w: 1, z: 1, na: 1, do: 1, i: 1, o: 1, po: 1, od: 1 };
  function compose(qtext) {
    var words = PJ.fold(qtext).split(/[^a-z0-9.]+/).filter(function (w) { return w.length > 2 && !STOP[w]; });
    if (words.filter(function (w) { return ['import', 'opc', 'arkusz'].some(function (k) { return w.indexOf(k) === 0; }); }).length >= 2) return { text: A2, raw: A2_RAW, cites: A2_CITES, found: 5, agent: true, fix: A2_FIX };
    var pool = items.filter(function (it) { return inScope(it) && it.state !== 'pominiete' && it.state !== 'blad'; });
    var hits = pool.map(function (it) {
      var hay = PJ.fold(it.name + ' ' + it.labels.join(' ') + ' ' + it.summary), score = 0;
      words.forEach(function (w) { if (hay.indexOf(w.slice(0, Math.max(4, w.length - 2))) >= 0) score += 1 + (PJ.fold(it.name).indexOf(w.slice(0, 4)) >= 0 ? 1 : 0); });
      return { it: it, score: score + (it.generated ? 0 : 0.5) };
    }).filter(function (h) { return h.score >= 1.5; }).sort(function (a, b) { return b.score - a.score; });
    if (!hits.length) return { text: 'Nie znalazłem tego w danych ' + PJ.project().name + ' w zakresie: ' + scopeText() + ' (' + scopeCount() + ' ' + pl(scopeCount(), 'element', 'elementy', 'elementów') + '). Spróbuj innych słów albo poszerz zakres.', cites: {}, found: 0, agent: true };
    var cites = {}, parts = hits.slice(0, 3).map(function (h, i) {
      var sents = String(h.it.summary).split(/(?<=[.!?])\s+(?=[A-ZĄĆĘŁŃÓŚŹŻ0-9])/), best = 0, bs = -1;
      sents.forEach(function (s, k) { var f = PJ.fold(s), sc2 = words.filter(function (w) { return f.indexOf(w.slice(0, Math.max(4, w.length - 2))) >= 0; }).length; if (sc2 > bs) { bs = sc2; best = k; } });
      cites[i + 1] = [h.it.id, best];
      return sents[best].replace(/\.$/, '') + ' [' + (i + 1) + '].';
    });
    return { text: 'Według danych projektu: ' + parts.join(' ') + (hits.length > 3 ? '\nTemat pojawia się jeszcze w ' + (hits.length - 3) + ' ' + pl(hits.length - 3, 'elemencie', 'elementach', 'elementach') + '; zawęź pytanie, żeby dostać konkretniejszą odpowiedź.' : ''), cites: cites, found: hits.length, agent: hits[0].score < 3 };
  }

  // =============================================================================
  // Events
  // =============================================================================
  function openCite(key) {
    var parts = key.split(':'), c = conv(), m = c && c.msgs.filter(function (x) { return x.id === parts[0]; })[0], cite = m && m.cites && m.cites[parts[1]];
    if (!cite) return;
    activeCite = key;
    body.querySelectorAll('.is-active[data-cite], .p18-src-g.is-active').forEach(function (n) { n.classList.remove('is-active'); });
    body.querySelectorAll('[data-cite="' + key + '"]').forEach(function (n) { n.classList.add('is-active'); var g = n.closest('.p18-src-g'); if (g) g.classList.add('is-active'); });
    if (cite[1] === 'summary') PJ.showEntity('item:' + cite[0], { tab: 'streszczenie' });
    else PJ.showEntity('item:' + cite[0], { tab: 'fragmenty', highlight: cite[1] });
  }
  PJ.on('ctx', function (v) { if (!v) { activeCite = null; body.querySelectorAll('.is-active[data-cite], .p18-src-g.is-active').forEach(function (n) { n.classList.remove('is-active'); }); } });
  body.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-cite]'))) { openCite(b.getAttribute('data-cite')); return; }
    if ((b = e.target.closest('[data-conv]'))) { if (streaming) stop(); current = b.getAttribute('data-conv'); PJ.ui.set('conv', current); activeCite = null; render(); return; }
    if (e.target.closest('[data-p18-scrim]')) { drawer(false); return; }
    if (e.target.closest('[data-p18-send]')) { if (streaming) stop(); else send(q('[data-p18="input"]').value); return; }
    if ((b = e.target.closest('[data-p18-ask]'))) { send(b.getAttribute('data-p18-ask')); return; }
    if ((b = e.target.closest('[data-p18-note]'))) { PJ.toast('Odpowiedź zapisana w Notatkach z przypisami do elementów danych', { icon: 'note', undo: function () {} }); return; }
    if ((b = e.target.closest('[data-p18-retry]'))) {
      var c = conv(), m = c.msgs.filter(function (x) { return x.id === b.getAttribute('data-p18-retry'); })[0];
      if (streaming) PJ.toast('Poczekaj na koniec bieżącej odpowiedzi albo ją zatrzymaj', { tone: 'info' });
      else if (m) { delete m.fix; stream(m, { text: m.text, cites: m.cites, found: Object.keys(m.cites || {}).length, agent: false }, true); }
    }
  });
  bar.addEventListener('click', function (e) {
    var b = e.target.closest('[data-p18-scope]');
    if (b) { scopeMenu(b); return; }
    if (e.target.closest('[data-p18-drawer]')) { drawer(!(q('[data-p18="shell"]') || { classList: { contains: function () { return false; } } }).classList.contains('is-drawer')); return; }
    if (e.target.closest('[data-p18-new]')) { if (streaming) stop(); current = null; render(); var inp = q('[data-p18="input"]'); inp.focus(); }
  });
  function scopeMenu(anchor) {
    var counts = {};
    items.forEach(function (it) { it.labels.forEach(function (l) { counts[l] = (counts[l] || 0) + 1; }); });
    var labels = Object.keys(counts).sort(function (a, b) { return counts[b] - counts[a]; }).slice(0, 12);
    PJ.menu(anchor, [{ header: 'Zakres odpowiedzi' }, { label: 'Wszystkie dane', icon: 'database', end: String(items.filter(function (it) { return it.inChat !== false; }).length), checked: !scope.labels.length, run: function () { setScope([]); } }, { sep: true }, { header: 'Wybrane etykiety' }]
      .concat(labels.map(function (l) { return { label: l, icon: 'tag', end: String(counts[l]), checked: scope.labels.indexOf(l) >= 0, keepOpen: true, run: function () { var s = scope.labels.slice(), at = s.indexOf(l); if (at >= 0) s.splice(at, 1); else s.push(l); setScope(s, true); } }; }))
      .concat([{ sep: true }, { note: 'Elementy poufne trafiają tylko do modelu lokalnego. Model i przepływ ustawia się w projekcie.' }]));
  }
  function setScope(labels, keepMenu) {
    scope = { labels: labels };
    PJ.ui.set('scope', scope);
    var chip = bar.querySelector('[data-p18-scope] b'); if (chip) chip.textContent = scopeText();
    var cnt = bar.querySelector('[data-p18="count"]'); if (cnt) cnt.textContent = scopeCount();
    var hint = q('[data-p18="hscope"]'); if (hint) hint.textContent = 'Zakres: ' + scopeText();
    if (!keepMenu) PJ.toast('Zakres Chatu: ' + scopeText(), { tone: 'info', icon: 'database' });
  }
  function renameWindow(c) {
    var w = PJ.window({ title: 'Nazwa rozmowy', icon: 'edit', size: 'sm', body: '<div class="pj-form"><label>Nazwa</label><input class="input" name="t" autofocus maxlength="120" value="' + esc(c.title) + '"></div>', foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-rn-ok>Zapisz</button>',
      onOpen: function (bd) {
        var inp = bd.querySelector('[name="t"]'), ok = function () { var was = c.title; c.title = inp.value.trim() || was; w.close(); render(); if (c.title !== was) PJ.toast('Zmieniono nazwę rozmowy', { undo: function () { c.title = was; render(); } }); };
        bd.querySelector('[data-rn-ok]').addEventListener('click', ok);
        inp.addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); ok(); } });
      } });
  }
  function deleteConv(c) {
    var answers = c.msgs.filter(function (m) { return m.role === 'ai'; }), cited = answers.reduce(function (s, m) { return s + Object.keys(m.cites || {}).length; }, 0);
    PJ.impactWindow({ title: 'Usunąć rozmowę?', icon: 'message', name: c.title, kicker: F.timeOrDt(c.at) + ' · prywatna, widzisz ją tylko Ty',
      gone: [['message', '<b>' + c.msgs.length + '</b> ' + pl(c.msgs.length, 'wiadomość', 'wiadomości', 'wiadomości') + ', w tym ' + answers.length + ' ' + pl(answers.length, 'odpowiedź', 'odpowiedzi', 'odpowiedzi'), 'pytania, odpowiedzi i ich przypisy (' + cited + ')'], ['gauge', 'Pomiary wydajności tej rozmowy', 'tok/s i TTFT żyją tylko w tej karcie']],
      stays: [['database', 'Elementy danych i ich fragmenty', 'rozmowa niczego w Danych nie zmienia'], ['audit', 'Wpisy w dzienniku audytu AI', 'retencja co najmniej 183 dni (Ustawienia projektu → Retencja)']],
      undo: 'Przez kilka sekund możesz cofnąć w powiadomieniu. Potem rozmowa znika na stałe: rozmowy nie trafiają do kosza.', confirm: 'Usuń rozmowę',
      onConfirm: function () {
        var at = convs.indexOf(c);
        if (streaming && streaming.conv === c.id) stop();
        convs.splice(at, 1); current = convs[0] ? convs[0].id : null; PJ.ui.set('conv', current); PJ.ctx(null); render();
        PJ.toast('Usunięto rozmowę „' + c.title + '”', { icon: 'trash', undo: function () { convs.splice(at, 0, c); current = c.id; PJ.ui.set('conv', current); render(); } });
      } });
  }
  PJ.registerMenu('p18-conv', function () {
    var c = conv();
    if (!c) return [];
    return [{ label: 'Zmień nazwę…', icon: 'edit', run: function () { renameWindow(c); } },
      { label: 'Zapisz całą rozmowę do Notatek', icon: 'note', run: function () { PJ.toast('Rozmowa „' + c.title + '” zapisana w Notatkach', { icon: 'note', undo: function () {} }); } },
      { label: 'Kopiuj jako tekst', icon: 'copy', run: function () { PJ.copy(c.msgs.map(function (m) { return (m.role === 'user' ? 'Pytanie: ' : 'Odpowiedź: ') + plain(m.text); }).join('\n\n'), 'Rozmowa skopiowana'); } },
      { sep: true },
      { label: 'Usuń rozmowę…', icon: 'trash', danger: true, run: function () { deleteConv(c); } }];
  });

  // =============================================================================
  // Start
  // =============================================================================
  toolbar();
  var q0 = sc.param('q');
  // the scenes are written on the NextApp conversations; another project opens its own list (or a new conversation)
  if (PID !== 'nextapp' && !q0) render();
  else if (sc.scene === 'odpowiedz' || q0) {
    var c1 = convs[0];
    if (!q0) { c1.msgs.pop(); var asked = c1.msgs.pop(); current = 'c1'; render(); setTimeout(function () { send(asked.text); }, reduce ? 0 : 400); }
    else { current = null; render(); send(q0); }
  } else if (sc.scene === 'historia') { current = 'c5'; render(); }
  else if (sc.scene === 'limit') {
    current = 'c2'; render();
    var log = [], i = 0;
    while (log.join('\n').length < 21900) { i++; log.push('2026-12-01 08:' + ('0' + (50 + Math.floor(i / 60)) % 60).slice(-2) + ':' + ('0' + i % 60).slice(-2) + ' INFO  OpcImportJob  batch ' + i + ': 50000 rows read, transaction open, memory ' + (900 + i * 7) + ' MB'); }
    var inp = q('[data-p18="input"]');
    inp.value = 'Dlaczego import się zatrzymuje? Log z serwera Energetyki:\n' + log.join('\n').slice(0, 21900);
    counter();
  } else if (sc.scene === 'usun') { current = 'c3'; render(); deleteConv(conv()); }
  else if (sc.scene === 'przypis') { render(); openCite('m4:1'); requestAnimationFrame(scrollEnd); }
  else {
    render();
    requestAnimationFrame(scrollEnd);
  }
})();
