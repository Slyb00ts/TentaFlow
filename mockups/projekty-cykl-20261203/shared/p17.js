// ===== File: p17.js - P17 Integracje git (Organizacja): providers and what we take from them, repositories -> projects, webhook deliveries, linked accounts, events as procedure messages =====
// Views of one toolbar switch: przeglad | repozytoria | webhooki | konta | zdarzenia (also ?scene=). Tables use PJ.table,
// rows open the context panel. Owner decision: from the git provider we take only code, events and the state of PR/MR and
// CI; SBOM and every scan come from our own services (P20).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene(), G = D.git;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var VIEWS = ['przeglad', 'repozytoria', 'webhooki', 'konta', 'zdarzenia'];
  var view = sc.param('scene') && VIEWS.indexOf(sc.scene) >= 0 ? sc.scene : PJ.ui.get('view', 'przeglad');
  if (VIEWS.indexOf(view) < 0) view = 'przeglad';
  function q(n) { return doc.querySelector('[data-p17="' + n + '"]'); }
  function host(v) { return doc.querySelector('[data-p17-view="' + v + '"]'); }
  var PROV = { gitlab: { label: 'GitLab', icon: 'repo' }, github: { label: 'GitHub', icon: 'git' } };
  function provBadge(p) { return '<span class="p17-prov" data-prov="' + p + '">' + icon(PROV[p].icon) + PROV[p].label + '</span>'; }

  // =============================================================================
  // Data of this screen, built from PJ_DATA.git, projects and merge requests
  // =============================================================================
  var nextapp = D.project('nextapp'), tf = D.project('tentaflow');
  // the attached repositories are PJ_DATA.repos (the same list as P22); the integration also offers unattached ones
  var HOOK = { 'r-nextapp': 'projekt + grupa dcim', 'r-docs': 'grupa dcim' };
  var repos = D.repos.map(function (r) {
    return { id: r.id, provider: r.provider, url: r.url, project: r.project, branch: r.branch, commit: r.commit.sha, hook: HOOK[r.id] || (r.provider === 'github' ? 'GitHub App' : 'grupa dcim'), hookOk: true,
      last: r.commit.at, lastWhat: 'push ' + r.branch + ': ' + r.commit.msg, data: !!r.item };
  }).concat([
    { id: 'r-poc', provider: 'gitlab', url: G.gitlab.host + '/dcim/nextapp-mobile-poc', project: null, branch: 'main', commit: '51d0b2e', hook: 'grupa dcim', hookOk: true, last: '2026-11-28T15:02', lastWhat: 'push main', data: false }
  ]);
  function mrNum(id) { var m = D.mr(id); return m ? m.num : ''; }
  var deliveries = [
    { id: 'd1', at: '2026-12-03T10:29', provider: 'gitlab', event: 'push', repo: 'r-nextapp', ref: 'task:NA-231', what: 'gałąź NA-231-opc-import-batch, 2 commity', code: 200, state: 'ok', ms: 84 },
    { id: 'd2', at: '2026-12-03T10:24', provider: 'gitlab', event: 'pipeline', repo: 'r-nextapp', ref: 'mr:mr-481', what: '#18421 (MR ' + mrNum('mr-481') + ') zakończony: sukces', code: 200, state: 'ok', ms: 91 },
    { id: 'd3', at: '2026-12-03T10:12', provider: 'github', event: 'check_suite', repo: 'r-tf', ref: 'mr:pr-88', what: mrNum('pr-88') + ': checki zakończone', code: 200, state: 'ok', ms: 120 },
    { id: 'd4', at: '2026-12-03T10:05', provider: 'gitlab', event: 'push', repo: 'r-nextapp', ref: null, what: 'gałąź main @ ' + nextapp.repo.commit + ' (synchronizacja Danych)', code: 200, state: 'ok', ms: 77 },
    { id: 'd5', at: '2026-12-03T09:40', provider: 'github', event: 'push', repo: 'r-tfdocs', ref: null, what: 'gałąź main, 1 commit', code: 200, state: 'ok', ms: 102 },
    { id: 'd6', at: '2026-12-03T09:31', provider: 'gitlab', event: 'merge_request', repo: 'r-nextapp', ref: 'mr:mr-482', what: mrNum('mr-482') + ' otwarty (NA-224)', code: 200, state: 'ok', ms: 88 },
    { id: 'd7', at: G.failed[0].at, provider: 'gitlab', event: 'pipeline', repo: 'r-nextapp', ref: 'mr:mr-479', what: '#18409 (MR ' + mrNum('mr-479') + ') zakończony: błąd', code: 502, state: G.failed[0].redelivered ? 'ponowione' : 'blad', ms: 30000, retried: '2026-12-03T09:14' },
    { id: 'd8', at: '2026-12-03T08:55', provider: 'gitlab', event: 'merge_request', repo: 'r-nextapp', ref: 'mr:mr-478', what: mrNum('mr-478') + ': review zatwierdzony', code: 200, state: 'ok', ms: 95 },
    { id: 'd9', at: '2026-12-03T08:20', provider: 'github', event: 'pull_request', repo: 'r-tf', ref: 'mr:pr-88', what: mrNum('pr-88') + ' otwarty', code: 200, state: 'ok', ms: 110 }
  ];
  // GitLab: whole organisation (accounts linked by e-mail domain); GitHub: the TentaFlow team only
  var GL_UNLINKED = ['mk', 'rk'], GH_TEAM = ['mn', 'pz', 'jw', 'kd', 'jm'], GH_LINKED = ['mn', 'pz', 'jw'];
  var accounts = D.people.map(function (p) {
    return { id: p.id, gitlab: GL_UNLINKED.indexOf(p.id) < 0 ? p.id + '@' + G.gitlab.host.replace('gitlab.', '') : null, github: GH_TEAM.indexOf(p.id) < 0 ? 'na' : GH_LINKED.indexOf(p.id) >= 0 ? p.first.toLowerCase() + '-solutio' : null, reminded: null };
  });
  var events = [
    { id: 'e-push', gl: 'push (gałąź z kluczem)', gh: 'push', msg: 'Commit przy zadaniu', steps: 'Rozwój funkcji: Implementacja · Obsługa błędu: Poprawka', on: true },
    { id: 'e-open', gl: 'merge_request: open', gh: 'pull_request: opened', msg: 'Żądanie scalenia otwarte', steps: 'krok Code review (oba przepływy)', on: true },
    { id: 'e-review', gl: 'merge_request: approved', gh: 'pull_request_review: approved', msg: 'Review zatwierdzony', steps: 'Code review → Testy', on: true },
    { id: 'e-ci', gl: 'pipeline', gh: 'check_suite: completed', msg: 'Wynik CI', steps: 'czerwony wynik zatrzymuje przejście do Testów', on: true },
    { id: 'e-merge', gl: 'merge_request: merge', gh: 'pull_request: closed (merged)', msg: 'Scalone', steps: 'Obsługa błędu: Backport · Wydanie: zawartość z git', on: true },
    { id: 'e-tag', gl: 'tag_push', gh: 'release: published', msg: 'Tag wydania', steps: 'Wydanie: Publikacja', on: true },
    { id: 'e-issue', gl: 'issue', gh: 'issues', msg: 'nie dotyczy', steps: 'Issues bez synchronizacji w pierwszym wydaniu', on: false, fixed: true }
  ];

  // =============================================================================
  // View: Przegląd (owner decision, two providers, table of differences)
  // =============================================================================
  function providerCard(p) {
    var gl = p === 'gitlab';
    var rows = gl ? [['Instancja', '<span class="pj-key">' + esc(G.gitlab.host) + '</span> (self-managed, plan ' + esc(G.gitlab.plan) + ')'], ['Webhooki', 'projektu i grupy <span class="pj-key">dcim</span>'], ['Status zwrotny', 'commit status w MR'],
      ['Konta', '<b data-bind="git.gitlab">' + D.facts.git.gitlab + '</b> połączone przez domenę'], ['Repozytoria', repos.filter(function (r) { return r.provider === 'gitlab'; }).length + '']]
      : [['Aplikacja', 'GitHub App „' + esc(G.github.app) + '” w organizacji <span class="pj-key">' + esc(G.github.org) + '</span>'], ['Webhooki', 'jeden adres aplikacji, routing po repozytorium'], ['Status zwrotny', 'check runs w PR'],
        ['Konta', '<b data-bind="git.github">' + D.facts.git.github + '</b> połączone („Połącz konto”)'], ['Repozytoria', esc(G.github.repos.join(', '))]];
    return '<article class="p17-card"><header class="p17-card-head"><span class="p17-card-ico" data-prov="' + p + '">' + icon(PROV[p].icon) + '</span><span class="cell-2"><b>' + (gl ? 'GitLab' : 'GitHub App') + '</b><span class="cell-sub">' + (gl ? esc(G.gitlab.host) : 'github.com/' + esc(G.github.org)) + '</span></span>' +
      PJ.st('ok', 'połączony') + '<button class="pj-icon-btn" type="button" data-menu="p17-prov" data-ref="' + p + '" aria-label="Więcej" aria-haspopup="menu">' + icon('more') + '</button></header>' +
      '<dl class="pj-props">' + rows.map(function (r) { return '<dt>' + r[0] + '</dt><dd>' + r[1] + '</dd>'; }).join('') + '</dl>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p17="test" data-prov="' + p + '">' + icon('activity') + 'Testuj połączenie</button><button class="btn btn-sm btn-ghost" type="button" data-p17="goto" data-arg="konta">' + icon('users') + 'Konta</button></div></article>';
  }
  var DIFF = [
    ['Żądanie scalenia', 'merge request (MR)', 'pull request (PR)', 1],
    ['Status zwrotny', 'commit status', 'check runs', 1],
    ['Webhooki', 'projektu i grupy (plan Premium)', 'jeden adres GitHub App', 1],
    ['Przebiegi CI', 'pipeline', 'Actions (check suite)', 1],
    ['Łączenie kont', 'domena e-mail albo OIDC', '„Połącz konto”', 1],
    ['Reguły zatwierdzania', 'approval rules', 'branch protection, CODEOWNERS', 1],
    ['SBOM', 'dependency list (Ultimate)', 'dependency graph SBOM', 0, 'Generator SBOM (syft)'],
    ['Alerty podatności', 'dependency i container scanning (Ultimate)', 'Dependabot alerts', 0, 'trivy, grype, osv-scanner'],
    ['Sekrety', 'secret detection', 'secret scanning', 0, 'gitleaks'],
    ['Analiza kodu', 'GitLab SAST', 'CodeQL', 0, 'opengrep albo semgrep CE']
  ];
  function renderOverview() {
    host('przeglad').innerHTML = '<div class="p17-inner">' +
      '<div class="p17-rule">' + icon('shield-check') + '<div><b>Od dostawcy git bierzemy tylko kod, zdarzenia oraz stan PR/MR i CI. SBOM i skany robimy sami.</b>' +
      '<span>Własne usługi (syft, trivy, grype, osv-scanner, gitleaks, opengrep, ZAP) w przypiętych wersjach działają tak samo na GitLab Premium, GitHub i każdym innym repozytorium. Zmiana dostawcy albo planu licencji nie zmienia dowodów zgodności.</span></div>' +
      '<a class="btn btn-sm" href="p20-uslugi-bezpieczenstwa.html">' + icon('services') + 'Serwisy → Bezpieczeństwo</a></div>' +
      '<div class="p17-cards">' + providerCard('gitlab') + providerCard('github') + '</div>' +
      '<section class="p17-sec"><div class="pj-sec-title">' + icon('columns') + 'Co daje dostawca i co z tego bierzemy</div><div class="p17-tablewrap"><table class="pj-matrix p17-diff"><thead><tr><th>Obszar</th><th>GitLab</th><th>GitHub</th><th>TentaFlow</th></tr></thead><tbody>' +
      DIFF.map(function (r) { return '<tr' + (r[3] ? '' : ' class="is-own"') + '><td><b>' + r[0] + '</b></td><td>' + esc(r[1]) + '</td><td>' + esc(r[2]) + '</td><td>' + (r[3] ? PJ.st('ok', 'bierzemy') : PJ.st('accent', 'własne: ' + r[4], 'shield')) + '</td></tr>'; }).join('') +
      '</tbody></table></div><div class="p17-foot">Ostatnie doręczenie webhooka ' + F.timeOrDt(G.lastDelivery) + ' · ' + G.failed.length + ' nieudane dziś (' + F.timeOrDt(G.failed[0].at) + '), ' + (G.failed[0].redelivered ? 'doręczone ponownie' : 'czeka') + ' · <button class="pj-link" type="button" data-p17="goto" data-arg="webhooki">Doręczenia</button></div></section></div>';
    PJ.hydrate(host('przeglad'));
  }
  PJ.registerMenu('p17-prov', function (anchor, p) {
    var name = p === 'gitlab' ? 'GitLab' : 'GitHub App';
    return [{ header: name }, { label: 'Testuj połączenie', icon: 'activity', run: function () { testConn(p); } },
      { label: 'Odśwież uprawnienia', icon: 'refresh', run: function () { PJ.toast(name + ': uprawnienia odczytane (repozytoria, webhooki, status zwrotny)'); } },
      { label: 'Kopiuj adres webhooka', icon: 'copy', run: function () { PJ.copy('https://tentaflow.solutio.pl/integrations/' + p + '/webhook', 'Adres webhooka skopiowany'); } },
      { sep: true }, { label: 'Odłącz', icon: 'x-circle', danger: true, disabled: 'Repozytoria ' + name + ' są przypisane do projektów; najpierw je odepnij' }];
  });
  function testConn(p) { PJ.toast((p === 'gitlab' ? G.gitlab.host : 'GitHub App') + ': połączenie działa, odpowiedź w ' + (p === 'gitlab' ? 64 : 182) + ' ms, uprawnienia kompletne', { icon: 'check-circle' }); }

  // =============================================================================
  // Tables: repositories, deliveries, accounts
  // =============================================================================
  var tables = {};
  function repoProject(r) { return r.project ? D.project(r.project) : null; }
  function makeRepos() {
    return PJ.table(host('repozytoria'), {
      name: 'repozytoria', label: 'Repozytoria', rows: repos,
      columns: [
        { key: 'url', label: 'Repozytorium', flex: 240, ideal: 300, grow: 3, pri: 1, sort: function (r) { return r.url; }, render: function (r) { return '<span class="cell-ico" data-prov="' + r.provider + '">' + icon(PROV[r.provider].icon) + '</span><span class="cell-2"><span class="cell-title p17-mono">' + esc(r.url) + '</span><span class="cell-sub">' + PROV[r.provider].label + (r.note ? ' · ' + esc(r.note) : '') + '</span></span>'; } },
        { key: 'project', label: 'Projekt', width: 170, pri: 1, sort: function (r) { var p = repoProject(r); return p ? p.name : '~'; }, render: function (r) { var p = repoProject(r); return p ? '<span class="cell-2"><span class="cell-title p17-small">' + esc(p.name) + '</span><span class="cell-sub">' + (r.data ? 'Repozytoria i Dane' : 'Repozytoria') + '</span></span>' : '<button class="btn btn-sm" type="button" data-p17="assign" data-arg="' + r.id + '">' + icon('link') + 'Przypisz</button>'; } },
        { key: 'branch', label: 'Gałąź', width: 140, pri: 4, sort: function (r) { return r.branch; }, render: function (r) { return '<span class="pj-key">' + esc(r.branch) + ' @ ' + esc(r.commit) + '</span>'; } },
        { key: 'hook', label: 'Webhook', width: 170, pri: 3, sort: function (r) { return r.hook; }, render: function (r) { return PJ.st(r.hookOk ? 'ok' : 'bad', r.hook); } },
        { key: 'last', label: 'Ostatnie zdarzenie', width: 200, pri: 2, sort: function (r) { return r.last; }, render: function (r) { return '<span class="cell-2"><span class="cell-title p17-small">' + F.timeOrDt(r.last) + '</span><span class="cell-sub">' + esc(r.lastWhat) + '</span></span>'; } },
        { key: 'more', label: '', width: 40, pri: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p17-repo" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (r) { var p = repoProject(r); return r.url + ' ' + (p ? p.name : 'nieprzypisane'); },
      onOpen: function (r) { repoCtx(r); },
      foot: function (v, all) { var un = all.filter(function (r) { return !r.project; }).length; return '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'repozytorium', 'repozytoria', 'repozytoriów') + '</span><span class="pj-sep-dot"></span><span>' + un + ' nieprzypisane</span><span class="pj-sep-dot"></span><span>synchronizacja gałęzi co 15 min i po każdym push</span>'; }
    });
  }
  function repoCtx(r, o) {
    var p = repoProject(r), list = deliveries.filter(function (d) { return d.repo === r.id; });
    PJ.ctx({ type: 'Repozytorium · ' + PROV[r.provider].label, icon: PROV[r.provider].icon, title: r.url, sub: p ? PJ.st('ok', p.name) : PJ.st('warn', 'nieprzypisane'), menu: function () { return repoMenu(r); },
      tabs: [{ id: 'repo', label: 'Repozytorium', render: function () {
        return '<dl class="pj-props"><dt>Projekt</dt><dd>' + (p ? esc(p.name) : 'brak') + '</dd><dt>Gałąź</dt><dd><span class="pj-key">' + esc(r.branch) + ' @ ' + esc(r.commit) + '</span></dd><dt>Webhook</dt><dd>' + esc(r.hook) + '</dd><dt>W Danych</dt><dd>' + (r.data ? 'indeksowane (kod jako fragmenty z numerami linii)' : 'nie') + '</dd>' +
          '<dt>Bierzemy</dt><dd>kod, zdarzenia, stan PR/MR i CI</dd><dt>Nie bierzemy</dt><dd>SBOM, alerty i skany dostawcy</dd></dl>' +
          '<section><div class="pj-sec-title">' + icon('activity') + 'Ostatnie doręczenia</div>' + (list.length ? list.map(function (d) { return '<div class="p17-mini">' + stateSt(d) + '<span>' + F.timeOrDt(d.at) + ' · ' + esc(d.event) + '</span><span class="pj-muted">' + esc(d.what) + '</span></div>'; }).join('') : '<div class="pj-muted">Brak doręczeń dziś.</div>') + '</section>' +
          (p ? '<div class="pj-actions"><a class="btn btn-sm" href="p22-repozytoria.html' + (p.id === 'nextapp' ? '' : '?projekt=' + p.id) + '">' + icon('repo') + 'Repozytoria projektu ' + esc(p.name) + '</a></div><div class="pj-form-hint">Z zadań tego projektu powstają gałęzie i MR w tym repozytorium; widać je na zadaniu i w Repozytoriach projektu.</div>' : '') +
          (p ? '' : '<div class="pj-actions"><button class="btn btn-primary btn-sm" type="button" data-p17="assign" data-arg="' + r.id + '">' + icon('link') + 'Przypisz do projektu</button></div>');
      } }] }, o);
  }
  function repoMenu(r) {
    return [{ label: r.project ? 'Zmień projekt…' : 'Przypisz do projektu…', icon: 'link', run: function () { assignWindow(r.id); } },
      { label: 'Synchronizuj teraz', icon: 'refresh', run: function () { r.last = D.NOW; r.lastWhat = 'synchronizacja ręczna'; tables.repozytoria.update(r.id); PJ.toast('Synchronizacja ' + r.url + ': 0 nowych commitów od ' + r.commit); } },
      { label: 'Kopiuj adres', icon: 'copy', run: function () { PJ.copy('https://' + r.url, 'Adres repozytorium skopiowany'); } },
      { sep: true }, { label: 'Odepnij od projektu', icon: 'x-circle', danger: true, disabled: r.project ? undefined : 'Repozytorium nie jest przypisane', run: function () { var was = r.project; r.project = null; tables.repozytoria.update(r.id); PJ.toast('Odpięto ' + r.url + '. Webhooki tego repozytorium przestają trafiać do procedur', { undo: function () { r.project = was; tables.repozytoria.update(r.id); } }); } }];
  }
  PJ.registerMenu('p17-repo', function (anchor, id) { var r = repos.filter(function (x) { return x.id === id; })[0]; return r ? repoMenu(r) : []; });
  function assignWindow(id) {
    var r = repos.filter(function (x) { return x.id === id; })[0] || repos.filter(function (x) { return !x.project; })[0];
    if (!r) { PJ.toast('Wszystkie repozytoria są przypisane', { tone: 'info' }); return; }
    var w = PJ.window({ title: 'Przypisz repozytorium', icon: 'link', size: 'sm',
      body: '<div class="pj-form"><label>Repozytorium</label><select class="select" name="repo">' + repos.map(function (x) { return '<option value="' + x.id + '"' + (x === r ? ' selected' : '') + '>' + esc(x.url) + '</option>'; }).join('') + '</select>' +
        '<label>Projekt</label><select class="select" name="proj">' + D.projects.filter(function (p) { return p.modules.indexOf('repozytoria') >= 0 || p.type === 'produkt'; }).map(function (p) { return '<option value="' + p.id + '">' + esc(p.name) + '</option>'; }).join('') + '</select>' +
        '<label>W Danych</label><button class="toggle on" type="button" role="switch" aria-checked="true" data-p17w="data" aria-label="Indeksuj w Danych"></button><span class="pj-form-hint">Kod trafi do Danych projektu jako fragmenty z numerami linii.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p17w="ok">' + icon('link') + 'Przypisz</button>',
      onOpen: function (bd) {
        var tg = bd.querySelector('[data-p17w="data"]');
        tg.addEventListener('click', function () { var on = !tg.classList.contains('on'); tg.classList.toggle('on', on); tg.setAttribute('aria-checked', String(on)); });
        bd.querySelector('[data-p17w="ok"]').addEventListener('click', function () {
          var rr = repos.filter(function (x) { return x.id === bd.querySelector('[name="repo"]').value; })[0], pid = bd.querySelector('[name="proj"]').value, was = { p: rr.project, d: rr.data };
          rr.project = pid; rr.data = tg.classList.contains('on');
          w.close();
          showView('repozytoria');
          tables.repozytoria.update(rr.id);
          tables.repozytoria.activate(rr.id, { open: false });
          repoCtx(rr);
          PJ.toast(rr.url + ' → ' + D.project(pid).name + '. Zdarzenia trafiają do procedur projektu', { undo: function () { rr.project = was.p; rr.data = was.d; tables.repozytoria.update(rr.id); } });
        });
      } });
  }

  // ----- deliveries -----
  function stateSt(d) { return d.state === 'ok' ? PJ.st('ok', 'doręczone') : d.state === 'ponowione' ? PJ.st('info', 'doręczone ponownie') : d.state === 'trwa' ? PJ.st('info busy', 'doręczanie') : PJ.st('bad', 'nieudane'); }
  function repoOf(d) { return repos.filter(function (r) { return r.id === d.repo; })[0]; }
  function makeDeliveries() {
    return PJ.table(host('webhooki'), {
      name: 'webhooki', label: 'Doręczenia webhooków', rows: deliveries,
      columns: [
        { key: 'at', label: 'Czas', width: 74, pri: 1, sort: function (d) { return d.at; }, render: function (d) { return '<span class="p17-small">' + F.timeOrDt(d.at) + '</span>'; } },
        { key: 'event', label: 'Zdarzenie', flex: 230, ideal: 300, grow: 3, pri: 1, sort: function (d) { return d.event; }, render: function (d) { return '<span class="cell-ico" data-prov="' + d.provider + '">' + icon(PROV[d.provider].icon) + '</span><span class="cell-2"><span class="cell-title p17-small"><span class="pj-key">' + esc(d.event) + '</span> ' + esc(d.what) + '</span><span class="cell-sub">' + esc(repoOf(d).url) + '</span></span>'; } },
        { key: 'ref', label: 'Powiązanie', width: 110, pri: 3, sort: function (d) { return d.ref || '~'; }, render: function (d) { if (!d.ref) return '<span class="pj-muted">-</span>'; var info = PJ.entityInfo(d.ref); return info ? '<button class="pj-key" type="button" data-open-tab="' + d.ref + '">' + esc(info.key || info.title) + '</button>' : ''; } },
        { key: 'code', label: 'Odpowiedź', width: 100, pri: 4, align: 'end', sort: function (d) { return d.code; }, render: function (d) { return '<span class="cell-2 p17-end"><span class="cell-title p17-small' + (d.code >= 400 ? ' p17-bad' : '') + '">' + d.code + '</span><span class="cell-sub">' + (d.ms >= 30000 ? 'limit 30 s' : d.ms + ' ms') + '</span></span>'; } },
        { key: 'state', label: 'Stan', width: 190, pri: 1, sort: function (d) { return d.state; }, render: function (d) { return '<span class="cell-2">' + stateSt(d) + (d.retried ? '<span class="cell-sub">ponownie ' + F.timeOrDt(d.retried) + ', 200</span>' : '') + '</span>'; } },
        { key: 'act', label: '', width: 168, pri: 2, sort: false, render: function (d) { return d.state === 'ok' ? '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p17-del" data-ref="' + d.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>' : '<button class="btn btn-sm" type="button" data-p17="redeliver" data-arg="' + d.id + '"' + (d.state === 'trwa' ? ' aria-disabled="true" data-tip="Doręczanie w toku"' : '') + '>' + icon('refresh') + 'Doręcz ponownie</button>'; } }
      ],
      search: function (d) { return d.event + ' ' + d.what + ' ' + repoOf(d).url + ' ' + (d.ref || ''); },
      rowClass: function (d) { return d.state === 'ok' ? '' : 'p17-row-warn'; },
      onOpen: function (d) { deliveryCtx(d); },
      foot: function (v, all) { var bad = all.filter(function (d) { return d.state !== 'ok'; }).length; return '<span><b>' + all.length + '</b> doręczeń dziś</span><span class="pj-sep-dot"></span><span>' + bad + ' ' + PJ.plural(bad, 'nieudane', 'nieudane', 'nieudanych') + ' (ponowione)</span><span class="pj-sep-dot"></span><span>ostatnie ' + F.timeOrDt(G.lastDelivery) + '</span><span class="pj-spacer"></span><span class="pj-muted">po przerwie łączności stan uzgadniamy przez API dostawcy</span>'; }
    });
  }
  function deliveryCtx(d, o) {
    var r = repoOf(d);
    PJ.ctx({ type: 'Doręczenie webhooka · ' + PROV[d.provider].label, icon: 'activity', key: d.event, title: d.what.charAt(0).toUpperCase() + d.what.slice(1), sub: stateSt(d) + '<span>' + F.dt(d.at) + '</span>',
      menu: function () { return deliveryMenu(d); },
      tabs: [{ id: 'dor', label: 'Doręczenie', render: function () {
        return '<dl class="pj-props"><dt>Repozytorium</dt><dd><span class="pj-key">' + esc(r.url) + '</span></dd><dt>Nagłówek</dt><dd><span class="pj-key">' + (d.provider === 'gitlab' ? 'X-Gitlab-Event: ' + ({ push: 'Push Hook', pipeline: 'Pipeline Hook', merge_request: 'Merge Request Hook' }[d.event] || d.event) : 'X-GitHub-Event: ' + d.event) + '</span></dd>' +
          '<dt>Podpis</dt><dd>' + (d.provider === 'gitlab' ? 'X-Gitlab-Token zgodny' : 'X-Hub-Signature-256 zgodny') + '</dd><dt>Odpowiedź</dt><dd>' + d.code + (d.code >= 400 ? ' (serwer zajęty, limit 30 s)' : '') + '</dd>' +
          '<dt>Korelacja</dt><dd>' + (d.ref ? 'po kluczu zadania w gałęzi i tytule → ' + esc((PJ.entityInfo(d.ref) || {}).key || '') : 'bez klucza zadania (tylko synchronizacja)') + '</dd><dt>Wiadomość</dt><dd>' + esc(msgFor(d.event)) + '</dd></dl>' +
          (d.state !== 'ok' ? '<div class="pj-box' + (d.state === 'blad' ? ' is-bad' : '') + '"><div class="pj-box-title">' + icon('refresh') + (d.retried ? 'Doręczone ponownie ' + F.timeOrDt(d.retried) : 'Nie doręczone') + '</div><div class="pj-box-text">Pierwsza próba skończyła się kodem ' + d.code + '. Zdarzenia nie giną: po przerwie stan uzgadniamy przez API dostawcy.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p17="redeliver" data-arg="' + d.id + '">' + icon('refresh') + 'Doręcz ponownie</button></div></div>' : '');
      } }] }, o);
  }
  function msgFor(ev) { return { push: 'Commit przy zadaniu', pipeline: 'Wynik CI', check_suite: 'Wynik CI', merge_request: 'Żądanie scalenia', pull_request: 'Żądanie scalenia' }[ev] || 'zdarzenie git'; }
  function deliveryMenu(d) { return [{ label: 'Doręcz ponownie', icon: 'refresh', run: function () { redeliver(d.id); } }, { label: 'Kopiuj identyfikator doręczenia', icon: 'copy', run: function () { PJ.copy(d.id + '-' + d.at.replace(/\D/g, ''), 'Identyfikator skopiowany'); } }]; }
  PJ.registerMenu('p17-del', function (anchor, id) { var d = deliveries.filter(function (x) { return x.id === id; })[0]; return d ? deliveryMenu(d) : []; });
  function redeliver(id) {
    var d = deliveries.filter(function (x) { return x.id === id; })[0];
    if (!d || d.state === 'trwa') return;
    var was = { state: d.state, retried: d.retried, code: d.code, ms: d.ms };
    d.state = 'trwa';
    tables.webhooki.update(d.id);
    function done() {
      d.state = 'ponowione'; d.retried = D.NOW; d.code = 200; d.ms = 96;
      tables.webhooki.update(d.id);
      if (tables.webhooki.active() === d.id) deliveryCtx(d, { open: false });
      PJ.toast('Doręczono ponownie: ' + d.event + ' (' + repoOf(d).url + '), odpowiedź 200', { undo: function () { d.state = was.state; d.retried = was.retried; d.code = was.code; d.ms = was.ms; tables.webhooki.update(d.id); } });
    }
    if (reduce) done(); else setTimeout(done, 900);
  }

  // ----- accounts -----
  function accCell(v, prov) {
    if (v === 'na') return '<span class="pj-muted">nie dotyczy</span>';
    if (v) return '<span class="cell-2"><span class="cell-title p17-small">' + PJ.st('ok', 'połączone') + '</span><span class="cell-sub">' + esc(v) + '</span></span>';
    return PJ.st('warn', prov === 'gitlab' ? 'brak konta w domenie' : 'niepołączone');
  }
  function makeAccounts() {
    return PJ.table(host('konta'), {
      name: 'konta', label: 'Konta użytkowników', rows: accounts,
      columns: [
        { key: 'who', label: 'Osoba', flex: 200, ideal: 240, grow: 2, pri: 1, sort: function (a) { return D.person(a.id).name; }, render: function (a) { var p = D.person(a.id); return PJ.avatar(a.id, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub">' + esc(p.fn) + '</span></span>'; } },
        { key: 'gitlab', label: 'GitLab', width: 220, pri: 1, sort: function (a) { return a.gitlab ? 1 : 0; }, render: function (a) { return accCell(a.gitlab, 'gitlab'); } },
        { key: 'github', label: 'GitHub', width: 190, pri: 1, sort: function (a) { return a.github === 'na' ? 2 : a.github ? 1 : 0; }, render: function (a) { return accCell(a.github, 'github'); } },
        { key: 'act', label: '', width: 170, pri: 2, sort: false, render: function (a) { var need = !a.gitlab || a.github === null; if (!need) return ''; return a.reminded ? '<span class="pj-muted p17-small">przypomniano ' + F.timeOrDt(a.reminded) + '</span>' : '<button class="btn btn-sm" type="button" data-p17="remind" data-arg="' + a.id + '">' + icon('mail') + 'Przypomnij</button>'; } }
      ],
      search: function (a) { var p = D.person(a.id); return p.name + ' ' + p.fn; },
      rowClass: function (a) { return !a.gitlab || a.github === null ? 'p17-row-warn' : ''; },
      onOpen: function (a) { PJ.showEntity('person:' + a.id); },
      foot: function () { return '<span>GitLab <b data-bind="git.gitlab">' + D.facts.git.gitlab + '</b></span><span class="pj-sep-dot"></span><span>GitHub <b data-bind="git.github">' + D.facts.git.github + '</b></span><span class="pj-sep-dot"></span><span>niepołączone konto: commity i review tej osoby nie trafiają do jej zadań</span>'; }
    });
  }
  function unlinked() { return accounts.filter(function (a) { return (!a.gitlab || a.github === null) && !a.reminded; }); }
  function remind(list) {
    if (!list.length) { PJ.toast('Wszyscy niepołączeni dostali już przypomnienie', { tone: 'info' }); return; }
    list.forEach(function (a) { a.reminded = D.NOW; tables.konta.update(a.id); });
    renderPrimary();
    PJ.toast('Przypomnienie e-mailem: ' + list.map(function (a) { return D.person(a.id).name; }).join(', '), { icon: 'mail', undo: function () { list.forEach(function (a) { a.reminded = null; tables.konta.update(a.id); }); renderPrimary(); } });
  }

  // =============================================================================
  // View: Zdarzenia (git events as procedure messages)
  // =============================================================================
  function renderEvents() {
    host('zdarzenia').innerHTML = '<div class="p17-inner"><div class="p17-intro">Zdarzenie git staje się wiadomością procedury zadania, którego klucz jest w nazwie gałęzi, tytule PR/MR albo w commicie (np. <span class="pj-key">NA-231-opc-import-batch</span>). Ręczne podpięcie przy zadaniu jest drogą zapasową.</div>' +
      '<div class="p17-tablewrap"><table class="pj-matrix p17-events"><thead><tr><th>GitLab</th><th>GitHub</th><th>Wiadomość procedury</th><th>Gdzie działa</th><th>Aktywne</th></tr></thead><tbody>' +
      events.map(function (e) { return '<tr' + (e.on ? '' : ' class="is-off"') + ' data-search="' + esc(e.gl + ' ' + e.gh + ' ' + e.msg + ' ' + e.steps) + '"><td><span class="pj-key">' + esc(e.gl) + '</span></td><td><span class="pj-key">' + esc(e.gh) + '</span></td><td><b>' + esc(e.msg) + '</b></td><td>' + esc(e.steps) + '</td><td>' +
        '<button class="toggle' + (e.on ? ' on' : '') + '" type="button" role="switch" aria-checked="' + e.on + '" data-event="' + e.id + '" aria-label="Aktywne: ' + esc(e.msg) + '"' + (e.fixed ? ' aria-disabled="true" data-tip="Issues nie są synchronizowane w pierwszym wydaniu"' : '') + '></button></td></tr>'; }).join('') +
      '</tbody></table></div><div class="p17-foot">Wiadomości są korelowane po kluczu zadania; zdarzenie bez klucza aktualizuje tylko repozytorium w Danych.</div></div>';
    applySearch();
  }

  // =============================================================================
  // Toolbar: views, chips, search, primary action
  // =============================================================================
  var PRIMARY = {
    przeglad: '<button class="btn btn-primary" type="button" data-p17="provider-add">' + icon('plus') + '<span class="pj-btn-text">Dodaj dostawcę</span></button>',
    repozytoria: '<button class="btn btn-primary" type="button" data-p17="assign">' + icon('link') + '<span class="pj-btn-text">Przypisz repozytorium</span></button>',
    konta: null
  };
  function renderPrimary() {
    var html = PRIMARY[view] || '';
    if (view === 'konta') { var n = unlinked().length; html = '<button class="btn btn-primary" type="button" data-p17="remind-all"' + (n ? '' : ' aria-disabled="true" data-tip="Wszyscy dostali przypomnienie"') + '>' + icon('mail') + '<span class="pj-btn-text">Przypomnij niepołączonym (' + n + ')</span></button>'; }
    q('primary').innerHTML = html;
  }
  function renderChips() {
    var old = q('chips'), fresh = old.cloneNode(false);
    old.replaceWith(fresh);
    if (view === 'webhooki') {
      PJ.filterChips(fresh, { name: 'webhooki', defs: [
        { key: 'prov', label: 'Dostawca', icon: 'git', options: [{ v: 'gitlab', label: 'GitLab', count: deliveries.filter(function (d) { return d.provider === 'gitlab'; }).length }, { v: 'github', label: 'GitHub', count: deliveries.filter(function (d) { return d.provider === 'github'; }).length }] },
        { key: 'stan', label: 'Stan', icon: 'circle-dot', options: [{ v: 'ok', label: 'Doręczone' }, { v: 'bad', label: 'Nieudane i ponowione' }] }
      ], onChange: function (v) { applyDeliveryFilter(v); } });
      applyDeliveryFilter((PJ.ui.get('filters', {}) || {}).webhooki || {});
    } else if (view === 'repozytoria') {
      PJ.filterChips(fresh, { name: 'repozytoria', defs: [{ key: 'prov', label: 'Dostawca', icon: 'git', options: [{ v: 'gitlab', label: 'GitLab' }, { v: 'github', label: 'GitHub' }] }, { key: 'przyp', label: 'Przypisanie', icon: 'link', options: [{ v: 'tak', label: 'Przypisane' }, { v: 'nie', label: 'Nieprzypisane' }] }],
        onChange: function (v) { applyRepoFilter(v); } });
      applyRepoFilter((PJ.ui.get('filters', {}) || {}).repozytoria || {});
    }
  }
  function applyDeliveryFilter(v) { tables.webhooki.setFilter(function (d) { return (!v.prov || d.provider === v.prov) && (!v.stan || (v.stan === 'ok' ? d.state === 'ok' : d.state !== 'ok')); }); }
  function applyRepoFilter(v) { tables.repozytoria.setFilter(function (r) { return (!v.prov || r.provider === v.prov) && (!v.przyp || (v.przyp === 'tak') === !!r.project); }); }
  var query = '';
  function applySearch() {
    if (tables[view]) { tables[view].setSearch(query); return; }
    var f = PJ.fold(query.trim());
    doc.querySelectorAll('[data-p17-view="' + view + '"] [data-search]').forEach(function (n) { n.hidden = !!f && PJ.fold(n.getAttribute('data-search')).indexOf(f) < 0; });
  }
  var MAKERS = { repozytoria: makeRepos, webhooki: makeDeliveries, konta: makeAccounts };
  var PLACEHOLDER = { przeglad: 'Szukaj w widoku', repozytoria: 'Szukaj repozytorium, projektu', webhooki: 'Szukaj zdarzenia, repozytorium', konta: 'Szukaj osoby', zdarzenia: 'Szukaj zdarzenia' };
  function showView(v) {
    view = v;
    PJ.ui.set('view', v);
    VIEWS.forEach(function (x) { host(x).hidden = x !== v; });
    q('views').querySelectorAll('[data-view]').forEach(function (b) { var on = b.getAttribute('data-view') === v; b.classList.toggle('active', on); b.setAttribute('aria-pressed', String(on)); });
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === v); });
    if (MAKERS[v] && !tables[v]) tables[v] = MAKERS[v]();
    if (tables[v]) tables[v].fit();
    if (v === 'przeglad') renderOverview();
    if (v === 'zdarzenia') renderEvents();
    q('searchbox').hidden = v === 'przeglad';
    var input = q('search');
    input.placeholder = PLACEHOLDER[v];
    input.value = '';
    query = '';
    renderChips();
    renderPrimary();
    applySearch();
    PJ.ctx(null);
  }
  q('views').addEventListener('click', function (e) { var b = e.target.closest('[data-view]'); if (b) showView(b.getAttribute('data-view')); });
  q('search').addEventListener('input', function (e) { query = e.target.value; applySearch(); });

  doc.addEventListener('click', function (e) {
    var n = e.target.closest && e.target.closest('[data-p17], [data-event]');
    if (!n || !n.closest('.app')) return;
    if (n.hasAttribute('data-event')) {
      if (n.getAttribute('aria-disabled') === 'true') return;
      var ev = events.filter(function (x) { return x.id === n.getAttribute('data-event'); })[0];
      ev.on = !ev.on; renderEvents();
      PJ.toast((ev.on ? 'Włączono' : 'Wyłączono') + ' wiadomość „' + ev.msg + '”' + (ev.on ? '' : ': procedury nie dostaną tego zdarzenia'), { undo: function () { ev.on = !ev.on; renderEvents(); } });
      return;
    }
    var what = n.getAttribute('data-p17'), arg = n.getAttribute('data-arg');
    if (n.getAttribute('aria-disabled') === 'true') return;
    if (what === 'goto') showView(arg);
    else if (what === 'test') testConn(n.getAttribute('data-prov'));
    else if (what === 'assign') assignWindow(arg);
    else if (what === 'redeliver') redeliver(arg);
    else if (what === 'remind') remind(accounts.filter(function (a) { return a.id === arg; }));
    else if (what === 'remind-all') remind(unlinked());
    else if (what === 'provider-add') PJ.window({ title: 'Dodaj dostawcę git', icon: 'plug', size: 'sm',
      body: '<p>Każde repozytorium git działa tak samo: od dostawcy bierzemy kod, zdarzenia oraz stan PR/MR i CI. Wybierz rodzaj połączenia.</p><div class="p17-choices">' +
        [['repo', 'GitLab (inna instancja)', 'webhook projektu albo grupy, token z zakresem api'], ['git', 'GitHub Enterprise Server', 'GitHub App na własnym serwerze'], ['git-branch', 'Inne repozytorium git', 'klon przez SSH i odpytywanie co 15 min, bez webhooków']].map(function (c) { return '<button class="p17-choice" type="button" data-window-close data-toast="Kreator połączenia: ' + c[1] + ' (kolejny krok poza mockupem)" data-toast-tone="info">' + icon(c[0]) + '<span class="cell-2"><b>' + c[1] + '</b><span class="cell-sub">' + c[2] + '</span></span></button>'; }).join('') + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button>' });
  });

  // =============================================================================
  // Start
  // =============================================================================
  showView(view);
  if (view === 'webhooki') { var bad = deliveries.filter(function (d) { return d.state !== 'ok'; })[0]; tables.webhooki.activate(bad.id, { open: false }); deliveryCtx(bad, { open: PJ.bp() === 'wide' }); }
  if (view === 'repozytoria') { tables.repozytoria.activate('r-nextapp', { open: false }); repoCtx(repos[0], { open: PJ.bp() === 'wide' }); }
})();
