// ===== File: p11.js - P11 SBOM: components of 2.5.0-rc.2 (virtualized table), who pulls a component in, comparison with 2.4.3, export, signature, BSI and CISA checklists =====
// Rows: the 412 components of PJ_DATA.sbom (generated in data.js, so PJ.showEntity('component:id') works on every screen).
// Scene "porownanie".
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  // the SBOM of the product of the panel: NextApp 2.5.0-rc.2 (facts bound to PJ_DATA) or TentaFlow 0.4.0-beta.1 (its own summary)
  var IS_TF = PJ.project().id === 'tentaflow';
  var sc = PJ.scene(), S = D.sbomOf(IS_TF ? 'tentaflow' : 'nextapp'), facts = IS_TF ? { total: S.total, direct: S.direct, transitive: S.transitive, review: S.review, added: 0, removed: 0, changed: 0 } : D.facts.sbom;
  function q(n) { return doc.querySelector('[data-p11="' + n + '"]'); }
  // components (412) come complete from PJ_DATA.sbom: parents, hash and noCreator are filled by data.js
  function bucket(l) { return l === 'MIT OR Apache-2.0' ? 'MIT OR Apache-2.0' : l === 'MIT' ? 'MIT' : l === 'Apache-2.0' ? 'Apache-2.0' : /^BSD/.test(l) ? 'BSD' : 'inne'; }
  var all = S.components;
  var byName = {};
  all.forEach(function (c) { byName[c.name] = c; });
  function parentsOf(c) { return c.parents; }

  // =============================================================================
  // Summary strip
  // =============================================================================
  var noCreator = S.components.filter(function (c) { return c.noCreator; });
  function noCreatorCheck() { return noCreator.length ? ['warn', 'Twórca komponentu (e-mail lub URL)', (S.total - noCreator.length) + ' z ' + S.total + ': brak dla ' + noCreator.map(function (c) { return c.name; }).join(' i ')] : ['ok', 'Twórca komponentu (e-mail lub URL)', S.total + ' z ' + S.total]; }
  var CHECKS = {
    bsi: [['ok', 'Format CycloneDX 1.6 lub SPDX 3.0.1 (oficjalne wydania)', 'CycloneDX 1.6 JSON, SPDX 3.0.1 JSON'], ['ok', 'Twórca SBOM (e-mail lub URL) i znacznik czasu', 'security@solutio.pl · 03.12 09:48'], ['ok', 'Osobny SBOM dla każdej wersji', '2.5.0-rc.2'],
      ['ok', 'Zależności rekurencyjnie do pierwszego komponentu spoza dostawy', '38 bezpośrednich, 374 przechodnich, kompletność oznaczona'], ['ok', 'SBOM bez informacji o podatnościach', 'VEX jako osobny dokument (CycloneDX VEX, CSAF VEX)'],
      ['ok', 'Nazwa, wersja, nazwa pliku każdego komponentu', S.total + ' z ' + S.total], noCreatorCheck(), ['ok', 'Skrót SHA-512 komponentu do wdrożenia', S.total + ' z ' + S.total],
      ['ok', 'Licencje dystrybucji jako identyfikatory SPDX', 'identyfikator SPDX albo LicenseRef- dla licencji spoza listy, ' + S.total + ' z ' + S.total + '; polityka licencji osobno (karta Licencje)'], ['ok', 'Właściwości executable, archive, structured', 'taksonomia BSI dla CycloneDX'], ['ok', 'Inne identyfikatory (PURL)', S.total + ' z ' + S.total]],
    cisa: [['ok', 'SBOM Author i SBOM Author Signature', 'Solutio sp. z o.o., podpis cosign'], ['ok', 'SBOM Timestamp, SBOM Version', '03.12 09:48, wersja 2'], ['ok', 'SBOM Data Format Name i Version', 'CycloneDX 1.6'],
      ['ok', 'SBOM Tool Name i Version', 'syft 1.57.2'], ['ok', 'SBOM Generation Context', 'build: obraz i paczka instalacyjna kandydata'], ['ok', 'Component Name, Version, Identifiers', 'nazwa, wersja, PURL'],
      [noCreatorCheck()[0], 'Component Producer', (S.total - noCreator.length) + ' z ' + S.total], ['ok', 'Component Hash Value i Hash Algorithm', 'SHA-512'], ['ok', 'Component License', 'licencja przy każdym komponencie; polityka licencji osobno'], ['ok', 'Component Dependency Relationship', 'pełne drzewo zależności'],
      ['ok', 'Coverage i Explicitly Identifying Unknown Information', 'nieznane jawnie jako NOASSERTION'], ['ok', 'Machine-Processable Data', 'JSON zgodny ze schematem'], ['ok', 'Frequency, Accommodation of Updates', 'nowy SBOM przy każdym buildzie i wydaniu'], ['ok', 'Distribution and Delivery', 'eksport dla klienta i organu nadzoru na wniosek']]
  };
  // why a licence is to be checked (policy: allowed / to check / forbidden, separate from SPDX conformance)
  var LIC_NOTE = {
    'NOASSERTION': 'Narzędzie nie ustaliło licencji; komponent od dawnego podwykonawcy (Grafix). Potrzebna umowa licencyjna albo zamiana komponentu.',
    'LGPL-2.1-or-later': 'LGPL-2.1 w obrazie bazowym: biblioteka dynamiczna, bez modyfikacji; zwykle akceptowalne, wymaga decyzji i wpisu do rejestru licencji.',
    'LicenseRef-QuestPDF-Community': 'Licencja QuestPDF Community jest bezpłatna tylko dla firm poniżej progu przychodu; powyżej trzeba kupić licencję Professional albo Enterprise. Do sprawdzenia przez dział prawny.',
    'LicenseRef-Six-Labors-Split': 'Six Labors Split License: bezpłatna dla projektów open source i małych firm, w innych przypadkach licencja komercyjna. Do sprawdzenia przez dział prawny.',
    'LicenseRef-OPC-RCL-1.00': 'Stos OPC UA .NET Standard: licencja RCL dla członków OPC Foundation, dla pozostałych GPL-2.0. Potrzebne potwierdzenie członkostwa Solutio albo licencja komercyjna.'
  };
  function countChecks(list) { var ok = list.filter(function (c) { return c[0] === 'ok'; }).length; return ok + '/' + list.length; }
  function renderSummary() {
    var lic = S.licences, colors = { MIT: 'var(--accent-1)', 'Apache-2.0': 'var(--k-client)', BSD: 'var(--agent)', inne: 'var(--text-3)', 'MIT OR Apache-2.0': 'var(--info)' };
    var vulnComps = all.filter(function (c) { return c.vuln; }).length;
    q('summary').innerHTML =
      '<div class="p11-card"><span class="p11-card-l">' + icon('package') + 'Komponenty</span><span class="p11-card-v" ' + (IS_TF ? '' : 'data-bind="sbom.total"') + ' data-count>' + facts.total + '</span><span class="p11-card-s"><b ' + (IS_TF ? '' : 'data-bind="sbom.direct"') + '>' + facts.direct + '</b> bezpośrednich · <b ' + (IS_TF ? '' : 'data-bind="sbom.transitive"') + '>' + facts.transitive + '</b> przechodnich</span></div>' +
      '<div class="p11-card is-wide"><span class="p11-card-l">' + icon('file-text') + 'Licencje<span class="pj-spacer"></span><button class="p11-review" type="button" data-p11-act="review">' + icon('alert', 'icon-sm') + '<b' + (IS_TF ? '' : ' data-bind="sbom.review"') + '>' + facts.review + '</b> do sprawdzenia</button></span>' +
        '<span class="pj-stack p11-stack">' + lic.map(function (x) { return '<i style="width:' + x[1] + '%;background:' + colors[x[0]] + '" data-tip="' + esc(x[0] + ' ' + x[1] + '%') + '"></i>'; }).join('') + '</span>' +
        '<span class="p11-legend">' + lic.map(function (x) { return '<button type="button" data-p11-lic="' + x[0] + '"><i style="background:' + colors[x[0]] + '"></i>' + esc(x[0]) + ' <b>' + x[1] + '%</b></button>'; }).join('') + '</span></div>' +
      '<button class="p11-card" type="button" data-p11-act="vulns"><span class="p11-card-l">' + icon('shield') + 'Podatności (VEX osobno)</span><span class="p11-card-v">' + vulnComps + '</span><span class="p11-card-s">komponenty ze znaleziskami · ' + (IS_TF ? 'brak propozycji VEX' : D.facts.security.vexPending + ' ' + PJ.plural(D.facts.security.vexPending, 'propozycja', 'propozycje', 'propozycji') + ' VEX') + '</span></button>' +
      '<button class="p11-card is-ok" type="button" data-p11-act="sign"><span class="p11-card-l">' + icon('shield-check') + 'Podpis i provenance</span><span class="p11-card-v p11-v-sm">zweryfikowane</span><span class="p11-card-s">cosign · SLSA Build L2</span></button>' +
      '<button class="p11-card" type="button" data-p11-act="checks"><span class="p11-card-l">' + icon('badge-check') + 'Zgodność SBOM</span><span class="p11-card-v p11-v-sm">BSI ' + countChecks(CHECKS.bsi) + ' · CISA ' + countChecks(CHECKS.cisa) + '</span><span class="p11-card-s">TR-03183-2 v2.1 · 2026 Minimum Elements</span></button>';
    q('summary').insertAdjacentHTML('beforeend', '<div class="p11-src">' + icon('info') + '<span>SBOM powstaje przy budowie wydania w usłudze Generator SBOM (syft, węzeł helios); instalacja i wersje: <a class="pj-link" href="p20-uslugi-bezpieczenstwa.html">Usługi bezpieczeństwa</a>. Wydanie: <a class="pj-link" href="p08-wydania.html' + (IS_TF ? '?projekt=tentaflow' : '') + '">Wydania</a> · podatności komponentów: <a class="pj-link" href="p10-podatnosci.html' + (IS_TF ? '?projekt=tentaflow' : '') + '">Bezpieczeństwo</a> · dowód w <a class="pj-link" href="p16-zgodnosc.html' + (IS_TF ? '?projekt=tentaflow' : '') + '">Zgodności CRA</a>.</span></div>');
    PJ.hydrate(q('summary'));
  }

  // =============================================================================
  // Components table (virtualized above 200 rows by PJ.table)
  // =============================================================================
  var ECO = IS_TF ? { cargo: 'crates.io (Cargo)', npm: 'npm' } : { nuget: 'NuGet', npm: 'npm', deb: 'Debian' };
  function findingOf(c) { return c.vuln ? D.finding(c.vuln) : null; }
  function vexOf(c) { var f = findingOf(c); return f && f.vex ? f.vex : null; }
  var columns = [
    { key: 'name', label: 'Komponent', flex: 200, ideal: 280, grow: 3, pri: 1, sort: function (c) { return c.name; }, render: function (c) {
      return '<span class="cell-ico p11-eco" data-eco="' + c.eco + '">' + icon(c.eco === 'deb' ? 'server' : 'package') + '</span><span class="cell-2"><span class="cell-title">' + esc(c.name) + '</span><span class="cell-sub">' + esc(c.purl) + '</span></span>'; } },
    { key: 'version', label: 'Wersja', width: 104, pri: 1, sort: function (c) { return c.version; }, render: function (c) { return '<span class="pj-key">' + esc(c.version) + '</span>'; } },
    { key: 'license', label: 'Licencja', width: 150, pri: 2, sort: function (c) { return c.license; }, render: function (c) { return c.review ? PJ.st('warn', c.review === 'nieznana' ? 'nieznana' : c.license, 'alert') : '<span class="p11-lic">' + esc(c.license) + '</span>'; } },
    { key: 'supplier', label: 'Dostawca', width: 150, pri: 5, sort: function (c) { return c.supplier; }, render: function (c) { return '<span class="p11-small">' + esc(c.supplier) + '</span>'; } },
    { key: 'kind', label: 'Rodzaj', width: 160, pri: 4, sort: function (c) { return c.direct ? 0 : 1; }, render: function (c) { return c.direct ? PJ.st('accent', 'bezpośredni') : '<span class="cell-2"><span class="cell-title p11-small">przechodni</span><span class="cell-sub">przez ' + esc(c.by) + '</span></span>'; } },
    { key: 'vuln', label: 'Podatności', width: 116, pri: 2, sort: function (c) { return c.vuln ? 0 : 1; }, render: function (c) { var f = findingOf(c); return f ? '<button class="p11-vuln" type="button" data-open-tab="finding:' + f.key + '" data-peek="finding:' + f.key + '">' + PJ.st(f.sev === 'High' ? 'bad' : 'warn', f.key) + '</button>' : '<span class="pj-muted">-</span>'; } },
    { key: 'vex', label: 'VEX', width: 150, pri: 3, sort: function (c) { return vexOf(c) ? 0 : 1; }, render: function (c) { var v = vexOf(c); return v ? (v.by ? PJ.st('agent', v.status + ' (propozycja)', 'bot') : PJ.st('warn', v.status)) : '<span class="pj-muted">-</span>'; } },
    { key: 'more', label: '', width: 40, pri: 1, sort: false, render: function (c) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p11-row" data-ref="' + c.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];
  function foot(view, rows) {
    var dir = rows.filter(function (c) { return c.direct; }).length, rev = rows.filter(function (c) { return c.review; }).length;
    return (view.length !== rows.length ? '<span>Pokazano <b>' + F.int(view.length) + '</b> z ' + F.int(rows.length) + '</span><span class="pj-sep-dot"></span>' : '') +
      '<span><b>' + F.int(rows.length) + '</b> komponentów</span><span class="pj-sep-dot"></span><span>' + dir + ' bezpośrednich</span><span class="pj-sep-dot"></span><span>' + (rows.length - dir) + ' przechodnich</span><span class="pj-sep-dot"></span><span class="p11-warn">' + rev + ' licencje do sprawdzenia</span>' +
      '<span class="pj-spacer"></span><span class="pj-muted p11-foot-tool">' + esc(S.tool.split(' (')[0]) + ' · CycloneDX 1.6 · 03.12 09:48</span>';
  }
  var t = PJ.table(q('table'), { name: 'sbom', label: 'Komponenty SBOM', rows: all, columns: columns, selectable: true, foot: foot, rowHeight: 44,
    search: function (c) { return c.name + ' ' + c.version + ' ' + c.license + ' ' + c.supplier + ' ' + (c.by || ''); },
    onOpen: function (c) { showComponent(c); }, onEnter: function (c) { showComponent(c, { tab: 'drzewo' }); },
    empty: function () { return '<div class="pj-empty">' + icon('package') + '<b>Nic nie pasuje do filtrów</b><span>Zmień filtry albo wyszukiwanie.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p11-act="clear">Wyczyść filtry</button></div></div>'; },
    bulk: [{ id: 'export', label: 'Eksportuj zaznaczone', icon: 'download', run: function (rows) { exportWindow('CycloneDX 1.6 JSON', rows.length); } },
      { id: 'review', label: 'Oznacz licencję jako sprawdzoną', icon: 'check', run: function (rows) { PJ.toast('Licencje ' + rows.length + ' ' + PJ.plural(rows.length, 'komponentu', 'komponentów', 'komponentów') + ' oznaczone jako sprawdzone', { undo: function () {} }); t.clearSelection(); } }] });
  function cnt(fn) { return all.filter(fn).length; }
  var chips = PJ.filterChips(q('chips'), { name: 'sbom',
    defs: [
      { key: 'licencja', label: 'Licencja', icon: 'file-text', pinned: true, options: (IS_TF ? ['MIT OR Apache-2.0', 'MIT', 'Apache-2.0', 'BSD', 'inne'] : ['MIT', 'Apache-2.0', 'BSD', 'inne']).map(function (b) { return { v: b, label: b, count: cnt(function (c) { return bucket(c.license) === b; }) }; }).concat([{ v: 'review', label: 'Do sprawdzenia', count: cnt(function (c) { return c.review; }) }]) },
      { key: 'podatnosci', label: 'Podatności', icon: 'shield', pinned: true, options: [{ v: 'tak', label: 'Ze znaleziskiem', count: cnt(function (c) { return c.vuln; }) }, { v: 'vex', label: 'Z propozycją VEX', count: cnt(function (c) { var v = vexOf(c); return v && v.by; }) }, { v: 'nie', label: 'Bez znalezisk', count: cnt(function (c) { return !c.vuln; }) }] },
      { key: 'rodzaj', label: 'Rodzaj', icon: 'git-branch', options: [{ v: 'b', label: 'Bezpośrednie', count: S.direct }, { v: 'p', label: 'Przechodnie', count: S.transitive }] },
      { key: 'eko', label: 'Ekosystem', icon: 'layers', options: Object.keys(ECO).map(function (e) { return { v: e, label: ECO[e], count: cnt(function (c) { return c.eco === e; }) }; }) }
    ], onChange: function (v) { t.setFilter(filterFn(v)); } });
  function filterFn(v) {
    return function (c) {
      if (v.licencja === 'review' ? !c.review : v.licencja && bucket(c.license) !== v.licencja) return false;
      if (v.podatnosci === 'tak' && !c.vuln) return false;
      if (v.podatnosci === 'nie' && c.vuln) return false;
      if (v.podatnosci === 'vex' && !(vexOf(c) && vexOf(c).by)) return false;
      if (v.rodzaj && (v.rodzaj === 'b') !== c.direct) return false;
      if (v.eko && c.eco !== v.eko) return false;
      return true;
    };
  }
  t.setFilter(filterFn(chips.values()));
  q('search').addEventListener('input', function (e) { if (view === 'porownanie') renderDiff(e.target.value); else t.setSearch(e.target.value); });

  // =============================================================================
  // Component panel: details, who pulls it in, vulnerabilities with VEX
  // =============================================================================
  var ROOT = IS_TF ? 'TentaFlow 0.4.0-beta.1' : 'NextApp 2.5.0-rc.2';
  function chains(c, seen) {
    seen = seen || {};
    if (seen[c.name]) return [];
    seen[c.name] = 1;
    var ps = parentsOf(c);
    if (!ps.length) return [[c.name]];
    var out = [];
    ps.forEach(function (p) {
      var pc = byName[p];
      if (pc) chains(pc, Object.assign({}, seen)).forEach(function (ch) { out.push(ch.concat([c.name])); });
      else out.push([p, c.name]);
    });
    return out;
  }
  function treeHtml(c) {
    var paths = chains(c);
    return paths.map(function (path) {
      var full = [ROOT].concat(path);
      return '<div class="p11-tree">' + full.map(function (n, i) {
        var comp = byName[n], me = i === full.length - 1, isImage = /^obraz bazowy/.test(n);
        var label = i === 0 ? '<b>' + esc(n) + '</b><span class="pj-muted">produkt</span>' : comp ? (me ? '<b>' + esc(n) + ' ' + esc(comp.version) + '</b>' : '<button class="pj-link" type="button" data-p11-comp="' + comp.id + '">' + esc(n) + ' ' + esc(comp.version) + '</button>') + (comp.direct ? '<span class="st accent">bezpośredni</span>' : '') : '<span>' + esc(n) + '</span>' + (isImage ? '<span class="pj-muted">warstwa obrazu</span>' : '');
        return '<div class="p11-node' + (me ? ' is-me' : '') + '" style="--d:' + i + '">' + icon(i === 0 ? 'rocket' : isImage ? 'layers' : 'package', 'icon-sm') + label + '</div>';
      }).join('') + '</div>';
    }).join('');
  }
  function showComponent(c, o) {
    o = o || {};
    t.activate(c.id, { open: false, scroll: !!o.scroll });
    var kids = all.filter(function (x) { return parentsOf(x).indexOf(c.name) >= 0; }), f = findingOf(c);
    var tabs = [
      { id: 'szczegoly', label: 'Szczegóły', render: function () {
        return '<dl class="pj-props"><dt>PURL</dt><dd><span class="pj-key">' + esc(c.purl) + '</span></dd><dt>Wersja</dt><dd>' + esc(c.version) + '</dd><dt>Licencja</dt><dd>' + (c.review ? PJ.st('warn', c.license + ' · do sprawdzenia', 'alert') : '<span class="pj-key">' + esc(c.license) + '</span>') + '</dd>' +
          '<dt>Dostawca</dt><dd>' + esc(c.supplier) + (c.noCreator ? ' ' + PJ.st('warn', 'brak adresu twórcy') : '') + '</dd><dt>Ekosystem</dt><dd>' + ECO[c.eco] + '</dd><dt>Rodzaj</dt><dd>' + (c.direct ? 'bezpośredni' : 'przechodni, przez ' + esc(c.by)) + '</dd>' +
          '<dt>Skrót</dt><dd><span class="pj-key p11-hash" data-tip="' + esc(c.hash) + '">SHA-512 ' + c.hash.slice(0, 16) + '…' + c.hash.slice(-8) + '</span><button class="pj-icon-btn is-sm" type="button" data-copy="' + c.hash + '" data-copy-label="Skrót SHA-512 skopiowany" aria-label="Kopiuj skrót">' + icon('copy') + '</button></dd>' +
          '<dt>Właściwości</dt><dd>executable: ' + (c.eco === 'deb' ? 'tak' : 'nie') + ' · archive: ' + (c.eco === 'nuget' ? 'tak' : 'nie') + ' · structured: tak</dd></dl>' +
          (c.review ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Licencja do sprawdzenia</div><div class="pj-box-text">' + (LIC_NOTE[c.license] || LIC_NOTE['LGPL-2.1-or-later']) + '</div>' +
            '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p11-act="lic-ok" data-ref="' + c.id + '">' + icon('check') + 'Oznacz jako sprawdzoną</button><button class="btn btn-sm btn-ghost" type="button" data-p11-act="lic-task" data-ref="' + c.id + '">' + icon('board') + 'Utwórz zadanie</button></div></div>' : '');
      } },
      { id: 'drzewo', label: 'Kto to wciąga', n: chains(c).length, render: function () {
        return '<div class="pj-sec-title">' + icon('git-branch') + 'Ścieżki od produktu<span class="n">' + chains(c).length + '</span></div>' + treeHtml(c) +
          '<section><div class="pj-sec-title">' + icon('package') + 'Zależności tego komponentu<span class="n">' + kids.length + '</span></div>' + (kids.length ? kids.slice(0, 12).map(function (k) { return '<button class="p11-kid" type="button" data-p11-comp="' + k.id + '">' + icon('package', 'icon-sm') + '<span>' + esc(k.name) + '</span><span class="pj-key">' + esc(k.version) + '</span></button>'; }).join('') + (kids.length > 12 ? '<div class="pj-muted p11-more">i ' + (kids.length - 12) + ' więcej</div>' : '') : '<div class="pj-muted p11-more">Komponent nie wciąga innych.</div>') + '</section>';
      } },
      { id: 'podatnosci', label: 'Podatności', n: f ? 1 : null, render: function () {
        if (!f) return '<div class="pj-empty">' + icon('shield-check') + '<b>Brak znanych podatności</b><span>Codzienne sprawdzanie wydanych wersji: baza 03.12 06:00.</span></div>';
        var v = f.vex;
        return PJ.rowHtml('finding:' + f.key) + (v ? '<div class="pj-box' + (v.by ? ' is-agent' : '') + '"><div class="pj-box-title">' + icon(v.by ? 'bot' : 'shield') + 'VEX: <span class="pj-key">' + esc(v.status) + '</span>' + (v.by ? ' (propozycja agenta)' : '') + '</div>' +
          '<div class="pj-box-text">' + (v.justification ? 'Uzasadnienie: <span class="pj-key">' + esc(v.justification) + '</span>. ' : '') + (v.by ? 'Decyzja: Joanna Mazur (Security). ' : '') + 'Status jest w osobnym dokumencie VEX, nie w SBOM.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-open-tab="finding:' + f.key + '">' + icon('external') + 'Otwórz znalezisko</button></div></div>' : '');
      } }
    ];
    PJ.ctx({ type: 'Komponent SBOM · ' + ECO[c.eco], icon: 'package', key: c.version, title: c.name, ref: 'component:' + c.id, menu: function () { return rowMenu(c.id); },
      sub: (c.direct ? PJ.st('accent', 'bezpośredni') : PJ.st('muted', 'przechodni')) + (c.review ? PJ.st('warn', 'licencja do sprawdzenia') : '') + (f ? PJ.st(f.sev === 'High' ? 'bad' : 'warn', f.key) : ''), tabs: tabs }, { tab: o.tab, open: o.open });
  }
  function rowMenu(id) {
    var c = all.filter(function (x) { return x.id === id; })[0];
    return [{ header: c.name + ' ' + c.version }, { label: 'Kto to wciąga', icon: 'git-branch', run: function () { showComponent(c, { tab: 'drzewo' }); } },
      { label: 'Kopiuj PURL', icon: 'copy', run: function () { PJ.copy(c.purl, 'PURL skopiowany'); } }, { label: 'Kopiuj SHA-512', icon: 'hash', run: function () { PJ.copy(c.hash, 'Skrót SHA-512 skopiowany'); } },
      { label: 'Utwórz zadanie aktualizacji…', icon: 'board', run: function () { taskFor(c); } }, { sep: true },
      { label: c.review ? 'Oznacz licencję jako sprawdzoną' : 'Zgłoś licencję do sprawdzenia', icon: 'file-text', run: function () { var was = c.review; c.review = c.review ? null : c.license; t.update(id); PJ.toast(was ? 'Licencja ' + c.name + ' oznaczona jako sprawdzona' : 'Licencja ' + c.name + ' zgłoszona do sprawdzenia', { undo: function () { c.review = was; t.update(id); } }); } },
      { label: 'Wyklucz z SBOM', icon: 'eye-off', disabled: 'SBOM opisuje to, co dostaje klient: komponentu z artefaktu nie da się ukryć' }];
  }
  PJ.registerMenu('p11-row', function (a, id) { return rowMenu(id); });
  function taskFor(c) { PJ.newItem('task', { type: 'tech' }); var bds = doc.querySelectorAll('.window-backdrop'), inp = bds.length && bds[bds.length - 1].querySelector('[name="title"]'); if (inp) inp.value = 'Aktualizacja ' + c.name + ' ' + c.version; }

  // ----- signature, provenance and checklists in the context panel -----
  function checksHtml(list) { return '<div class="p11-checks">' + list.map(function (c) { return '<div class="p11-check is-' + c[0] + '">' + icon(c[0] === 'ok' ? 'check-circle' : 'alert') + '<span><b>' + esc(c[1]) + '</b><span>' + esc(c[2]) + '</span></span></div>'; }).join('') + '</div>'; }
  function checksCtx(tab) {
    PJ.ctx({ type: 'SBOM 2.5.0-rc.2', icon: 'badge-check', title: 'Zgodność SBOM z wytycznymi', sub: PJ.st('ok', 'BSI ' + countChecks(CHECKS.bsi)) + PJ.st('ok', 'CISA ' + countChecks(CHECKS.cisa)),
      menu: [{ label: 'Eksportuj raport zgodności', icon: 'download', run: function () { PJ.toast('Raport zgodności SBOM 2.5.0-rc.2 (PDF) pobrany'); } }],
      tabs: [{ id: 'bsi', label: 'BSI TR-03183-2', render: function () { return '<div class="p11-note">BSI TR-03183-2 wersja 2.1.0 (20.08.2025). Format CycloneDX od 1.6 albo SPDX od 3.0.1.</div>' + checksHtml(CHECKS.bsi); } },
        { id: 'cisa', label: 'CISA 2026', render: function () { return '<div class="p11-note">CISA 2026 Minimum Elements for a SBOM (29.07.2026), współautorzy m.in. BSI i NASK.</div>' + checksHtml(CHECKS.cisa); } }] }, { tab: tab });
  }
  function signCtx() {
    PJ.ctx({ type: 'SBOM 2.5.0-rc.2', icon: 'shield-check', title: 'Podpis i provenance', sub: PJ.st('ok', 'zweryfikowane 03.12 09:49'),
      menu: [{ label: 'Kopiuj polecenie weryfikacji', icon: 'copy', run: function () { PJ.copy('cosign verify-attestation --type slsaprovenance1 registry.solutio.pl/dcim/nextapp:2.5.0-rc.2', 'Polecenie skopiowane'); } }],
      tabs: [{ id: 'podpis', label: 'Podpis', render: function () {
        return '<dl class="pj-props"><dt>Narzędzie</dt><dd>cosign ' + D.securityServices[0].tools[1][1] + ' (usługa Generator SBOM, helios)</dd><dt>Klucz</dt><dd>klucz organizacji w KMS, odcisk <span class="pj-key">SHA256:4e1a…7c20</span></dd><dt>Podpisane</dt><dd>SBOM CycloneDX, SBOM SPDX, obraz <span class="pj-key">sha256:9f2c41d0…e41a</span></dd><dt>Weryfikacja</dt><dd>' + PJ.st('ok', 'zgodny', 'check') + ' 03.12 09:49</dd><dt>Wpis w logu</dt><dd>Rekor, indeks <span class="pj-key">148 902 117</span></dd></dl>' +
          '<code class="p11-cmd">cosign verify-blob --bundle nextapp-2.5.0-rc.2.cdx.json.bundle nextapp-2.5.0-rc.2.cdx.json</code>';
      } }, { id: 'provenance', label: 'Provenance', render: function () {
        return '<dl class="pj-props"><dt>Poziom</dt><dd>SLSA Build L2 (cel organizacji: L2)</dd><dt>Format</dt><dd>atestacja in-toto, <span class="pj-key">https://slsa.dev/provenance/v1</span></dd><dt>Platforma</dt><dd>GitLab Runner w gitlab.solutio.pl (hostowana platforma budowania)</dd><dt>Źródło</dt><dd><span class="pj-key">gitlab.solutio.pl/dcim/nextapp @ a3f9c1e</span></dd><dt>Weryfikacja</dt><dd>' + PJ.st('ok', 'zgodna', 'check') + ' podpis i builder</dd></dl>' +
          '<div class="pj-box"><div class="pj-box-title">' + icon('info') + 'Dlaczego L2, a nie L3</div><div class="pj-box-text">L2 wymaga podpisanego provenance z hostowanej platformy. L3 wymaga izolacji buildów i sekretów podpisu niedostępnych dla kroków użytkownika; to zadanie NA-227.</div></div>';
      } }] });
  }

  // =============================================================================
  // Comparison 2.4.3 → 2.5.0-rc.2 (scene "porownanie")
  // =============================================================================
  var DIFF = {
    added: ['Polly', 'Polly.Core', 'QuestPDF', 'SixLabors.ImageSharp', 'NodaTime', 'Grpc.Net.Client', 'Google.Protobuf', '@microsoft/signalr', 'chartjs-adapter-moment', '@kurkle/color', 'libicu72', 'libgcrypt20', 'TopologyRenderer', 'FluentValidation'],
    removed: [['jquery-migrate', '3.4.1', 'npm', 'kod zgodności jQuery 1.x usunięty'], ['moment-timezone', '0.5.45', 'npm', 'strefy z NodaTime po stronie serwera'], ['System.Data.SqlClient', '4.8.6', 'nuget', 'tylko PostgreSQL'], ['Microsoft.Data.SqlClient.SNI.runtime', '5.2.0', 'nuget', 'razem z SqlClient'], ['libssl1.1', '1.1.1w', 'deb', 'obraz bookworm zamiast bullseye'], ['Swashbuckle.AspNetCore.Annotations', '6.5.0', 'nuget', 'adnotacje z Microsoft.AspNetCore.OpenApi']],
    changed: [['Microsoft.AspNetCore.App', '8.0.11'], ['Microsoft.EntityFrameworkCore', '8.0.11'], ['Npgsql', '8.0.6'], ['Npgsql.EntityFrameworkCore.PostgreSQL', '8.0.11'], ['Serilog', '3.1.1'], ['Swashbuckle.AspNetCore', '6.5.0'], ['Microsoft.OpenApi', '1.6.14'], ['MailKit', '4.3.0'], ['MimeKit', '4.3.0'], ['BouncyCastle.Cryptography', '2.2.1'],
      ['StackExchange.Redis', '2.7.33'], ['System.IdentityModel.Tokens.Jwt', '7.1.2'], ['Microsoft.IdentityModel.Tokens', '7.1.2'], ['Microsoft.IdentityModel.Logging', '7.1.2'], ['chart.js', '4.4.0'], ['bootstrap', '5.3.2'], ['dompurify', '3.0.8'], ['datatables.net', '1.13.8'], ['openssl', '3.0.13'], ['libxml2', '2.9.14', 'wprowadza F-1042'], ['ca-certificates', '20210119'], ['tzdata', '2024a'], ['krb5', '1.18.3']]
  };
  function renderDiff(query) {
    if (!S.vs) { q('diff').innerHTML = '<div class="pj-empty">' + icon('diff') + '<b>Brak wcześniejszego SBOM do porównania</b><span>' + esc(S.release) + ' to pierwsze wydanie linii z SBOM; porównanie pojawi się przy następnym kandydacie.</span></div>'; return; }
    var qf = PJ.fold((query || '').trim());
    function keep(n) { return !qf || PJ.fold(n).indexOf(qf) >= 0; }
    function compBtn(name, inner) { var c = byName[name]; return c ? '<button class="p11-diff-row" type="button" data-p11-comp="' + c.id + '">' + inner + '</button>' : '<div class="p11-diff-row is-static">' + inner + '</div>'; }
    var added = DIFF.added.filter(keep), removed = DIFF.removed.filter(function (x) { return keep(x[0]); }), changed = DIFF.changed.filter(function (x) { return keep(x[0]); });
    q('diff').innerHTML = '<div class="p11-diff-head"><div><span class="p11-diff-k">' + icon('diff') + 'Porównanie SBOM</span><h3><span class="pj-key">2.4.3</span> ' + icon('arrow-r') + ' <span class="pj-key">2.5.0-rc.2</span></h3><span class="pj-muted">ten sam generator (syft 1.57.2), deduplikacja po PURL</span></div>' +
      '<div class="p11-diff-n is-add"><b>+<span data-bind="sbom.added">' + facts.added + '</span></b><span>dodane</span></div><div class="p11-diff-n is-rem"><b>-<span data-bind="sbom.removed">' + facts.removed + '</span></b><span>usunięte</span></div><div class="p11-diff-n is-chg"><b>~<span data-bind="sbom.changed">' + facts.changed + '</span></b><span>zmienione</span></div></div>' +
      '<div class="pj-box is-warn p11-diff-note"><div class="pj-box-title">' + icon('alert') + 'Co wniosła zmiana</div><div class="pj-box-text">Dwie z licencji do sprawdzenia (LGPL-2.1 i nieznana) pochodzą z nowych komponentów: libgcrypt20 i TopologyRenderer; QuestPDF, ImageSharp i OPC UA były już w 2.4.3. Nowy obraz bazowy podniósł libxml2 do 2.12.6, z której jest znalezisko F-1042.</div></div>' +
      '<div class="p11-diff-cols">' +
      '<div class="p11-diff-col is-add"><div class="p11-diff-col-h">' + icon('plus') + 'Dodane<span class="pj-panel-count">' + added.length + '</span></div>' + added.map(function (n) { var c = byName[n]; return compBtn(n, '<span class="p11-diff-name">' + esc(n) + '</span><span class="pj-key">' + esc(c ? c.version : '') + '</span>' + (c && c.review ? PJ.st('warn', 'licencja', 'alert') : '')); }).join('') + '</div>' +
      '<div class="p11-diff-col is-rem"><div class="p11-diff-col-h">' + icon('minus') + 'Usunięte<span class="pj-panel-count">' + removed.length + '</span></div>' + removed.map(function (x) { return '<div class="p11-diff-row is-static"><span class="p11-diff-name">' + esc(x[0]) + '<em>' + esc(x[3]) + '</em></span><span class="pj-key">' + esc(x[1]) + '</span></div>'; }).join('') + '</div>' +
      '<div class="p11-diff-col is-chg"><div class="p11-diff-col-h">' + icon('refresh') + 'Zmienione wersje<span class="pj-panel-count">' + changed.length + '</span></div>' + changed.map(function (x) { var c = byName[x[0]]; return compBtn(x[0], '<span class="p11-diff-name">' + esc(x[0]) + (x[2] ? '<em class="is-bad">' + esc(x[2]) + '</em>' : '') + '</span><span class="p11-diff-ver"><span class="pj-key">' + esc(x[1]) + '</span>' + icon('arrow-r', 'icon-sm') + '<span class="pj-key is-to">' + esc(c ? c.version : '') + '</span></span>'); }).join('') + '</div>' +
      '</div>';
    PJ.hydrate(q('diff'));
  }

  // =============================================================================
  // Export
  // =============================================================================
  function exportWindow(format, only) {
    var vex = /VEX/.test(format);
    var w = PJ.window({ title: vex ? 'Eksport VEX (osobny dokument)' : 'Eksport SBOM 2.5.0-rc.2', icon: 'download', size: 'sm',
      body: '<div class="pj-form"><label>Format</label><select class="select" name="fmt">' + (vex ? S.vexFormats.map(function (f) { return '<option' + (f === format ? ' selected' : '') + '>' + esc(f) + '</option>'; }).join('') : S.formats.map(function (f) { return '<option' + (f === format ? ' selected' : '') + '>' + esc(f) + '</option>'; }).join('')) + '</select>' +
        '<label>Dla kogo</label><select class="select" name="for"><option>Klient: Energetyka Centrum S.A.</option><option>Klient: Szpital Wojewódzki im. Kopernika</option><option>Organ nadzoru rynku (na uzasadniony wniosek)</option><option>Wewnętrznie</option></select>' +
        '<label>Dołącz</label><div class="p11-cbs"><label class="p11-cb"><input type="checkbox" checked name="sig"><span>Podpis cosign (bundle)</span></label><label class="p11-cb"><input type="checkbox" checked name="prov"><span>Provenance SLSA Build L2</span></label>' +
        (vex ? '' : '<label class="p11-cb"><input type="checkbox" name="vex"><span>VEX jako osobny plik obok SBOM</span></label>') + '</div>' +
        '<span class="pj-form-hint">' + (vex ? 'VEX zawiera tylko decyzje: propozycje agenta bez decyzji Security nie trafiają do dokumentu.' : (only ? only + ' zaznaczonych komponentów' : F.int(S.total) + ' komponentów') + '; każdy ze skrótem SHA-512 i licencją SPDX. Według BSI TR-03183-2 SBOM nie zawiera informacji o podatnościach.') + '</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>' + icon('download') + 'Pobierz</button>',
      onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () { var f = bd.querySelector('[name="fmt"]').value; w.close(); PJ.toast('Pobieranie: nextapp-2.5.0-rc.2.' + (/SPDX/.test(f) ? 'spdx.json' : /CSAF/.test(f) ? 'csaf-vex.json' : /VEX/.test(f) ? 'vex.cdx.json' : 'cdx.json') + ' (' + f + ')'); }); } });
  }
  PJ.registerMenu('p11-export', function () {
    return [{ header: 'SBOM (bez podatności)' }].concat(S.formats.map(function (f, i) { return { label: f, icon: 'file-code', end: i === 0 ? 'domyślny' : '', run: function () { exportWindow(f); } }; }),
      [{ sep: true }, { header: 'VEX (osobny dokument)' }], S.vexFormats.map(function (f) { return { label: f, icon: 'shield', run: function () { exportWindow(f); } }; }),
      [{ sep: true }, { note: 'Według BSI TR-03183-2 podatności nie wchodzą do SBOM; ich status jest w VEX.' }]);
  });
  if (q('rel')) q('rel').textContent = S.release;
  PJ.registerMenu('p11-release', function () {
    if (IS_TF) return [{ header: 'SBOM wydania' }, { label: S.release, end: 'beta, 26.11', checked: true, run: function () { setView('komponenty'); } }];
    return [{ header: 'SBOM wydania' }, { label: '2.5.0-rc.2', end: 'kandydat, 03.12', checked: true, run: function () { setView('komponenty'); } },
      { label: '2.4.3 · porównaj z rc.2', icon: 'diff', end: 'wydane 22.10', run: function () { setView('porownanie'); } },
      { label: '2.5.0-rc.1', end: 'zastąpiony', disabled: 'SBOM kandydata rc.1 jest zarchiwizowany razem z kandydatem; wydania klientów: 2.4.3 i 2.3.9' },
      { label: '2.3.9 · pobierz', icon: 'download', end: 'wydane 19.08', run: function () { PJ.toast('Pobieranie SBOM NextApp 2.3.9 (CycloneDX 1.6, podpisany)'); } }];
  });

  // =============================================================================
  // View switch and events
  // =============================================================================
  var view = 'komponenty';
  function setView(v) {
    view = v;
    q('view').querySelectorAll('[data-view]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-view') === v); });
    q('table').hidden = v !== 'komponenty'; q('summary').hidden = v !== 'komponenty'; q('chips').hidden = v !== 'komponenty'; q('cols').hidden = v !== 'komponenty';
    q('diff').hidden = v !== 'porownanie';
    q('search').value = ''; t.setSearch('');
    q('search').placeholder = v === 'porownanie' ? 'Szukaj w porównaniu' : 'Szukaj komponentu';
    if (v === 'porownanie') renderDiff(''); else t.fit();
  }
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-view], [data-p11-act], [data-p11-comp], [data-p11-lic], [data-p11="cols"]');
    if (!b || !doc.querySelector('.app').contains(b)) return;
    if (b.hasAttribute('data-view')) { setView(b.getAttribute('data-view')); return; }
    if (b.getAttribute('data-p11') === 'cols') { t.columnsMenu(b); return; }
    if (b.hasAttribute('data-p11-comp')) { var c = all.filter(function (x) { return x.id === b.getAttribute('data-p11-comp'); })[0]; showComponent(c, { scroll: view !== 'porownanie', tab: b.closest('.p11-tree, .p11-kid') || b.classList.contains('p11-kid') ? 'drzewo' : undefined }); return; }
    if (b.hasAttribute('data-p11-lic')) { chips.set('licencja', b.getAttribute('data-p11-lic')); return; }
    var act = b.getAttribute('data-p11-act'), ref = b.getAttribute('data-ref');
    if (act === 'review') chips.set('licencja', 'review');
    else if (act === 'vulns') chips.set('podatnosci', 'tak');
    else if (act === 'sign') signCtx();
    else if (act === 'checks') checksCtx('bsi');
    else if (act === 'clear') { chips.clear(); t.setFilter(filterFn({})); }
    else if (act === 'lic-ok') { var c2 = all.filter(function (x) { return x.id === ref; })[0], was = c2.review; c2.review = null; t.update(ref); showComponent(c2); PJ.toast('Licencja ' + c2.name + ' oznaczona jako sprawdzona', { undo: function () { c2.review = was; t.update(ref); showComponent(c2); } }); }
    else if (act === 'lic-task') taskFor(all.filter(function (x) { return x.id === ref; })[0]);
  });
  PJ.on('project', function (p) {
    if (p.id === 'nextapp') { t.setRows(all); return; }
    t.setRows([]); PJ.ctx(null);
    PJ.toast('SBOM projektu ' + p.name + ': generator SBOM nie jest jeszcze włączony dla tego projektu', { tone: 'info' });
  });

  // =============================================================================
  // Scenes
  // =============================================================================
  renderSummary();
  // the component opened at start: libxml2 (F-1042) in NextApp, rustls-webpki (F-2014) in TentaFlow
  var START = IS_TF ? byName['rustls-webpki'] : byName.libxml2;
  var wide = PJ.bp() === 'wide';
  if (sc.scene === 'porownanie') { setView('porownanie'); showComponent(START, { tab: 'drzewo', open: wide }); }
  else {
    setView('komponenty');
    showComponent(START, { tab: 'drzewo', open: wide });
    // the table measures itself in the next frame; scroll to the selected row after that
    requestAnimationFrame(function () { requestAnimationFrame(function () { t.activate(START.id, { open: false }); }); });
  }
})();
