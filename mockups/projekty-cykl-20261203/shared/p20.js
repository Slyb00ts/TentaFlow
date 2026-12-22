// ===== File: p20.js - P20 Serwisy → Bezpieczeństwo: platform screen with the security services, the install wizard, CI mode and offline install =====
// Platform screen, not Projekty: the TentaFlow sidebar marks "Serwisy" and the project panel is replaced by the categories of
// the service catalogue (the shell's .pj-resize handle is kept, so the column still resizes and collapses with Ctrl+\).
// Services, their catalogue entries (images, variants, platforms, download sizes) and the mesh nodes come from PJ_DATA. Scenes: katalog | kreator | ci | offline
// | aktualizuj (new tool version: changelog, SHA-256, scan results before and after, Security approval) | odinstaluj (effects window, blocked
// while the service is the only one for the module Bezpieczeństwo); ?instaluj=id,id opens the wizard.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene(), S = D.securityServices;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var VIEWS = ['katalog', 'ci', 'offline'];
  var view = sc.scene === 'ci' || sc.scene === 'offline' ? sc.scene : 'katalog';
  var offline = sc.scene === 'offline';
  function q(n) { return doc.querySelector('[data-p20="' + n + '"]'); }
  function host(v) { return doc.querySelector('[data-p20-view="' + v + '"]'); }
  function svc(id) { return S.filter(function (s) { return s.id === id; })[0]; }
  function node(id) { return D.meshNodes.filter(function (n) { return n.id === id; })[0]; }
  function tools(s) { return s.tools.map(function (t) { return t[0] + ' ' + t[1]; }).join(' + '); }
  // A service may run on several mesh nodes: the story knows one (s.node), the others are added on this screen ("Zainstaluj na innym węźle")
  var EXTRA = {};
  function instances(s) { return s.state === 'dziala' || s.state === 'instaluje' ? [{ node: s.node, variant: s.variant }].concat(EXTRA[s.id] || []) : []; }
  function variantName(v) { return v === 'docker' ? 'Docker' : v === 'zewnetrzny' ? 'zewnętrzny' : 'natywnie'; }
  // New pinned tool versions brought by the next TentaFlow release bundle (versions.env). Only this screen needs them.
  // trivy 0.77.1 is a mockup version: as of 03.12.2026 the newest published trivy is 0.77.0 (01.12.2026).
  var UPDATES = {};
  (function () {
    var vs = S.filter(function (x) { return x.id === 'vuln-scanner'; })[0], cur = vs.tools.filter(function (t) { return t[0] === 'trivy'; })[0][1];
    UPDATES['vuln-scanner'] = { tool: 'trivy', from: cur, to: '0.77.1', example: true, released: '2026-12-03', state: null, done: false,
      notes: [['fix', 'Dopasowanie pakietów Debian z poprawkami backportowanymi: status z Debian Security Tracker zamiast samej wersji pakietu'], ['fix', 'Skan obrazów z ponad 120 warstwami nie zawiesza się przy rozpakowaniu'], ['fix', 'Wynik SARIF podaje wersję z poprawką także dla pakietów systemowych'], ['dep', 'Aktualizacja kompilatora Go z poprawkami bezpieczeństwa']],
      same: ['format wyniku SARIF 2.1.0 i CycloneDX 1.6 bez zmian', 'schemat bazy trivy-db v2 bez zmian', 'grype 0.122.1 i osv-scanner 2.7.1 bez zmian'] };
  })();
  // projects whose module Bezpieczeństwo needs the required services
  function securityProjects() { return D.projects.filter(function (p) { return p.modules.indexOf('bezpieczenstwo') >= 0; }); }

  // Deterministic, realistic-looking SHA-256 values (64 hex) per artifact name
  function sha(text) {
    var out = '', h = 2166136261;
    for (var r = 0; r < 8; r++) {
      for (var i = 0; i < text.length; i++) { h ^= text.charCodeAt(i) + r * 131; h = Math.imul(h, 16777619) >>> 0; }
      out += ('00000000' + h.toString(16)).slice(-8);
    }
    return out;
  }
  function shortSha(x) { return x.slice(0, 12) + '…' + x.slice(-6); }

  // What the catalogue knows about each service (założenia 11.1) is PJ_DATA.securityServices[].catalog
  var CATALOG = {};
  S.forEach(function (x) { CATALOG[x.id] = x.catalog; });
  // Node facts for step 2 (Docker presence, free memory) - only this screen needs them
  // node facts (Docker, free memory, cores) are fields of PJ_DATA.meshNodes
  var NODE_INFO = {};
  D.meshNodes.forEach(function (n) { NODE_INFO[n.id] = n; });
  var USED_BY = securityProjects().map(function (p) { return p.name; });
  var CI_SEEN = { 'secret-scanner': 'wyniki przychodzą z Trybu CI (F-1044, 02.12)', 'dast-scanner': 'skany ZAP poza mesh (F-1040, F-1031)', 'sast-scanner': 'brak skanów: projekty czekają na usługę' };

  // =============================================================================
  // Left column: categories of the catalogue instead of the project panel
  // =============================================================================
  var CATS = [['Modele językowe', 'brain', 31], ['Mowa (STT, TTS)', 'mic', 14], ['Wizja', 'eye', 12], ['Embeddingi i reranking', 'layers', 9], ['Narzędzia', 'zap', 8], ['Agenci CLI', 'terminal', 9], ['Dostawcy w chmurze', 'cloud', 9], ['Bezpieczeństwo', 'shield', S.length]];
  function renderSide() {
    var side = doc.querySelector('.pj-side');
    if (!side) return;
    Array.prototype.slice.call(side.children).forEach(function (c) { if (!c.classList.contains('pj-resize')) c.remove(); });
    var total = CATS.reduce(function (s, c) { return s + c[2]; }, 0);
    side.insertAdjacentHTML('beforeend', '<header class="pj-side-head p20-side-head"><span class="pj-switch-ico">' + icon('services') + '</span><span class="cell-2"><span class="pj-switch-name">Serwisy</span><span class="pj-switch-sub">katalog usług · edycja full</span></span>' +
      '<div class="pj-side-head-acts"><button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń kategorie" data-tip="Zwiń kategorie" data-kbd="Mod+\\">' + icon('panel-left') + '</button></div></header>' +
      '<div class="pj-side-scroll"><section class="pj-sec" data-open="true"><div class="pj-sec-title p20-sec">Kategorie</div><div class="pj-sec-body">' +
      '<button class="pj-nav-item" type="button" data-cat="all">' + icon('services') + '<span class="pj-nav-label">Wszystkie</span><span class="pj-nav-count">' + total + '</span></button>' +
      CATS.map(function (c) { var on = c[0] === 'Bezpieczeństwo'; return '<button class="pj-nav-item' + (on ? ' active' : '') + '" type="button" data-cat="' + esc(c[0]) + '"' + (on ? ' aria-current="true"' : '') + '>' + icon(c[1]) + '<span class="pj-nav-label">' + esc(c[0]) + '</span><span class="pj-nav-count' + (on && D.facts.services.missing ? ' is-alert' : '') + '"' + (on ? ' data-tip="brakuje wymaganych usług"' : '') + '>' + (on ? D.facts.services.running + '/' + S.length : c[2]) + '</span></button>'; }).join('') +
      '</div></section><section class="pj-sec" data-open="true"><div class="pj-sec-title p20-sec">Platforma</div><div class="pj-sec-body">' +
      '<button class="pj-nav-item" type="button" data-p20="nodes">' + icon('cpu') + '<span class="pj-nav-label">Nody mesh</span><span class="pj-nav-count">' + D.meshNodes.length + '</span></button>' +
      '<a class="pj-nav-item" href="p17-integracje.html">' + icon('plug') + '<span class="pj-nav-label">Integracje git</span></a>' +
      '<a class="pj-nav-item" href="p04-ustawienia.html?scene=narzedzia">' + icon('settings') + '<span class="pj-nav-label">Moduł Bezpieczeństwo w projekcie</span></a></div></section></div>' +
      '<div class="pj-side-foot p20-side-foot">' + icon('info', 'icon-sm') + '<span>Wersje i sumy SHA-256 narzędzi są przypięte w paczce wydania TentaFlow, jak biblioteki natywne.</span></div>');
  }

  // =============================================================================
  // View: Usługi (tiles)
  // =============================================================================
  function stateSt(s) { return s.state === 'dziala' ? PJ.st('ok', 'działa') : s.state === 'instaluje' ? PJ.st('info busy', 'instalacja') : s.optional ? PJ.st('muted', 'opcjonalna') : PJ.st('warn', 'brak'); }
  function tile(s) {
    var ok = s.state === 'dziala', inst = instances(s), up = UPDATES[s.id] && !UPDATES[s.id].done ? UPDATES[s.id] : null;
    return '<article class="p20-tile' + (ok ? ' is-on' : '') + (s.optional ? ' is-opt' : '') + '" data-svc="' + s.id + '" data-search="' + esc(s.label + ' ' + s.id + ' ' + tools(s) + ' ' + s.what) + '">' +
      '<header class="p20-tile-head"><span class="p20-tile-ico">' + icon(s.icon) + '</span><span class="cell-2"><b>' + esc(s.label) + '</b><span class="pj-key">' + s.id + '</span></span>' + stateSt(s) + '</header>' +
      '<p class="p20-tile-what">' + esc(s.what) + '</p>' +
      '<dl class="p20-tile-props"><dt>' + (inst.length > 1 ? 'Węzły' : 'Węzeł') + '</dt><dd>' + (ok ? inst.map(function (i) { var n = node(i.node); return n ? '<span class="pj-key">' + esc(n.label) + '</span> <span class="pj-muted">' + esc(n.os) + '</span>' : '<span class="pj-key">' + esc(i.node) + '</span>'; }).join('<span class="pj-muted">, </span>') : '<span class="pj-muted">-</span>') + '</dd>' +
      '<dt>Wariant</dt><dd>' + (ok ? inst.map(function (i) { return variantName(i.variant); }).filter(function (v, k, a) { return a.indexOf(v) === k; }).join(', ') : '<span class="pj-muted">-</span>') + '</dd>' +
      '<dt>Narzędzia</dt><dd>' + s.tools.map(function (t) { return '<span class="p20-tool">' + esc(t[0]) + ' <b>' + esc(t[1]) + '</b></span>'; }).join('') + (s.alt ? '<span class="pj-muted">albo ' + esc(s.alt) + '</span>' : '') + '</dd>' +
      '<dt>Ostatnio</dt><dd>' + (ok ? esc(F.timeOrDt(s.lastUsed)) + (s.db ? ' · baza z ' + F.dt(s.db) : '') : '<span class="pj-muted">' + esc(CI_SEEN[s.id] || 'nieużywana') + '</span>') + '</dd></dl>' +
      '<footer class="p20-tile-foot">' + (ok ? '<button class="btn btn-sm" type="button" data-svc-open="' + s.id + '">' + icon('eye') + 'Szczegóły</button>' +
          (up ? '<button class="btn btn-sm p20-up' + (up.state === 'czeka' ? ' is-wait' : '') + '" type="button" data-p20-update="' + s.id + '" data-tip="' + esc(up.tool + ' ' + up.from + ' → ' + up.to + (up.state === 'czeka' ? ': czeka na zgodę Security' : up.state === 'zaplanowana' ? ': zaplanowana na 22:00' : '')) + '">' + icon(up.state === 'czeka' ? 'hourglass' : up.state === 'zaplanowana' ? 'calendar' : 'download') + (up.state === 'czeka' ? 'Czeka na zgodę' : up.state === 'zaplanowana' ? 'Aktualizacja 22:00' : 'Aktualizacja ' + up.to) + '</button>' : '') + '<span class="pj-spacer"></span><button class="pj-icon-btn" type="button" data-menu="p20-svc" data-ref="' + s.id + '" aria-label="Więcej" aria-haspopup="menu">' + icon('more') + '</button>'
        : s.state === 'instaluje' ? '<span class="pj-muted">instalacja w toku…</span>' : '<button class="btn btn-sm" type="button" data-install="' + s.id + '">' + icon('download') + 'Zainstaluj</button><button class="btn btn-sm btn-ghost" type="button" data-svc-open="' + s.id + '">Szczegóły</button>') + '</footer></article>';
  }
  function missing() { return S.filter(function (s) { return !s.optional && s.state !== 'dziala'; }); }
  function renderCatalog() {
    var req = S.filter(function (s) { return !s.optional; }), run = req.filter(function (s) { return s.state === 'dziala'; }), miss = missing();
    host('katalog').innerHTML = '<div class="p20-inner"><div class="p20-sum">' +
      '<div class="p20-sum-n' + (miss.length ? ' is-warn' : ' is-ok') + '"><b>' + run.length + '</b><span>z ' + req.length + '</span></div>' +
      '<div class="cell-2"><b>' + (miss.length ? 'Brakuje: ' + esc(miss.map(function (s) { return s.label; }).join(', ')) : 'Wszystkie wymagane usługi działają') + '</b>' +
      '<span>Moduł Bezpieczeństwo w projektach ' + esc(USED_BY.join(' i ')) + ' wymaga ' + req.length + ' usług. Narzędzia instaluje się tak jak silniki LLM: z katalogu, jednym kreatorem, na węźle mesh. Skany idą do dowolnego węzła z działającą usługą; kod nie opuszcza organizacji.</span></div></div>' +
      '<div class="p20-tiles">' + S.map(tile).join('') + '</div></div>';
    applySearch();
  }
  function svcMenu(s) {
    return [{ header: s.label }, { label: 'Szczegóły', icon: 'eye', run: function () { svcCtx(s); } },
      s.db ? { label: 'Aktualizuj bazę podatności teraz', icon: 'refresh', run: function () { var was = s.db; s.db = D.NOW; render(); PJ.toast('Baza podatności zaktualizowana ' + F.timeOrDt(D.NOW) + (offline ? ' z lustra wewnętrznego' : ''), { undo: function () { s.db = was; render(); } }); } } : null,
      { label: 'Uruchom ponownie', icon: 'refresh', run: function () { PJ.toast(s.label + ': uruchomiona ponownie na ' + instances(s).map(function (i) { return i.node; }).join(', ') + ', test zdrowia zaliczony'); } },
      UPDATES[s.id] && !UPDATES[s.id].done ? { label: 'Aktualizuj do ' + UPDATES[s.id].tool + ' ' + UPDATES[s.id].to + '…', icon: 'download', run: function () { updateWindow(s); } }
        : { label: 'Aktualizuj…', icon: 'download', disabled: 'Przypięte wersje (' + tools(s) + ') są najnowsze w paczce wydania TentaFlow' },
      { label: 'Zainstaluj na innym węźle…', icon: 'server', run: function () { openWizard([s.id], { add: true }); } },
      instances(s).length === 1 ? { label: 'Przenieś na inny węzeł…', icon: 'move', run: function () { openWizard([s.id], { move: true }); } } : null,
      { sep: true }
    ].filter(Boolean).concat(instances(s).map(function (i) { return { label: 'Odinstaluj' + (instances(s).length > 1 ? ' z ' + i.node : '') + '…', icon: 'trash', danger: true, run: function () { uninstallWindow(s, i.node); } }; }));
  }
  PJ.registerMenu('p20-svc', function (anchor, id) { var s = svc(id); return s ? svcMenu(s) : []; });
  function svcCtx(s, o) {
    var c = CATALOG[s.id], ok = s.state === 'dziala';
    PJ.ctx({ type: 'Usługa · Bezpieczeństwo', icon: s.icon, key: s.id, title: s.label, sub: stateSt(s) + (ok ? '<span>' + instances(s).map(function (i) { return esc(i.node) + ' · ' + variantName(i.variant); }).join(', ') + '</span>' : ''),
      menu: function () { return ok ? svcMenu(s) : [{ label: 'Zainstaluj…', icon: 'download', run: function () { openWizard([s.id]); } }]; },
      tabs: [
        { id: 'usluga', label: 'Usługa', render: function () {
          return '<div class="pj-prose"><p>' + esc(s.what) + '.</p></div>' +
            '<section><div class="pj-sec-title">' + icon('package') + 'Narzędzia (przypięte)</div>' + s.tools.map(function (t) { var h = sha(s.id + t[0] + t[1]); return '<div class="p20-sha"><b>' + esc(t[0]) + ' ' + esc(t[1]) + '</b><span class="pj-key" title="' + h + '">sha256:' + shortSha(h) + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + h + '" data-copy-label="Suma SHA-256 skopiowana" aria-label="Kopiuj sumę">' + icon('copy') + '</button></div>'; }).join('') + '</section>' +
            '<dl class="pj-props"><dt>Docker</dt><dd>' + (c.docker ? esc(c.docker.platforms) + ' · ' + c.docker.size + ' MB' : 'nie') + '</dd><dt>Natywnie</dt><dd>' + (c.native ? esc(c.native.platforms) + ' · ' + c.native.size + ' MB' : esc(c.nativeWhy)) + '</dd>' +
            '<dt>Zewnętrzny</dt><dd>' + (c.external ? esc(c.external.note) : esc(c.externalWhy)) + '</dd><dt>Używają</dt><dd>' + esc(USED_BY.join(', ')) + ' (moduł Bezpieczeństwo)</dd>' +
            '<dt>Sieć</dt><dd>tylko repozytoria git' + (c.db ? ' i źródło bazy podatności' : '') + '</dd><dt>Wynik</dt><dd>' + (s.id === 'sbom-generator' ? 'CycloneDX, SPDX' : 'SARIF') + ', wersja narzędzia w wyniku jako dowód</dd></dl>' +
            (ok ? '' : '<div class="pj-actions"><button class="btn btn-sm" type="button" data-install="' + s.id + '">' + icon('download') + 'Zainstaluj</button></div>');
        } },
        { id: 'skany', label: 'Ostatnie użycie', render: function () {
          var runs = s.id === 'vuln-scanner' ? [['10:05', 'NextApp main @ a3f9c1e', 'trivy: 0 nowych, osv-scanner: 0 nowych'], ['06:00', 'aktualizacja bazy', 'trivy-db, grype-db, OSV'], ['02.12 21:14', 'NextApp 2.5.0-rc.2 (obraz)', 'trivy: F-1042 (libxml2 2.12.6)']]
            : s.id === 'sbom-generator' ? [['09:48', 'NextApp 2.5.0-rc.2', 'syft: 412 komponentów, podpis cosign'], ['02.12 18:02', 'TentaFlow 0.4.0-beta.1', 'syft: SBOM CycloneDX 1.6']] : [];
          return runs.length ? runs.map(function (r) { return '<div class="p20-run"><span class="pj-key">' + r[0] + '</span><span class="cell-2"><span class="cell-title">' + esc(r[1]) + '</span><span class="cell-sub">' + esc(r[2]) + '</span></span></div>'; }).join('')
            : '<div class="pj-empty">' + icon('activity') + '<b>Usługa nie działa w mesh</b><span>' + esc(CI_SEEN[s.id] || 'Brak skanów.') + '</span></div>';
        } }
      ] }, o);
  }

  // =============================================================================
  // Install wizard: 1 variant, 2 mesh node, 3 parameters, 4 summary with version and SHA-256, then progress
  // =============================================================================
  var VAR = { docker: ['Docker', 'package'], natywnie: ['Natywnie', 'terminal'], zewnetrzny: ['Zewnętrzny', 'globe'] };
  function variantOk(c, v) { return v === 'docker' ? !!c.docker : v === 'natywnie' ? !!c.native : !!c.external; }
  function nodeOk(st, nid) {
    var ni = NODE_INFO[nid], n = node(nid);
    if (st.add && instances(svc(st.svc)).some(function (i) { return i.node === nid; })) return 'usługa już działa na tym węźle';
    if (st.variant === 'docker' && !ni.docker) return 'brak Dockera na węźle';
    if (st.variant === 'natywnie' && st.svc === 'sast-scanner' && n.os === 'Windows') return 'paczka Pythona nie działa na Windows';
    if (!n.online) return 'węzeł offline';
    return null;
  }
  function defaults(id, opts) {
    var c = CATALOG[id];
    var st0 = { svc: id, add: !!(opts && opts.add) };
    var variant = c.docker ? 'docker' : 'natywnie';
    var free = D.meshNodes.filter(function (n) { return !nodeOk({ svc: id, add: st0.add, variant: variant }, n.id) && !(opts && opts.move && n.id === svc(id).node); })[0];
    return { svc: id, add: st0.add, step: opts && opts.move ? 2 : 1, variant: variant, node: free ? free.id : 'helios', cpu: '2', mem: '2', time: '30', db: offline ? 'lustro' : 'harmonogram', rules: 'own', sbomGen: 'syft', scope: 'push', dastTarget: 'test', dastProfile: 'baseline', ext: '' };
  }
  function artifactOf(st) {
    var s = svc(st.svc), c = CATALOG[st.svc], t = s.tools[0];
    if (st.variant === 'docker') return { name: c.image + ':' + t[1], kind: 'obraz', size: c.docker.size, sha: sha(c.image + t[1]) };
    if (st.variant === 'natywnie') return { name: t[0] + '_' + t[1] + '_linux_x86_64.tar.gz', kind: 'archiwum z oficjalnego wydania (' + c.src + ')', size: c.native.size, sha: sha(t[0] + t[1] + 'native') };
    return { name: 'połączenie z ' + (st.ext || 'usługą zewnętrzną'), kind: 'bez pobierania', size: 0, sha: null };
  }
  function optCards(name, list, value) {
    return '<div class="p20-opts">' + list.map(function (o) {
      return '<button class="p20-opt' + (o.v === value ? ' is-on' : '') + '" type="button" data-opt="' + name + '" data-v="' + o.v + '"' + (o.off ? ' aria-disabled="true" data-tip="' + esc(o.off) + '"' : '') + ' role="radio" aria-checked="' + (o.v === value) + '">' +
        '<span class="p20-opt-head">' + (o.icon ? icon(o.icon) : '') + '<b>' + esc(o.title) + '</b>' + (o.tag ? '<span class="p20-opt-tag">' + esc(o.tag) + '</span>' : '') + '<span class="p20-opt-dot"></span></span>' +
        (o.desc ? '<span class="p20-opt-desc">' + o.desc + '</span>' : '') + '</button>';
    }).join('') + '</div>';
  }
  function selectRow(label, name, opts, value, hint) {
    return '<label>' + esc(label) + '</label><select class="select" data-param="' + name + '" aria-label="' + esc(label) + '">' + opts.map(function (o) { return '<option value="' + o[0] + '"' + (o[0] === value ? ' selected' : '') + '>' + esc(o[1]) + '</option>'; }).join('') + '</select>' + (hint ? '<span class="pj-form-hint">' + hint + '</span>' : '');
  }
  function stepVariant(st) {
    var c = CATALOG[st.svc], s = svc(st.svc);
    return '<div class="p20-step-head"><h3>Jak uruchomić ' + esc(s.label) + '?</h3><p>' + esc(tools(s)) + '. Wersje są przypięte; ta sama wersja trafia do wyniku skanu jako dowód.</p></div>' +
      optCards('variant', [
        { v: 'docker', icon: 'package', title: 'Docker', tag: c.docker ? c.docker.size + ' MB' : null, desc: c.docker ? esc(c.docker.platforms) + '<br>obraz <span class="pj-key">' + esc(c.image) + '</span> przypięty skrótem SHA-256' : '', off: c.docker ? null : 'Brak obrazu' },
        { v: 'natywnie', icon: 'terminal', title: 'Natywnie', tag: c.native ? c.native.size + ' MB' : null, desc: c.native ? esc(c.native.platforms) + '<br>' + esc(c.native.note) + '; suma sprawdzana przed instalacją' : esc(c.nativeWhy), off: c.native ? null : c.nativeWhy },
        { v: 'zewnetrzny', icon: 'globe', title: 'Zewnętrzny', tag: c.external ? 'bez pobierania' : null, desc: c.external ? esc(c.external.note) : esc(c.externalWhy), off: c.external ? null : c.externalWhy }
      ], st.variant) +
      (offline && st.variant !== 'zewnetrzny' ? '<div class="p20-note">' + icon('wifi-off', 'icon-sm') + '<span>Tryb bez internetu: artefakt pochodzi z wczytanej paczki offline, a suma i podpis są sprawdzane tak samo.</span></div>' : '');
  }
  function stepNode(st) {
    if (st.variant === 'zewnetrzny') {
      return '<div class="p20-step-head"><h3>Adres usługi zewnętrznej</h3><p>TentaFlow wysyła zadania przez API usługi; wynik wraca w tym samym formacie co z mesh.</p></div>' +
        '<div class="pj-form"><label>Adres</label><input class="input" data-param="ext" value="' + esc(st.ext || (st.svc === 'dast-scanner' ? 'https://zap.solutio.pl:8090' : 'https://trivy.solutio.pl:4954')) + '" aria-label="Adres"><label>Token</label><input class="input" type="password" value="sekret-z-sejfu" aria-label="Token" autocomplete="off"><span class="pj-form-hint">Token trafia do sejfu ustawień, nie do logów.</span></div>';
    }
    return '<div class="p20-step-head"><h3>Na którym węźle mesh?</h3><p>Skany idą do dowolnego węzła z działającą usługą, jak zapytania do modeli. Kod nie opuszcza organizacji.</p></div>' +
      optCards('node', D.meshNodes.map(function (n) {
        var ni = NODE_INFO[n.id], why = nodeOk(st, n.id);
        return { v: n.id, icon: n.os === 'macOS' ? 'monitor' : 'server', title: n.label, tag: n.os, off: why, desc: esc(n.role) + (n.gpu ? ' · ' + esc(n.gpu) : '') + '<br>' + ni.cpu + ' rdzeni, wolne ' + ni.ram + ' GB RAM · Docker: ' + (ni.docker ? 'tak' : 'nie') + '<br><span class="pj-muted">' + esc(ni.note) + '</span>' };
      }), st.node);
  }
  function stepParams(st) {
    var out = '<div class="p20-step-head"><h3>Parametry</h3><p>Usługa uruchamia narzędzie w ograniczonym procesie i usuwa kopię kodu po skanie.</p></div><div class="pj-form p20-form">';
    if (st.svc === 'vuln-scanner') {
      out += '<label>Baza podatności</label>' + '<div>' + optCards('db', [{ v: 'harmonogram', icon: 'clock', title: 'Harmonogram', desc: 'codziennie o 06:00 z oficjalnych źródeł (trivy-db, grype-db, OSV)', off: offline ? 'Tryb bez internetu: tylko lustro wewnętrzne' : null }, { v: 'lustro', icon: 'server', title: 'Lustro wewnętrzne', desc: '<span class="pj-key">https://mirror.solutio.pl/vulndb/</span><br>dla instalacji bez internetu' }], st.db) + '</div>';
    } else if (st.svc === 'sast-scanner') {
      out += '<label>Zestaw reguł</label><div>' + optCards('rules', [
        { v: 'own', icon: 'shield-check', title: 'Reguły organizacji (własne)', tag: 'domyślnie', desc: 'repozytorium <span class="pj-key">security-rules</span> organizacji i katalog <span class="pj-key">.semgrep/</span> projektu; licencja bez ograniczeń' },
        { v: 'opengrep', icon: 'alert', title: 'opengrep-rules', tag: 'LGPL-2.1 z Commons Clause', desc: 'bez prawa sprzedaży, także jako płatnej usługi; do użytku wewnętrznego, nie do odsprzedaży, do potwierdzenia przez dział prawny' },
        { v: 'registry', icon: 'alert', title: 'Rejestr Semgrep', tag: 'Semgrep Rules License v1.0', desc: 'do użytku wewnętrznego, nie do odsprzedaży, do potwierdzenia przez dział prawny' }], st.rules) + '</div>';
    } else if (st.svc === 'sbom-generator') {
      out += selectRow('Generator', 'sbomGen', [['syft', 'syft 1.57.2 (domyślnie)'], ['cdxgen', 'cdxgen (tylko Docker)']], st.sbomGen, 'Formaty: CycloneDX 1.6 JSON (1.7 do wyboru) i SPDX 3.0.1 JSON; podpis cosign kluczem z sejfu.');
    } else if (st.svc === 'secret-scanner') {
      out += selectRow('Zakres', 'scope', [['push', 'każdy push + pełna historia na żądanie'], ['history', 'tylko pełna historia na żądanie']], st.scope, 'Wyjątki w pliku <span class="pj-key">.gitleaks.toml</span> w repozytorium.');
    } else if (st.svc === 'dast-scanner') {
      out += selectRow('Cel', 'dastTarget', [['test', 'tylko środowiska testowe wydań'], ['prod', 'produkcja klienta (wymaga zgody klienta)']], st.dastTarget, 'Skaner aplikacji nigdy nie trafia na produkcję klienta bez zgody.') +
        selectRow('Profil', 'dastProfile', [['baseline', 'baseline (pasywny, ok. 5 min)'], ['full', 'pełny (aktywny, do 60 min)']], st.dastProfile);
    }
    out += selectRow('CPU', 'cpu', [['1', '1 rdzeń'], ['2', '2 rdzenie'], ['4', '4 rdzenie']], st.cpu) + selectRow('Pamięć', 'mem', [['1', '1 GiB'], ['2', '2 GiB'], ['4', '4 GiB']], st.mem) +
      selectRow('Czas skanu', 'time', [['10', 'do 10 min'], ['30', 'do 30 min'], ['60', 'do 60 min']], st.time, 'Sieć: tylko repozytoria git' + (CATALOG[st.svc].db ? ' i źródło bazy podatności' : '') + '.') + '</div>';
    return out;
  }
  function stepSummary(st) {
    var s = svc(st.svc), a = artifactOf(st), n = node(st.node);
    var rows = [['Usługa', esc(s.label) + ' <span class="pj-key">' + s.id + '</span>'], ['Wariant', VAR[st.variant][0]], ['Węzeł', st.variant === 'zewnetrzny' ? esc(st.ext || 'adres z kroku 2') : '<span class="pj-key">' + esc(n.label) + '</span> ' + esc(n.os)],
      ['Wersje', s.tools.map(function (t) { return esc(t[0] + ' ' + t[1]); }).join(', ')], ['Artefakt', '<span class="pj-key">' + esc(a.name) + '</span><span class="pj-muted">' + esc(a.kind) + (a.size ? ', ' + a.size + ' MB' : '') + (offline ? ', z paczki offline' : '') + '</span>'],
      ['SHA-256', a.sha ? '<span class="p20-hash pj-key">' + a.sha + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + a.sha + '" data-copy-label="Suma SHA-256 skopiowana" aria-label="Kopiuj sumę">' + icon('copy') + '</button>' : '<span class="pj-muted">nie dotyczy</span>'],
      ['Limity', st.cpu + ' CPU, ' + st.mem + ' GiB, ' + st.time + ' min'], CATALOG[st.svc].db ? ['Baza', st.db === 'lustro' ? 'lustro wewnętrzne' : 'codziennie 06:00'] : null, st.svc === 'sast-scanner' ? ['Reguły', { opengrep: 'opengrep-rules (LGPL-2.1 z Commons Clause, do potwierdzenia przez dział prawny)', registry: 'Rejestr Semgrep (Semgrep Rules License, do potwierdzenia przez dział prawny)', own: 'reguły organizacji (własne)' }[st.rules]] : null].filter(Boolean);
    return '<div class="p20-step-head"><h3>Podsumowanie</h3><p>Brak albo niezgodność sumy przerywa instalację. Wersja i suma pochodzą z paczki wydania TentaFlow.</p></div>' +
      '<dl class="pj-props p20-summary">' + rows.map(function (r) { return '<dt>' + r[0] + '</dt><dd>' + r[1] + '</dd>'; }).join('') + '</dl>';
  }
  var PHASES = [['download', 'Pobieranie', 'download'], ['verify', 'Weryfikacja sumy SHA-256', 'shield-check'], ['start', 'Start usługi', 'play'], ['test', 'Test', 'flask']];
  function progressHtml(st) {
    return '<div class="p20-step-head"><h3>Instalacja: ' + esc(svc(st.svc).label) + '</h3><p>' + (st.variant === 'zewnetrzny' ? 'Połączenie z usługą zewnętrzną' : 'Węzeł ' + esc(st.node)) + ' · ' + VAR[st.variant][0] + '</p></div><div class="p20-phases">' +
      PHASES.map(function (p) { return '<div class="p20-phase" data-phase="' + p[0] + '" data-state="wait">' + icon(p[2]) + '<span class="cell-2"><b>' + p[1] + '</b><span class="cell-sub" data-phase-text>czeka</span></span><span class="pj-progress"><i style="--p:0"></i></span></div>'; }).join('') + '</div><div data-p20w="result"></div>';
  }
  function installTexts(st) {
    var a = artifactOf(st);
    return {
      download: function (p) { return a.size ? (offline ? 'z paczki offline · ' : '') + Math.round(a.size * p) + ' z ' + a.size + ' MB' : 'połączenie ' + Math.round(p * 100) + '%'; },
      verify: function (p) { return p < 1 ? 'liczenie sumy…' : a.sha ? 'zgodna: ' + shortSha(a.sha) : 'certyfikat TLS i token sprawdzone'; },
      start: function (p) { return p < 1 ? 'uruchamianie w ograniczonym procesie…' : 'działa, test zdrowia zaliczony'; },
      test: function (p) { return p < 1 ? 'próbny skan repozytorium testowego…' : { 'secret-scanner': 'gitleaks: 0 sekretów, 1,3 s', 'sast-scanner': 'opengrep: 2 znaleziska testowe wykryte, 4,8 s', 'dast-scanner': 'ZAP baseline: 3 alerty testowe, 52 s', 'vuln-scanner': 'trivy: znana podatność testowa wykryta, 3,1 s', 'sbom-generator': 'syft: SBOM 38 komponentów, 2,2 s' }[st.svc]; }
    };
  }
  // fills the phase rows of a window one by one (progress shown over time); reduced motion finishes at once
  function runPhases(phases, texts, onFinish, bd) {
    var i = 0, k = 0, timer = 0;
    function paint(phase, p, state) {
      var el = bd.querySelector('[data-phase="' + phase + '"]');
      if (!el) return;
      el.setAttribute('data-state', state);
      el.querySelector('.pj-progress > i').style.setProperty('--p', p);
      el.querySelector('[data-phase-text]').textContent = texts[phase](p);
    }
    function finish() { clearInterval(timer); phases.forEach(function (p) { paint(p[0], 1, 'done'); }); onFinish(); }
    if (reduce) { finish(); return function () {}; }
    timer = setInterval(function () {
      var ph = phases[i][0];
      k = Math.min(1, k + (ph === 'download' ? 0.14 : 0.34));
      paint(ph, k, k >= 1 ? 'done' : 'run');
      if (k >= 1) { i++; k = 0; if (i >= phases.length) finish(); }
    }, 170);
    return function () { clearInterval(timer); };
  }
  function runInstall(st, bd, onDone) {
    var s = svc(st.svc);
    if (st.add) return runPhases(PHASES, installTexts(st), function () {
      (EXTRA[s.id] = EXTRA[s.id] || []).push({ node: st.node, variant: st.variant });
      render(); onDone();
    }, bd);
    s.state = 'instaluje';
    render();
    return runPhases(PHASES, installTexts(st), function () {
      s.state = 'dziala'; s.node = st.variant === 'zewnetrzny' ? 'zewnętrzny' : st.node; s.variant = st.variant; s.lastUsed = D.NOW;
      if (CATALOG[st.svc].db) s.db = D.NOW;
      syncFacts();
      render();
      onDone();
    }, bd);
  }
  function syncFacts() {
    var f = D.facts.services;
    f.running = S.filter(function (x) { return x.state === 'dziala'; }).length;
    f.missing = S.filter(function (x) { return x.state !== 'dziala' && !x.optional; }).length;
    PJ.bind();
  }
  function openWizard(queue, opts) {
    queue = queue.filter(function (id) { return svc(id); });
    if (!queue.length) return null;
    var st = defaults(queue[0], opts), stop = null, done = false;
    var titleOf = function () { return (opts && opts.move ? 'Przenieś: ' : opts && opts.add ? 'Druga instancja: ' : 'Instalacja usługi: ') + svc(st.svc).label; };
    var w = PJ.window({ title: titleOf(), icon: 'services', size: 'lg',
      body: '<div class="stepper p20-stepper">' + ['Wariant', 'Węzeł mesh', 'Parametry', 'Podsumowanie'].map(function (l, i) { return (i ? '<div class="line"></div>' : '') + '<div class="step" data-st="' + (i + 1) + '"><span class="n">' + (i + 1) + '</span>' + l + '</div>'; }).join('') +
        (queue.length > 1 ? '<span class="p20-queue">' + icon('list', 'icon-sm') + 'kolejka: ' + queue.map(function (id) { return esc(svc(id).label); }).join(', ') + '</span>' : '') + '</div><div class="p20-wbody" data-p20w="body"></div>',
      foot: '<span class="p20-foot-hint" data-p20w="hint"></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-p20w="cancel">Anuluj</button><button class="btn" type="button" data-p20w="back">' + icon('chevron-l') + 'Wstecz</button><button class="btn btn-primary" type="button" data-p20w="next">Dalej' + icon('chevron-r') + '</button>',
      onOpen: function (bd) {
        var body = bd.querySelector('[data-p20w="body"]'), next = bd.querySelector('[data-p20w="next"]'), back = bd.querySelector('[data-p20w="back"]'), cancel = bd.querySelector('[data-p20w="cancel"]'), hint = bd.querySelector('[data-p20w="hint"]');
        function paint() {
          bd.querySelectorAll('.p20-stepper .step').forEach(function (s) { var n = +s.getAttribute('data-st'); s.classList.toggle('active', n === st.step); s.classList.toggle('done', n < st.step || st.step === 5); });
          bd.querySelector('.window-title').lastChild.textContent = titleOf();
          back.hidden = st.step === 1 || st.step === 5;
          if (st.step === 5) return;
          body.innerHTML = [stepVariant, stepNode, stepParams, stepSummary][st.step - 1](st);
          next.innerHTML = st.step === 4 ? icon('download') + (st.variant === 'zewnetrzny' ? 'Połącz' : 'Zainstaluj') : 'Dalej' + icon('chevron-r');
          var a = artifactOf(st);
          hint.textContent = st.step === 4 ? '' : VAR[st.variant][0] + (a.size ? ' · do pobrania ' + a.size + ' MB' : '') + (st.variant !== 'zewnetrzny' ? ' · węzeł ' + st.node : '');
        }
        function install() {
          st.step = 5;
          bd.querySelectorAll('.p20-stepper .step').forEach(function (s) { s.classList.remove('active'); s.classList.add('done'); });
          back.hidden = true; next.hidden = true; cancel.textContent = 'Ukryj';
          hint.textContent = 'Instalacja trwa w tle; postęp widać też na kafelku.';
          body.innerHTML = progressHtml(st);
          stop = runInstall(st, bd, function () {
            done = true;
            var rest = queue.slice(queue.indexOf(st.svc) + 1), s = svc(st.svc);
            if (st.add) { bd.querySelector('[data-p20w="result"]').innerHTML = '<div class="pj-box p20-ok"><div class="pj-box-title">' + icon('check-circle') + s.label + ' działa także na ' + esc(st.node) + '</div><div class="pj-box-text">Skany idą do dowolnego węzła z działającą usługą. Teraz da się odinstalować jedną z instancji bez utraty skanów w projektach ' + esc(USED_BY.join(', ')) + '.</div></div>'; cancel.textContent = 'Gotowe'; hint.textContent = ''; PJ.toast(s.label + ' działa także na ' + st.node + ' (' + VAR[st.variant][0] + '), test zaliczony', { icon: 'check-circle', undo: function () { EXTRA[s.id] = (EXTRA[s.id] || []).filter(function (i) { return i.node !== st.node; }); render(); } }); return; }
            bd.querySelector('[data-p20w="result"]').innerHTML = '<div class="pj-box p20-ok"><div class="pj-box-title">' + icon('check-circle') + s.label + ' działa' + (st.variant === 'zewnetrzny' ? '' : ' na ' + esc(st.node)) + '</div><div class="pj-box-text">Projekty z modułem Bezpieczeństwo (' + esc(USED_BY.join(', ')) + ') zaczną z niej korzystać przy następnym push.</div></div>';
            cancel.textContent = 'Gotowe';
            hint.textContent = '';
            if (rest.length) { next.hidden = false; next.innerHTML = 'Dalej: ' + esc(svc(rest[0]).label) + icon('chevron-r'); next.setAttribute('data-next', rest[0]); }
            PJ.toast('Usługa ' + s.label + ' zainstalowana' + (st.variant === 'zewnetrzny' ? ' (zewnętrzna)' : ' na ' + st.node) + ', test zaliczony', { icon: 'check-circle' });
          });
        }
        body.addEventListener('click', function (e) {
          var o = e.target.closest('[data-opt]');
          if (!o) return;
          if (o.getAttribute('aria-disabled') === 'true') { PJ.toast(o.getAttribute('data-tip'), { tone: 'info', icon: 'lock' }); return; }
          st[o.getAttribute('data-opt')] = o.getAttribute('data-v');
          if (o.getAttribute('data-opt') === 'variant' && nodeOk(st, st.node)) st.node = D.meshNodes.filter(function (n) { return !nodeOk(st, n.id); })[0].id;
          paint();
        });
        body.addEventListener('change', function (e) { var p = e.target.getAttribute('data-param'); if (p) st[p] = e.target.value; });
        body.addEventListener('input', function (e) { var p = e.target.getAttribute('data-param'); if (p) st[p] = e.target.value; });
        back.addEventListener('click', function () { st.step = Math.max(1, st.step - 1); paint(); });
        next.addEventListener('click', function () {
          if (next.hasAttribute('data-next')) { var id = next.getAttribute('data-next'); next.removeAttribute('data-next'); st = defaults(id); done = false; cancel.textContent = 'Anuluj'; paint(); return; }
          if (st.step < 4) { if (st.step === 2 && st.variant !== 'zewnetrzny' && nodeOk(st, st.node)) { PJ.toast('Wybierz węzeł zgodny z wariantem', { tone: 'warn' }); return; } st.step++; paint(); return; }
          if (st.step === 4) install();
        });
        cancel.addEventListener('click', function () {
          if (st.step === 5 && !done) { w.close(); PJ.toast('Instalacja ' + svc(st.svc).label + ' trwa w tle', { tone: 'info' }); return; }
          w.close();
        });
        paint();
      } });
    return w;
  }

  // =============================================================================
  // View: Tryb CI (same tools in the same pinned versions, results sent with the project token)
  // =============================================================================
  var ci = { project: 'nextapp', flavor: 'gitlab' };
  var TOKENS = { nextapp: 'tfp_na_8c41••••••••3f9c', tentaflow: 'tfp_tf_2be7••••••••91a0' };
  function ver(id, tool) { var s = svc(id), t = s.tools.filter(function (x) { return x[0] === tool; })[0]; return t ? t[1] : s.tools[0][1]; }
  function img(id) { var s = svc(id); return CATALOG[id].image + ':' + s.tools[0][1] + '@sha256:' + sha(CATALOG[id].image + s.tools[0][1]); }
  var JOBS = [
    ['sbom', 'sbom-generator', 'syft', 'syft dir:. -o cyclonedx-json=sbom.cdx.json', 'sbom.cdx.json'],
    ['podatnosci', 'vuln-scanner', 'trivy', 'trivy fs --format sarif --output trivy.sarif .\nosv-scanner scan source -r . --format sarif --output osv.sarif || true', 'trivy.sarif osv.sarif'],
    ['sekrety', 'secret-scanner', 'gitleaks', 'gitleaks git --report-format sarif --report-path gitleaks.sarif .', 'gitleaks.sarif'],
    ['analiza-kodu', 'sast-scanner', 'opengrep', 'opengrep scan --config /rules/org-rules --sarif --output opengrep.sarif .', 'opengrep.sarif']
  ];
  // every SARIF file says which tool and version made it (osv.sarif from osv-scanner, not from the job's main tool)
  function upload(files, toolVer, indent, envTok, svc) {
    return files.split(' ').map(function (f) { var tv = /^osv/.test(f) ? 'osv-scanner ' + ver(svc, 'osv-scanner') : toolVer; return indent + 'curl --fail -sS -H "Authorization: Bearer ' + envTok + '" -F "file=@' + f + '" -F "tool=' + tv + '" "$TF_URL/v1/projects/$TF_PROJECT/security/results"'; }).join('\n');
  }
  function gitlabYaml() {
    var out = '# TentaFlow - skany bezpieczeństwa w CI (Tryb CI)\n# Te same obrazy i wersje co usługi w Serwisach; wynik idzie do projektu tokenem TENTAFLOW_TOKEN\n# (zmienna CI/CD typu masked i protected).\nvariables:\n  TF_URL: "https://tentaflow.solutio.pl"\n  TF_PROJECT: "' + ci.project + '"\n\nstages: [security]\n';
    JOBS.forEach(function (j) {
      var tv = j[2] + ' ' + ver(j[1], j[2]);
      out += '\n' + j[0] + ':\n  stage: security\n  image: ' + img(j[1]) + '\n' + (j[0] === 'sekrety' ? '  variables:\n    GIT_DEPTH: "0"\n' : '') + '  script:\n' + j[3].split('\n').map(function (l) { return '    - ' + l; }).join('\n') + '\n' + upload(j[4], tv, '    - ', '$TENTAFLOW_TOKEN', j[1]) + '\n';
    });
    return out;
  }
  function githubYaml() {
    var out = '# TentaFlow - skany bezpieczeństwa w CI (Tryb CI)\n# Te same obrazy i wersje co usługi w Serwisach; sekret repozytorium TENTAFLOW_TOKEN.\nname: tentaflow-security\non: [push, pull_request]\npermissions:\n  contents: read\nenv:\n  TF_URL: https://tentaflow.solutio.pl\n  TF_PROJECT: ' + ci.project + '\n\njobs:\n';
    JOBS.forEach(function (j) {
      var tv = j[2] + ' ' + ver(j[1], j[2]);
      out += '  ' + j[0] + ':\n    runs-on: ubuntu-24.04\n    container: ' + img(j[1]) + '\n    steps:\n      - uses: actions/checkout@v5\n' + (j[0] === 'sekrety' ? '        with:\n          fetch-depth: 0\n' : '') +
        '      - run: |\n' + j[3].split('\n').map(function (l) { return '          ' + l; }).join('\n') + '\n      - env:\n          TENTAFLOW_TOKEN: ${{ secrets.TENTAFLOW_TOKEN }}\n        run: |\n' + upload(j[4], tv, '          ', '$TENTAFLOW_TOKEN', j[1]) + '\n';
    });
    return out;
  }
  function codeHtml(text) {
    return esc(text).split('\n').map(function (l) {
      if (/^\s*#/.test(l)) return '<span class="c">' + l + '</span>';
      return l.replace(/^(\s*-?\s*)([a-zA-Z_][\w-]*):/, '$1<span class="k">$2</span>:').replace(/(sha256:)([0-9a-f]{64})/g, '$1<span class="h">$2</span>').replace(/(\$\{\{[^}]+\}\}|\$[A-Z_]+)/g, '<span class="v">$1</span>');
    }).join('\n');
  }
  function currentYaml() { return ci.flavor === 'gitlab' ? gitlabYaml() : githubYaml(); }
  function renderCi() {
    var rows = S.filter(function (s) { return !s.optional; }).map(function (s) { var h = sha(CATALOG[s.id].image + s.tools[0][1]); return '<tr><td><b>' + esc(s.label) + '</b><span class="p20-digest" title="sha256:' + h + '">sha256:' + h.slice(0, 10) + '</span></td><td>' + s.tools.map(function (t) { return '<span class="p20-tool">' + esc(t[0]) + ' <b>' + esc(t[1]) + '</b></span>'; }).join('') + '</td><td>' + (s.state === 'dziala' ? PJ.st('ok', 'też w mesh') : PJ.st('muted', 'tylko CI')) + '</td></tr>'; }).join('');
    host('ci').innerHTML = '<div class="p20-inner p20-ci">' +
      '<div class="p20-ci-side"><div class="p20-card"><div class="pj-sec-title">' + icon('info') + 'Tryb CI</div><p class="p20-p">Pipeline uruchamia te same narzędzia w tych samych wersjach i wysyła wynik do TentaFlow tokenem projektu. Wynik z CI i ze skanu w mesh są nie do odróżnienia w dowodach.</p>' +
      '<div class="pj-form p20-ci-form"><label>Projekt</label><select class="select" data-ci="project" aria-label="Projekt">' + ['nextapp', 'tentaflow'].map(function (id) { return '<option value="' + id + '"' + (id === ci.project ? ' selected' : '') + '>' + esc(D.project(id).name) + '</option>'; }).join('') + '</select>' +
      '<label>Token</label><span class="p20-token"><span class="pj-key">' + esc(TOKENS[ci.project]) + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(TOKENS[ci.project]) + '" data-copy-label="Token skopiowany: wklej jako TENTAFLOW_TOKEN" aria-label="Kopiuj token" data-tip="Kopiuj token">' + icon('copy') + '</button><button class="pj-icon-btn is-sm" type="button" data-p20="token-new" aria-label="Wygeneruj nowy token" data-tip="Wygeneruj nowy token">' + icon('refresh') + '</button></span>' +
      '<span class="pj-form-hint">Zakres tokenu: tylko wysyłanie wyników skanów do ' + esc(D.project(ci.project).name) + '.</span></div></div>' +
      '<div class="p20-card"><div class="pj-sec-title">' + icon('package') + 'Przypięte wersje</div><table class="pj-matrix p20-pins"><thead><tr><th>Usługa i obraz</th><th>Narzędzia</th><th></th></tr></thead><tbody>' + rows + '</tbody></table></div></div>' +
      '<div class="p20-code"><div class="p20-code-head"><div class="segmented" role="group" aria-label="Dostawca CI"><button type="button" data-flavor="gitlab"' + (ci.flavor === 'gitlab' ? ' class="active"' : '') + '>' + icon('repo') + '.gitlab-ci.yml</button><button type="button" data-flavor="github"' + (ci.flavor === 'github' ? ' class="active"' : '') + '>' + icon('git') + 'GitHub Actions</button></div>' +
      '<span class="pj-key p20-code-file">' + (ci.flavor === 'gitlab' ? '.gitlab-ci.yml' : '.github/workflows/tentaflow-security.yml') + '</span><span class="pj-spacer"></span><button class="btn btn-sm" type="button" data-p20="copy-yaml">' + icon('copy') + 'Kopiuj</button></div>' +
      '<pre class="p20-pre" tabindex="0" aria-label="Fragment konfiguracji CI">' + codeHtml(currentYaml()) + '</pre></div></div>';
  }

  // =============================================================================
  // View: Bez internetu (offline bundle, mirror of the vulnerability databases)
  // =============================================================================
  var mirror = { synced: '2026-12-03T05:40', running: false };
  var BUNDLE = 'tentaflow-security-tools-2026.12.tar.zst';
  function renderOffline() {
    var dbs = [['trivy-db', 'v2', '71 MB'], ['trivy-java-db', 'v1', '742 MB'], ['grype-db', 'v6', '256 MB'], ['OSV (wszystkie ekosystemy)', 'zrzut', '1,2 GB']];
    host('offline').innerHTML = '<div class="p20-inner p20-off">' +
      '<div class="p20-card p20-mode"><div class="cell-2"><b>Tryb bez internetu</b><span>Usługi pobierają artefakty z wczytanej paczki, a bazy podatności tylko z lustra wewnętrznego.</span></div><button class="toggle' + (offline ? ' on' : '') + '" type="button" role="switch" aria-checked="' + offline + '" data-p20="offline" aria-label="Tryb bez internetu"></button></div>' +
      '<div class="p20-off-grid"><div class="p20-card"><div class="pj-sec-title">' + icon('server') + 'Lustro bazy podatności<span class="pj-spacer"></span>' + PJ.st(mirror.running ? 'info busy' : 'ok', mirror.running ? 'synchronizacja' : 'aktualne') + '</div>' +
      '<dl class="pj-props"><dt>Adres</dt><dd><span class="pj-key">https://mirror.solutio.pl/vulndb/</span></dd><dt>Źródło</dt><dd>brama z dostępem do internetu, raz dziennie</dd><dt>Ostatnio</dt><dd>' + F.dt(mirror.synced) + '</dd><dt>Czyta</dt><dd>Skaner podatności na <span class="pj-key">helios</span> o 06:00</dd></dl>' +
      '<table class="pj-matrix"><thead><tr><th>Baza</th><th>Format</th><th>Rozmiar</th></tr></thead><tbody>' + dbs.map(function (d) { return '<tr><td><b>' + d[0] + '</b></td><td>' + d[1] + '</td><td>' + d[2] + '</td></tr>'; }).join('') + '</tbody></table>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p20="mirror-sync"' + (mirror.running ? ' aria-disabled="true" data-tip="Synchronizacja w toku"' : '') + '>' + icon('refresh') + 'Synchronizuj teraz</button><button class="btn btn-sm btn-ghost" type="button" data-p20="mirror-src">' + icon('edit') + 'Zmień adres</button></div></div>' +
      '<div class="p20-card"><div class="pj-sec-title">' + icon('wifi-off') + 'Instalacja bez internetu</div><ol class="p20-steps">' +
      '<li><b>Pobierz paczkę na komputerze z internetem</b><span><span class="pj-key">' + BUNDLE + '</span>, 1,9 GB: obrazy i binarki wszystkich usług w wersjach przypiętych w wydaniu TentaFlow, podpis cosign.</span><span class="p20-hashrow">sha256 <span class="pj-key p20-hash">' + sha(BUNDLE) + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + sha(BUNDLE) + '" data-copy-label="Suma paczki skopiowana" aria-label="Kopiuj sumę">' + icon('copy') + '</button></span></li>' +
      '<li><b>Wczytaj paczkę w TentaFlow</b><span>Suma i podpis są sprawdzane przed rozpakowaniem; niezgodność przerywa wczytanie.</span></li>' +
      '<li><b>Zainstaluj usługi kreatorem</b><span>Kreator bierze artefakty z paczki zamiast z internetu, a Skaner podatności dostaje lustro jako źródło bazy.</span></li></ol></div></div></div>';
  }
  function mirrorSync() {
    if (mirror.running) return;
    mirror.running = true; renderOffline();
    function done() { mirror.running = false; var was = mirror.synced; mirror.synced = D.NOW; renderOffline(); PJ.toast('Lustro zsynchronizowane: 4 bazy, zmiany 38 MB', { undo: function () { mirror.synced = was; renderOffline(); } }); }
    if (reduce) done(); else setTimeout(done, 1200);
  }
  function loadBundle() {
    var w = PJ.window({ title: 'Wczytaj paczkę offline', icon: 'upload', size: 'sm',
      body: '<div class="p20-bundle">' + icon('archive') + '<span class="cell-2"><b>' + BUNDLE + '</b><span class="cell-sub">1,9 GB · podpis cosign · sha256 ' + shortSha(sha(BUNDLE)) + '</span></span></div><p>Paczka zostanie sprawdzona (suma SHA-256 i podpis), a potem rozpakowana do magazynu artefaktów węzła <span class="pj-key">helios</span>.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p20w="load">' + icon('shield-check') + 'Sprawdź i wczytaj</button>',
      onOpen: function (bd) { bd.querySelector('[data-p20w="load"]').addEventListener('click', function () { w.close(); offline = true; render(); PJ.toast('Paczka wczytana: suma i podpis zgodne. Kreator użyje jej artefaktów', { icon: 'shield-check', action: missing().length ? { label: 'Zainstaluj brakujące', run: function () { openWizard(missing().map(function (s) { return s.id; })); } } : undefined }); }); } });
    return w;
  }

  // =============================================================================
  // Toolbar, views, events
  // =============================================================================
  function renderPrimary() {
    var m = missing(), html = '', meta = '';
    if (view === 'katalog') {
      html = m.length ? '<button class="btn btn-primary" type="button" data-p20="install-missing">' + icon('download') + '<span class="pj-btn-text">Zainstaluj brakujące (' + m.length + ')</span></button>' : '';
      var req = S.filter(function (x) { return !x.optional; });
      meta = req.filter(function (x) { return x.state === 'dziala'; }).length + ' z ' + req.length + ' wymaganych działa · ' + (S.length - req.length) + ' opcjonalna';
    } else if (view === 'ci') meta = 'te same wersje co w mesh';
    else html = '<button class="btn btn-primary" type="button" data-p20="bundle">' + icon('upload') + '<span class="pj-btn-text">Wczytaj paczkę offline</span></button>';
    q('primary').innerHTML = html;
    q('meta').innerHTML = (offline ? '<span class="p20-offline-chip">' + icon('wifi-off', 'icon-sm') + 'bez internetu</span> ' : '') + meta;
  }
  var query = '';
  function applySearch() {
    var f = PJ.fold(query.trim());
    host('katalog').querySelectorAll('[data-search]').forEach(function (n) { n.hidden = !!f && PJ.fold(n.getAttribute('data-search')).indexOf(f) < 0; });
  }
  function render() {
    if (view === 'katalog') renderCatalog(); else if (view === 'ci') renderCi(); else renderOffline();
    renderPrimary();
    PJ.hydrate(host(view));
  }
  function showView(v) {
    view = v;
    VIEWS.forEach(function (x) { host(x).hidden = x !== v; });
    q('views').querySelectorAll('[data-view]').forEach(function (b) { var on = b.getAttribute('data-view') === v; b.classList.toggle('active', on); b.setAttribute('aria-pressed', String(on)); });
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { var k = a.getAttribute('data-scene-set'); a.classList.toggle('active', ['kreator', 'aktualizuj', 'odinstaluj'].indexOf(sc.scene) >= 0 && v === 'katalog' ? k === sc.scene : k === v); });
    q('searchbox').hidden = v !== 'katalog';
    PJ.ctx(null);
    render();
  }
  q('views').addEventListener('click', function (e) { var b = e.target.closest('[data-view]'); if (b) showView(b.getAttribute('data-view')); });
  q('search').addEventListener('input', function (e) { query = e.target.value; applySearch(); });
  doc.addEventListener('change', function (e) { if (e.target.getAttribute && e.target.getAttribute('data-ci') === 'project') { ci.project = e.target.value; renderCi(); } });
  doc.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || !t.closest('.app')) return;
    if ((n = t.closest('[data-cat]'))) {
      var cat = n.getAttribute('data-cat');
      if (cat === 'Bezpieczeństwo') { showView('katalog'); return; }
      PJ.toast('Kategoria „' + (cat === 'all' ? 'Wszystkie' : cat) + '” to reszta katalogu usług (silniki LLM, mowa, wizja…); ten mockup pokazuje Bezpieczeństwo', { tone: 'info' });
      return;
    }
    if ((n = t.closest('[data-install]'))) { openWizard([n.getAttribute('data-install')]); return; }
    if ((n = t.closest('[data-p20-update]'))) { updateWindow(svc(n.getAttribute('data-p20-update'))); return; }
    if ((n = t.closest('[data-svc-open]'))) { svcCtx(svc(n.getAttribute('data-svc-open'))); return; }
    if ((n = t.closest('.p20-tile')) && !t.closest('button, a, [data-menu]')) { svcCtx(svc(n.getAttribute('data-svc'))); return; }
    if ((n = t.closest('[data-flavor]'))) { ci.flavor = n.getAttribute('data-flavor'); renderCi(); return; }
    if ((n = t.closest('[data-p20]'))) {
      if (n.getAttribute('aria-disabled') === 'true') return;
      var what = n.getAttribute('data-p20');
      if (what === 'install-missing') openWizard(missing().map(function (s) { return s.id; }));
      else if (what === 'copy-yaml') PJ.copy(currentYaml(), (ci.flavor === 'gitlab' ? '.gitlab-ci.yml' : 'Workflow GitHub Actions') + ' skopiowany (' + D.project(ci.project).name + ')');
      else if (what === 'token-new') { var old = TOKENS[ci.project]; TOKENS[ci.project] = 'tfp_' + (D.project(ci.project).key || 'pr').toLowerCase() + '_' + sha(D.NOW + ci.project).slice(0, 4) + '••••••••' + sha(ci.project).slice(0, 4); renderCi(); PJ.toast('Nowy token ' + D.project(ci.project).name + '. Stary działa jeszcze 24 h; zaktualizuj zmienną CI', { undo: function () { TOKENS[ci.project] = old; renderCi(); } }); }
      else if (what === 'offline') { offline = !offline; render(); PJ.toast(offline ? 'Tryb bez internetu: artefakty z paczki, bazy z lustra' : 'Tryb z internetem: artefakty z oficjalnych wydań', { undo: function () { offline = !offline; render(); } }); }
      else if (what === 'mirror-sync') mirrorSync();
      else if (what === 'mirror-src') PJ.window({ title: 'Adres lustra', icon: 'server', size: 'sm', body: '<div class="pj-form"><label>Adres</label><input class="input" value="https://mirror.solutio.pl/vulndb/" aria-label="Adres lustra"><span class="pj-form-hint">Skaner sprawdza podpis baz pobranych z lustra.</span></div>', foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-window-close data-toast="Adres lustra zapisany" data-toast-undo>Zapisz</button>' });
      else if (what === 'bundle') loadBundle();
      else if (what === 'nodes') PJ.window({ title: 'Nody mesh', icon: 'cpu', size: 'sm', body: D.meshNodes.map(function (m) { var ni = NODE_INFO[m.id]; return '<div class="p20-run">' + icon(m.os === 'macOS' ? 'monitor' : 'server') + '<span class="cell-2"><span class="cell-title">' + esc(m.label) + ' <span class="pj-muted">' + esc(m.os) + '</span></span><span class="cell-sub">' + esc(m.role) + ' · ' + ni.cpu + ' rdzeni, wolne ' + ni.ram + ' GB · Docker: ' + (ni.docker ? 'tak' : 'nie') + '</span></span>' + PJ.st(m.online ? 'ok' : 'bad', m.online ? 'online' : 'offline') + '</div>'; }).join('') });
    }
  });

  // =============================================================================
  // Odinstaluj: the shared effects window; blocked when the service is the only one for the module Bezpieczeństwo of some projects
  // =============================================================================
  function uninstallWindow(s, nodeId) {
    var inst = instances(s), me = inst.filter(function (i) { return i.node === nodeId; })[0] || inst[0], others = inst.filter(function (i) { return i !== me; });
    var projects = securityProjects(), c = CATALOG[s.id], n = node(me.node);
    var blocked = !s.optional && !others.length && projects.length > 0;
    var size = me.variant === 'docker' ? c.docker.size : me.variant === 'natywnie' && c.native ? c.native.size : 0;
    var kicker = esc(me.node) + (n ? ' · ' + esc(n.os) : '') + ' · ' + variantName(me.variant) + ' · ' + esc(tools(s));
    var projectLines = projects.map(function (p) {
      var lines = D.linesOf ? D.linesOf(p.id).map(function (l) { return l.id; }) : [];
      return ['folder', esc(p.name) + ' · moduł Bezpieczeństwo', (s.id === 'vuln-scanner' ? 'skany podatności przy każdym push i codziennie wydań wspieranych' : s.id === 'sbom-generator' ? 'SBOM i podpis każdego kandydata wydania' : 'skany przy każdym push') + (lines.length ? ' (linie ' + lines.join(', ') + ')' : '')];
    });
    if (blocked) return PJ.impactWindow({ title: 'Odinstalować ' + s.label + '?', icon: s.icon, name: s.label + ' na ' + me.node, kicker: kicker,
      blocks: ['To jedyna instancja usługi „' + s.label + '” w mesh, a moduł Bezpieczeństwo w ' + projects.length + ' ' + PJ.plural(projects.length, 'projekcie', 'projektach', 'projektach') + ' (' + projects.map(function (p) { return p.name; }).join(', ') + ') jej wymaga. Bez niej projekty nie zrobią skanów, a bramka bezpieczeństwa wydań nie przejdzie. Najpierw zainstaluj usługę na innym węźle albo wyłącz moduł w tych projektach.'],
      blockTitle: 'Odinstalowanie zablokowane', blockTip: 'Usługa jest jedyna dla modułu Bezpieczeństwo w ' + projects.map(function (p) { return p.name; }).join(', '),
      goneTitle: 'Projekty, które straciłyby skany', goneIcon: 'folder',
      gone: projectLines.concat([['shield-check', 'Bramka bezpieczeństwa wydań', 'np. NextApp 2.5.0 (15.12): brak skanu kandydata = bramka nie przejdzie']]),
      stays: [['file-text', 'Wyniki dotychczasowych skanów i SBOM', 'zostają w projektach jako dowód (wersja narzędzia w wyniku)']],
      extra: '<div class="pj-box"><div class="pj-box-title">' + icon('server') + 'Jak odblokować</div><div class="pj-box-text">Zainstaluj drugą instancję na innym węźle mesh (' + D.meshNodes.filter(function (m) { return m.id !== me.node; }).map(function (m) { return m.label + ', ' + m.os; }).join('; ') + '). Skany pójdą do niej, a tę da się wtedy odinstalować.</div>' +
        '<div class="pj-box-acts"><a class="btn btn-sm" href="p04-ustawienia.html?scene=moduly">' + icon('settings') + 'Moduły projektu</a></div></div>',
      confirm: 'Odinstaluj', confirmIcon: 'trash', alt: { label: 'Zainstaluj na innym węźle', icon: 'server', run: function () { openWizard([s.id], { add: true }); } } });
    return PJ.impactWindow({ title: 'Odinstalować ' + s.label + (others.length ? ' z ' + me.node : '') + '?', icon: s.icon, name: s.label + ' na ' + me.node, kicker: kicker,
      gone: [['package', (me.variant === 'docker' ? 'Kontener i obraz' : 'Pliki usługi') + ' na węźle ' + esc(me.node), size ? size + ' MB' : 'bez plików lokalnych'],
        c.db ? ['database', 'Lokalne bazy podatności', 'ok. 1,1 GB; ' + (others.length ? 'druga instancja ma własne' : 'pobiorą się przy ponownej instalacji') + ''] : null].filter(Boolean),
      stays: (others.length ? [['server', 'Skany idą do ' + others.map(function (i) { return i.node + ' (' + variantName(i.variant) + ')'; }).join(', '), 'projekty ' + projects.map(function (p) { return p.name; }).join(', ') + ' nie tracą skanów']] : [['info', 'Usługa jest opcjonalna', 'projekty nie wymagają jej do skanów']])
        .concat([['file-text', 'Wyniki dotychczasowych skanów i SBOM', 'zostają w projektach jako dowód'], ['settings', 'Konfiguracja usługi', 'do ponownej instalacji tym samym kreatorem']]),
      undo: 'Toast „Cofnij” instaluje usługę ponownie na tym samym węźle z tą samą wersją i sumą SHA-256.',
      confirm: 'Odinstaluj z ' + me.node, confirmIcon: 'trash',
      onConfirm: function () {
        var wasExtra = (EXTRA[s.id] || []).slice(), was = { state: s.state, node: s.node, variant: s.variant };
        if (me.node === s.node) {
          if (others.length) { var nx = EXTRA[s.id].shift(); s.node = nx.node; s.variant = nx.variant; }
          else { s.state = s.optional ? 'brak' : 'brak'; s.node = null; s.variant = null; }
        } else EXTRA[s.id] = (EXTRA[s.id] || []).filter(function (i) { return i.node !== me.node; });
        syncFacts(); render(); PJ.ctx(null);
        PJ.toast(s.label + ' odinstalowana z ' + me.node + (others.length ? '; skany idą do ' + others.map(function (i) { return i.node; }).join(', ') : ''), { icon: 'trash', undo: function () { EXTRA[s.id] = wasExtra; s.state = was.state; s.node = was.node; s.variant = was.variant; syncFacts(); render(); } });
      } });
  }

  // =============================================================================
  // Aktualizuj: the tool's changelog and new SHA-256, scan results before and after on the last release, Security approval, rollout
  // =============================================================================
  var UP_PHASES = [['download', 'Pobieranie', 'download'], ['verify', 'Weryfikacja sumy SHA-256 i podpisu', 'shield-check'], ['start', 'Przełączenie na nową wersję', 'refresh'], ['test', 'Próbny skan', 'flask']];
  function updateWindow(s) {
    var u = UPDATES[s.id];
    if (!u || u.done) { PJ.toast('Przypięte wersje ' + tools(s) + ' są najnowsze', { tone: 'info' }); return null; }
    var c = CATALOG[s.id], inst = instances(s);
    var st = { step: 1, rel: '2.4.3', when: 'teraz', approval: u.state === 'zaplanowana' ? 'ok' : u.state };
    var oldSha = sha(s.id + u.tool + u.from), newSha = sha(s.id + u.tool + u.to), artifact = (s.variant === 'docker' ? c.image + ':' + u.to : u.tool + '_' + u.to + '_linux_x86_64.tar.gz');
    var RELS = [['2.4.3', 'NextApp 2.4.3', 'ostatnie wydane, u klientów'], ['2.5.0-rc.2', 'NextApp 2.5.0-rc.2', 'kandydat, wydanie 15.12']];
    function findingsFor(v) { var line = v.slice(0, 3); return D.findings.filter(function (f) { return /trivy|osv|grype/.test(f.source) && (f.lines || []).indexOf(line) >= 0; }); }
    function stepChanges() {
      return '<div class="p20-step-head"><h3>' + esc(u.tool) + ' ' + esc(u.from) + ' → ' + esc(u.to) + (u.example ? ' <span class="st muted no-dot" data-tip="Wersja przykładowa w makiecie: najnowsze opublikowane trivy to 0.77.0 (01.12.2026)">przykład</span>' : '') + '</h3><p>Nowa wersja przypięta w paczce wydania TentaFlow (jeden plik wersji platformy). Wariant ' + variantName(s.variant) + ' na ' + inst.map(function (i) { return i.node; }).join(', ') + '.</p></div>' +
        '<dl class="pj-props p20-summary"><dt>Artefakt</dt><dd><span class="pj-key">' + esc(artifact) + '</span><span class="pj-muted">' + esc(c.src.replace('trivy', u.tool)) + '</span></dd>' +
        '<dt>SHA-256 teraz</dt><dd><span class="p20-hash pj-key is-old">' + oldSha + '</span></dd>' +
        '<dt>SHA-256 nowa</dt><dd><span class="p20-hash pj-key">' + newSha + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + newSha + '" data-copy-label="Nowa suma SHA-256 skopiowana" aria-label="Kopiuj nową sumę">' + icon('copy') + '</button></dd>' +
        '<dt>Wydane</dt><dd>' + F.date(u.released) + ' · podpis cosign sprawdzany przed instalacją; niezgodna suma przerywa aktualizację</dd></dl>' +
        '<section class="p20-cl"><div class="pj-sec-title">' + icon('file-text') + 'Changelog narzędzia</div><ul>' + u.notes.map(function (x) { return '<li><span class="p20-cl-k">' + (x[0] === 'fix' ? 'poprawka' : 'zależności') + '</span>' + esc(x[1]) + '</li>'; }).join('') + '</ul>' +
        '<div class="p20-cl-same">' + icon('check-circle', 'icon-sm') + '<span>' + esc(u.same.join(' · ')) + '</span></div>' +
        '<button class="pj-link" type="button" data-p20w="notes">' + icon('external', 'icon-sm') + ' Pełne informacje o wydaniu ' + esc(u.tool) + ' ' + esc(u.to) + '</button></section>';
    }
    function stepCompare() {
      var list = findingsFor(st.rel);
      return '<div class="p20-step-head"><h3>Wyniki przed i po na wydaniu</h3><p>Próbny skan nową wersją w piaskownicy na ' + esc(s.node) + ' (03.12 10:24), ten sam obraz i ta sama baza podatności co skan produkcyjny. Różnice liczone po odcisku znaleziska.</p></div>' +
        '<div class="segmented p20-relseg" role="group" aria-label="Wydanie">' + RELS.map(function (r) { return '<button type="button" data-p20w-rel="' + r[0] + '"' + (r[0] === st.rel ? ' class="active"' : '') + '>' + esc(r[1]) + ' <span class="pj-muted">' + esc(r[2]) + '</span></button>'; }).join('') + '</div>' +
        '<div class="p20-cmp"><div class="p20-cmp-n"><b>' + list.length + '</b><span>przed (' + esc(u.from) + ')</span></div><div class="p20-cmp-n"><b>' + list.length + '</b><span>po (' + esc(u.to) + ')</span></div><div class="p20-cmp-n is-ok"><b>0</b><span>nowe</span></div><div class="p20-cmp-n is-ok"><b>0</b><span>zniknęły</span></div><div class="p20-cmp-n is-info"><b>1</b><span>zmienione</span></div>' +
        '<div class="p20-cmp-n"><b>' + (st.rel === '2.4.3' ? '271 → 273' : '286 → 288') + '</b><span>pakiety obrazu rozpoznane</span></div></div>' +
        '<table class="pj-matrix p20-cmpt"><thead><tr><th>Znalezisko</th><th>Narzędzie</th><th>' + esc(u.from) + '</th><th>' + esc(u.to) + '</th></tr></thead><tbody>' + list.map(function (f) {
          var tr = /trivy/.test(f.source), changed = f.key === 'F-1042';
          return '<tr><td><button class="pj-link" type="button" data-entity="finding:' + f.key + '"><span class="pj-key">' + f.key + '</span></button> ' + esc(f.title) + '</td><td>' + esc(f.source.split(' ')[0]) + '</td><td>' + esc(f.sev) + '</td><td>' + (changed ? PJ.st('info', 'zmienione') + '<span class="p20-cmp-why">dodana wersja z poprawką libxml2 2.12.7; ważność i CVSS bez zmian</span>' : tr ? PJ.st('ok', 'bez zmian') : PJ.st('muted', 'narzędzie bez zmian')) + '</td></tr>';
        }).join('') + '</tbody></table>' +
        '<div class="pj-box p20-ok"><div class="pj-box-title">' + icon('check-circle') + 'Wyniki zgodne</div><div class="pj-box-text">Te same znaleziska po odcisku; jedna zmiana opisu. Bramka bezpieczeństwa 2.5.0 bez zmian: nadal czeka na decyzję w sprawie ' + esc(D.facts.security.gateBlocker) + '. Liczba otwartych znalezisk NextApp zostaje ' + D.facts.security.open + '.</div></div>';
    }
    function stepApprove() {
      var a = st.approval, jm = D.person('jm');
      return '<div class="p20-step-head"><h3>Zgoda Security i wdrożenie</h3><p>Zmiana wersji narzędzia zmienia dowody w SBOM i wynikach skanów, więc zatwierdza ją osoba z funkcją Security, inna niż wnioskodawca.</p></div>' +
        '<div class="p20-appr' + (a === 'ok' ? ' is-ok' : a === 'czeka' ? ' is-wait' : '') + '">' + PJ.avatar('jm') + '<span class="cell-2"><span class="cell-title">' + esc(jm.name) + ' · ' + esc(jm.fn) + '</span><span class="cell-sub">' +
          (a === 'ok' ? 'zgoda 03.12 10:31: „Różnice sprawdzone, jedna zmiana opisu F-1042. Zgoda.”' : a === 'czeka' ? 'prośba wysłana 10:30 do Skrzynki i e-mailem; czeka na decyzję' : 'wnioskodawca: ' + esc(D.person(D.me).name) + ' · prośba zawiera changelog, sumy i porównanie skanów') + '</span></span>' +
          PJ.st(a === 'ok' ? 'ok' : a === 'czeka' ? 'warn' : 'muted', a === 'ok' ? 'zgoda' : a === 'czeka' ? 'czeka' : 'nie wysłano') + '</div>' +
        '<div class="pj-form p20-form"><label>Kiedy</label><select class="select" data-p20w-when aria-label="Kiedy aktualizować"><option value="teraz"' + (st.when === 'teraz' ? ' selected' : '') + '>teraz (skany w kolejce poczekają około minuty)</option><option value="noc"' + (st.when === 'noc' ? ' selected' : '') + '>dziś 22:00, poza godzinami skanów</option></select>' +
        '<span class="pj-form-hint">Poprzednia wersja zostaje na węźle; „Cofnij” wraca do ' + esc(u.tool) + ' ' + esc(u.from) + ' bez pobierania.</span></div>' +
        '<div class="p20-phases" data-p20w="up-phases" hidden>' + UP_PHASES.map(function (p) { return '<div class="p20-phase" data-phase="' + p[0] + '" data-state="wait">' + icon(p[2]) + '<span class="cell-2"><b>' + p[1] + '</b><span class="cell-sub" data-phase-text>czeka</span></span><span class="pj-progress"><i style="--p:0"></i></span></div>'; }).join('') + '</div>';
    }
    var w = PJ.window({ title: 'Aktualizacja: ' + s.label, icon: 'download', size: 'lg',
      body: '<div class="stepper p20-stepper">' + ['Zmiany', 'Porównanie skanów', 'Zgoda i wdrożenie'].map(function (l, i) { return (i ? '<div class="line"></div>' : '') + '<div class="step" data-st="' + (i + 1) + '"><span class="n">' + (i + 1) + '</span>' + l + '</div>'; }).join('') + '</div><div class="p20-wbody" data-p20w="body"></div>',
      foot: '<span class="p20-foot-hint" data-p20w="hint"></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-p20w="cancel">Anuluj</button><button class="btn" type="button" data-p20w="back">' + icon('chevron-l') + 'Wstecz</button><button class="btn btn-primary" type="button" data-p20w="next">Dalej' + icon('chevron-r') + '</button>',
      onOpen: function (bd) {
        var body = bd.querySelector('[data-p20w="body"]'), next = bd.querySelector('[data-p20w="next"]'), back = bd.querySelector('[data-p20w="back"]'), cancel = bd.querySelector('[data-p20w="cancel"]'), hint = bd.querySelector('[data-p20w="hint"]');
        var running = false, timer = 0;
        function paint() {
          bd.querySelectorAll('.p20-stepper .step').forEach(function (x) { var k = +x.getAttribute('data-st'); x.classList.toggle('active', k === st.step); x.classList.toggle('done', k < st.step); });
          body.innerHTML = [stepChanges, stepCompare, stepApprove][st.step - 1]();
          PJ.hydrate(body);
          back.hidden = st.step === 1;
          hint.textContent = u.tool + ' ' + u.from + ' → ' + u.to + ' · ' + inst.map(function (i) { return i.node; }).join(', ');
          if (st.step < 3) { next.innerHTML = 'Dalej' + icon('chevron-r'); next.removeAttribute('aria-disabled'); next.removeAttribute('data-tip'); return; }
          if (st.approval === 'ok') { next.innerHTML = icon('download') + (st.when === 'teraz' ? 'Aktualizuj' : 'Zaplanuj na 22:00'); next.removeAttribute('aria-disabled'); next.removeAttribute('data-tip'); }
          else if (st.approval === 'czeka') { next.innerHTML = icon('hourglass') + 'Czeka na zgodę'; next.setAttribute('aria-disabled', 'true'); next.setAttribute('data-tip', 'Aktualizacja ruszy po zgodzie Joanny Mazur (Security)'); }
          else { next.innerHTML = icon('send') + 'Poproś o zgodę Security'; next.removeAttribute('aria-disabled'); next.removeAttribute('data-tip'); }
        }
        function approve() {
          // the decision of another person arrives later; reduced motion shows it at once
          function arrive() { u.state = st.approval = 'ok'; render(); if (bd.isConnected && st.step === 3 && !running) paint(); PJ.toast('Joanna Mazur zgodziła się na ' + u.tool + ' ' + u.to, { icon: 'check-circle' }); }
          if (reduce) arrive(); else timer = setTimeout(arrive, 1600);
        }
        body.addEventListener('click', function (e) {
          var b = e.target.closest('[data-p20w-rel], [data-p20w]');
          if (!b) return;
          if (b.hasAttribute('data-p20w-rel')) { st.rel = b.getAttribute('data-p20w-rel'); paint(); }
          else if (b.getAttribute('data-p20w') === 'notes') PJ.toast('Informacje o wydaniu ' + u.tool + ' ' + u.to + ' otwierają się na stronie projektu (' + c.src.replace('trivy', u.tool) + ')', { tone: 'info', icon: 'external' });
        });
        body.addEventListener('change', function (e) { if (e.target.hasAttribute('data-p20w-when')) { st.when = e.target.value; paint(); } });
        back.addEventListener('click', function () { if (running) return; st.step = Math.max(1, st.step - 1); paint(); });
        cancel.addEventListener('click', function () { clearTimeout(timer); w.close(); });
        next.addEventListener('click', function () {
          if (next.getAttribute('aria-disabled') === 'true' || running) return;
          if (st.step < 3) { st.step++; paint(); return; }
          if (!st.approval) {
            u.state = st.approval = 'czeka'; render(); paint();
            PJ.toast('Prośba o zgodę wysłana do Joanny Mazur (Skrzynka i e-mail)', { icon: 'send', undo: function () { clearTimeout(timer); u.state = st.approval = null; render(); if (bd.isConnected) paint(); } });
            approve(); return;
          }
          if (st.when === 'noc') { w.close(); u.state = 'zaplanowana'; render(); PJ.toast(s.label + ': aktualizacja do ' + u.tool + ' ' + u.to + ' zaplanowana na dziś 22:00', { icon: 'calendar', undo: function () { u.state = 'ok'; render(); } }); return; }
          running = true; back.hidden = true; next.hidden = true; cancel.textContent = 'Ukryj';
          var ph = body.querySelector('[data-p20w="up-phases"]'); ph.hidden = false;
          var a = { size: s.variant === 'docker' ? c.docker.size : c.native.size };
          runPhases(UP_PHASES, {
            download: function (p) { return Math.round(a.size * p) + ' z ' + a.size + ' MB'; },
            verify: function (p) { return p < 1 ? 'liczenie sumy…' : 'zgodna: ' + shortSha(newSha) + ', podpis cosign poprawny'; },
            start: function (p) { return p < 1 ? 'przełączanie ' + inst.map(function (i) { return i.node; }).join(', ') + '…' : 'działa ' + u.to + '; ' + u.from + ' zostaje do wycofania'; },
            test: function (p) { return p < 1 ? 'próbny skan obrazu testowego…' : 'znana podatność testowa wykryta, 2,9 s'; }
          }, function () {
            var t = s.tools.filter(function (x) { return x[0] === u.tool; })[0];
            t[1] = u.to; u.done = true; running = false; s.lastUsed = D.NOW;
            render(); cancel.textContent = 'Gotowe';
            PJ.toast(s.label + ': ' + u.tool + ' ' + u.to + ' działa na ' + inst.map(function (i) { return i.node; }).join(', ') + '; wersja trafia do wyników skanów i SBOM', { icon: 'check-circle', undo: function () { t[1] = u.from; u.done = false; render(); } });
          }, bd);
        });
        paint();
      } });
    return w;
  }

  // =============================================================================
  // Start
  // =============================================================================
  renderSide();
  showView(view);
  var ask = (sc.param('instaluj') || '').split(',').filter(function (id) { return svc(id) && svc(id).state !== 'dziala'; });
  if (ask.length) openWizard(ask);
  else if (sc.scene === 'kreator') openWizard(missing().map(function (s) { return s.id; }));
  else if (sc.scene === 'aktualizuj') updateWindow(svc('vuln-scanner'));
  else if (sc.scene === 'odinstaluj') uninstallWindow(svc('vuln-scanner'), svc('vuln-scanner').node);
  else if (view === 'katalog' && PJ.bp() === 'wide') svcCtx(svc('vuln-scanner'), { open: false });
})();
