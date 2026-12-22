// ===== File: p22.js - P22 Repozytoria: git repositories attached to a project, their merge requests, branches mapped to support lines, CI runs and our own scans =====
// Two PJ.table instances: repositories (short, on top) and the merge requests of all of them (chips Stan / Repozytorium, + Filtr).
// A repository row opens the panel with tabs Żądania scalenia / Gałęzie / Przebiegi CI / Skany; a PR/MR row opens the request.
// Provider wording stays the provider's: GitLab merge request (MR, !481, pipeline), GitHub pull request (PR #88, Actions).
// Owner decision: from the git provider we take only code, events and PR/MR and CI state; SBOM and scans are our services (P20).
// Scenes: domyslna | podepnij | odepnij (?projekt=tentaflow shows GitHub). Data only this screen needs lives here, from PJ_DATA.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene(), G = D.git;
  function q(n) { return doc.querySelector('[data-p22="' + n + '"]'); }
  var PROV = {
    gitlab: { label: 'GitLab', icon: 'repo', host: G.gitlab.host, req: 'Merge requesty', req1: 'merge request', short: 'MR', ci: 'Pipeline', status: 'commit status', hook: 'webhook grupy dcim' },
    github: { label: 'GitHub', icon: 'git', host: 'github.com/' + G.github.org, req: 'Pull requesty', req1: 'pull request', short: 'PR', ci: 'Actions', status: 'check runs', hook: 'GitHub App „' + G.github.app + '”' }
  };
  var NOW = '2026-12-03T10:30', KEEP_DAYS = 90;

  // =============================================================================
  // Data of this screen: repositories per project, extra requests, branches, CI runs (derived from PJ_DATA where it exists)
  // =============================================================================
  // repositories, their requests (D.mrs with .repo), CI runs and the repositories the integrations offer: PJ_DATA
  var REPOS = {};
  D.repos.forEach(function (r) { (REPOS[r.project] = REPOS[r.project] || []).push(r); });
  var AVAILABLE = G.available;
  var REQS = D.mrs;
  var naLines = D.lines.filter(function (l) { return l.product === 'nextapp'; }), tfLines = D.lines.filter(function (l) { return l.product === 'tentaflow'; });
  function reqsOf(pid) { var ids = (REPOS[pid] || []).map(function (r) { return r.id; }); return REQS.filter(function (m) { return ids.indexOf(m.repo) >= 0; }); }
  function repoById(id) { var all = [], k; for (k in REPOS) all = all.concat(REPOS[k]); return all.filter(function (r) { return r.id === id; })[0] || null; }
  function lineLabel(id) { if (id === 'dev') return 'rozwój (następna linia)'; var l = D.lines.filter(function (x) { return x.id === id; })[0]; return l ? 'linia ' + l.id + ' · ' + l.state : id; }
  function hasModule(p) { return p.modules.indexOf('repozytoria') >= 0; }

  // branches: protected lines from the mapping, then open request branches, then task branches without a request
  function branchesOf(r) {
    var out = r.map.map(function (m) { return { name: m[0], line: m[1], prot: true, sha: m[0] === r.branch ? r.commit.sha : shaOf(m[0]), at: m[0] === r.branch ? r.commit.at : '2026-12-02T17:10' }; });
    var seen = {};
    out.forEach(function (b) { seen[b.name] = 1; });
    REQS.filter(function (m) { return m.repo === r.id && m.state === 'otwarte'; }).forEach(function (m) {
      if (seen[m.source]) return; seen[m.source] = 1;
      out.push({ name: m.source, req: m, task: m.task, ext: m.ext, doc: m.doc, ahead: m.commits, behind: m.target === 'main' ? 2 : 0, sha: shaOf(m.source), at: m.changed, conf: m.conf });
    });
    if (r.id === 'r-nextapp') D.tasks.filter(function (t) { return t.branch && !seen[t.branch] && ['gotowe', 'wydanie'].indexOf(t.step) < 0; }).forEach(function (t) {
      var merged = REQS.filter(function (m) { return m.source === t.branch; })[0];
      seen[t.branch] = 1;
      out.push({ name: t.branch, task: t.key, conf: t.conf, merged: merged, ahead: merged ? 0 : 3, behind: 1, sha: shaOf(t.branch), at: '2026-12-02T16:20' });
    });
    return out;
  }
  // a stable short hash per branch name (FNV-1a with a final mix), so neighbouring names do not look alike
  function shaOf(s) { var h = 2166136261; for (var i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619) >>> 0; } h ^= h >>> 13; h = Math.imul(h, 2654435761) >>> 0; return ('0000000' + h.toString(16)).slice(-7); }
  function runsOf(r) { return r.runs || []; }

  // =============================================================================
  // Small HTML builders
  // =============================================================================
  var CI = { ok: ['ok', 'zielony', 'check'], bad: ['bad', 'czerwony', 'x'], run: ['info busy', 'w toku', 'refresh'] };
  function provBadge(p) { return '<span class="p22-prov" data-prov="' + p + '">' + icon(PROV[p].icon) + PROV[p].label + '</span>'; }
  function checksHtml(m) {
    var bad = m.checks.filter(function (c) { return c[1] === 'failed' || c[1] === 'bad'; }), run = m.checks.filter(function (c) { return c[1] === 'run'; }), ok = m.checks.length - bad.length - run.length;
    if (bad.length) return PJ.st('bad', ok + '/' + m.checks.length + ' · ' + bad[0][0], 'x');
    if (run.length) return PJ.st('info busy', 'w toku ' + ok + '/' + m.checks.length);
    return PJ.st('ok', ok + '/' + m.checks.length, 'check');
  }
  function linkHtml(m) {
    if (m.task) return '<button class="pj-link p22-key" type="button" data-open-tab="task:' + m.task + '" data-peek="task:' + m.task + '">' + m.task + '</button>';
    if (m.doc) return '<a class="pj-link p22-small p22-doclink" href="p21-dokumentacja.html?scene=edytor&amp;doc=' + m.doc + '" data-tip="Dokument w module Dokumentacja">' + icon('book', 'icon-sm') + 'dokument</a>';
    if (m.ext) return '<span class="pj-key" data-tip="Zadanie projektu TentaFlow (klucz z nazwy gałęzi)">' + m.ext + '</span>';
    return '<button class="pj-link p22-small" type="button" data-p22-link="' + m.id + '">Powiąż</button>';
  }
  function reqNumHtml(m) {
    return D.mr(m.id) ? '<button class="pj-key p22-num" type="button" data-open-tab="mr:' + m.id + '" data-tip="Otwórz w karcie">' + esc(m.num) + '</button>'
      : '<button class="pj-key p22-num" type="button" data-p22-ext="' + m.id + '" data-tip="Otwórz w ' + PROV[m.provider].label + '">' + esc(m.num) + '</button>';
  }
  function reviewHtml(m) { return '<span class="pj-who">' + PJ.avatar(m.review, { size: 'sm' }) + '<span class="p22-small">' + esc(m.reviewState) + '</span></span>'; }
  function openCount(r) { return REQS.filter(function (m) { return m.repo === r.id && m.state === 'otwarte'; }).length; }

  // =============================================================================
  // Repositories table (top)
  // =============================================================================
  var repoCols = [
    { key: 'path', label: 'Repozytorium', flex: 200, ideal: 260, grow: 2, priority: 1, sort: function (r) { return r.path; }, render: function (r) {
      return '<span class="cell-ico" data-prov="' + r.provider + '">' + icon(PROV[r.provider].icon) + '</span><span class="cell-2"><span class="cell-title p22-mono">' + esc(r.path) + (r.syncing ? ' ' + PJ.st('info busy', 'synchronizacja ' + r.syncing + '%') : '') + '</span>' +
        '<span class="cell-sub">' + PROV[r.provider].label + ' · ' + esc(PROV[r.provider].host.split('/')[0]) + (r.item ? ' · też w Danych' : '') + '</span></span>';
    } },
    { key: 'branch', label: 'Gałąź domyślna', width: 132, priority: 3, sort: function (r) { return r.branch; }, render: function (r) {
      var lines = r.map.filter(function (m) { return m[1] !== 'dev'; }).length;
      return '<span class="cell-2"><span class="cell-title p22-mono">' + esc(r.branch) + '</span><span class="cell-sub">' + lines + ' ' + PJ.plural(lines, 'linia', 'linie', 'linii') + ' wsparcia</span></span>';
    } },
    { key: 'commit', label: 'Ostatni commit', flex: 180, ideal: 260, grow: 2, priority: 2, sort: function (r) { return r.commit.at; }, render: function (r) {
      return '<span class="cell-2"><span class="cell-title p22-small"><span class="pj-key">' + r.commit.sha + '</span> ' + esc(r.commit.msg) + '</span><span class="cell-sub">' + esc(D.person(r.commit.by).name) + ' · ' + F.timeOrDt(r.commit.at) + '</span></span>';
    } },
    { key: 'open', label: 'Otwarte', width: 84, priority: 1, align: 'end', sort: openCount, render: function (r) { var n = openCount(r); return '<span class="cell-2 p22-end"><span class="cell-title">' + n + '</span><span class="cell-sub">' + PROV[r.provider].short + '</span></span>'; } },
    { key: 'ci', label: 'CI', width: 132, priority: 1, sort: function (r) { return r.ci.state; }, render: function (r) { var c = CI[r.ci.state]; return '<span class="cell-2"><span>' + PJ.st(c[0], PROV[r.provider].ci + ' ' + c[1]) + '</span><span class="cell-sub">' + esc(r.ci.text) + '</span></span>'; } },
    { key: 'scan', label: 'Ostatni skan', width: 176, priority: 2, sort: function (r) { return r.scans[0] ? r.scans.map(function (s) { return s.at || ''; }).sort().pop() : ''; }, render: function (r) {
      var vuln = r.scans.filter(function (s) { return s.svc === 'vuln-scanner' && s.at; })[0], last = vuln || r.scans.filter(function (s) { return s.at; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; })[0];
      return last ? '<span class="cell-2"><span class="cell-title p22-small">' + F.timeOrDt(last.at) + ' · ' + esc(svcTools(last.svc)) + '</span><span class="cell-sub">' + last.result.replace(/: [A-Z]+-\d.*$/, '').replace(/<[^>]+>/g, '') + '</span></span>' : '<span class="pj-muted">-</span>';
    } },
    { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p22-repo" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];
  function svc(id) { return D.securityServices.filter(function (s) { return s.id === id; })[0]; }
  function svcTools(id) { var s = svc(id); return s.tools.slice(0, id === 'vuln-scanner' ? 3 : 1).map(function (x) { return x[0]; }).filter(function (n) { return n !== 'grype'; }).join(', '); }

  // =============================================================================
  // Merge requests table (bottom)
  // =============================================================================
  var mrCols = [
    { key: 'title', label: 'Żądanie scalenia', flex: 260, ideal: 380, grow: 3, priority: 1, sort: function (m) { return m.num; }, render: function (m) {
      return '<span class="cell-ico" data-prov="' + m.provider + '">' + icon('git-pr') + '</span><span class="cell-2"><span class="cell-title">' + reqNumHtml(m) + ' ' + esc(m.title) + (m.conf ? ' <span class="p22-lock" data-tip="Poufne: sprawa PSIRT">' + icon('lock') + '</span>' : '') + '</span>' +
        '<span class="cell-sub"><span class="pj-key">' + esc(m.source) + '</span> → <span class="pj-key">' + esc(m.target) + '</span></span></span>';
    } },
    { key: 'repo', label: 'Repozytorium', width: 132, priority: 5, sort: function (m) { return m.repo; }, render: function (m) { return '<span class="p22-small p22-ell">' + esc(repoById(m.repo).path.split('/')[1]) + '</span>'; } },
    { key: 'task', label: 'Zadanie', width: 92, priority: 2, sort: function (m) { return m.task || m.ext || ''; }, render: linkHtml },
    { key: 'author', label: 'Autor', width: 150, priority: 3, sort: function (m) { return D.person(m.author).name; }, render: function (m) { return PJ.who(m.author, { size: 'sm', short: true, noModel: true }); } },
    { key: 'review', label: 'Review', width: 124, priority: 2, sort: function (m) { return m.reviewState; }, render: reviewHtml },
    { key: 'checks', label: 'Checki', width: 150, priority: 1, sort: function (m) { return m.pipeline; }, render: function (m) { return m.state === 'scalone' ? PJ.st('muted', 'scalone', 'merge') : checksHtml(m); } },
    { key: 'changed', label: 'Zmieniono', width: 96, priority: 4, sort: function (m) { return m.changed; }, render: function (m) { return '<span class="p22-small">' + F.timeOrDt(m.changed) + '</span>'; } },
    { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (m) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p22-mr" data-ref="' + m.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];

  var tRepos = null, tMrs = null, chips = null, emptyEl = null;
  function sizeRepos() { var n = Math.max(1, tRepos ? tRepos.all().length : 1); q('repos').style.height = (32 + n * 44 + 31) + 'px'; }
  function headHtml(title, n, note) { return '<span class="p22-head-t">' + esc(title) + '</span><span class="n">' + n + '</span>' + (note ? '<span class="p22-head-note">' + note + '</span>' : ''); }
  function renderHeads() {
    var p = PJ.project(), repos = REPOS[p.id] || [], prov = repos[0] ? repos[0].provider : (p.repo ? p.repo.provider : 'gitlab'), open = reqsOf(p.id).filter(function (m) { return m.state === 'otwarte'; }).length;
    q('repos-head').innerHTML = headHtml('Repozytoria', repos.length, 'od dostawcy bierzemy kod, zdarzenia oraz stan ' + PROV[prov].short + ' i CI; SBOM i skany robią nasze usługi');
    q('mrs-head').innerHTML = headHtml(PROV[prov].req, open, 'otwarte; powiązanie z zadaniem po kluczu ' + esc(p.key || '') + '- w nazwie gałęzi, tytule i commicie');
  }
  function buildTables() {
    var p = PJ.project();
    tRepos = PJ.table(q('repos'), {
      name: 'repozytoria', label: 'Repozytoria', rows: (REPOS[p.id] || []).slice(), columns: repoCols,
      search: false, onOpen: function (r) { tMrs.activate(null); repoCtx(r); },
      foot: function (v, all) { var hooks = all.length; return '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'repozytorium', 'repozytoria', 'repozytoriów') + '</span><span class="pj-sep-dot"></span><span>webhooki: ' + hooks + ' działa, ostatnie doręczenie ' + F.timeOrDt(G.lastDelivery) + '</span><span class="pj-spacer"></span><a class="pj-link" href="p17-integracje.html">' + icon('plug', 'icon-sm') + ' Integracje git</a>'; },
      empty: function () { return '<div class="pj-empty">' + icon('repo') + '<b>Brak podpiętych repozytoriów</b><div class="pj-actions"><button class="btn btn-primary btn-sm" type="button" data-p22="attach">' + icon('link') + 'Podepnij repozytorium</button></div></div>'; }
    });
    tMrs = PJ.table(q('mrs'), {
      name: 'scalenia', label: 'Żądania scalenia', rows: reqsOf(p.id), columns: mrCols,
      search: function (m) { return m.num + ' ' + m.title + ' ' + m.source + ' ' + (m.task || m.ext || '') + ' ' + D.person(m.author).name; },
      rowClass: function (m) { return m.state === 'scalone' ? 'is-muted' : ''; },
      onOpen: function (m) { tRepos.activate(null); mrCtx(m); },
      onEnter: function (m) { if (D.mr(m.id)) PJ.openTab({ ref: 'mr:' + m.id }); else extOpen(m); },
      foot: function (v, all) {
        var open = all.filter(function (m) { return m.state === 'otwarte'; }), red = open.filter(function (m) { return m.pipeline === 'failed'; }).length, wait = open.filter(function (m) { return m.reviewState === 'czeka'; }).length;
        return (v.length !== all.length ? '<span>Pokazano <b>' + v.length + '</b> z ' + all.length + '</span><span class="pj-sep-dot"></span>' : '') + '<span><b>' + open.length + '</b> otwartych</span><span class="pj-sep-dot"></span><span>' + wait + ' czeka na review</span><span class="pj-sep-dot"></span><span' + (red ? ' class="p22-bad"' : '') + '>' + red + ' z czerwonym CI</span>';
      },
      empty: function () { return '<div class="pj-empty">' + icon('git-pr') + '<b>Nic nie pasuje do filtrów</b><div class="pj-actions"><button class="btn btn-sm" type="button" data-p22="clear">Wyczyść filtry</button></div></div>'; }
    });
    sizeRepos();
  }

  // ----- chips (merge requests): Stan, Repozytorium pinned; Review, CI under "+ Filtr" -----
  var chipsHost = q('chips');
  function filterFn(val) {
    return function (m) {
      if (val.stan && m.state !== val.stan) return false;
      if (val.repo && m.repo !== val.repo) return false;
      if (val.review && (val.review === 'ja' ? m.review !== D.me : m.reviewState !== val.review)) return false;
      if (val.ci && (val.ci === 'red' ? m.pipeline !== 'failed' : m.pipeline === 'failed')) return false;
      return true;
    };
  }
  function buildChips(initial) {
    var rows = tMrs.all(), cnt = function (fn) { return rows.filter(fn).length; };
    var fresh = chipsHost.cloneNode(false);
    chipsHost.replaceWith(fresh);
    chipsHost = fresh;
    chips = PJ.filterChips(chipsHost, {
      name: 'scalenia:' + PJ.project().id, value: initial,
      defs: [
        { key: 'stan', label: 'Stan', icon: 'circle-dot', pinned: true, options: [{ v: 'otwarte', label: 'Otwarte', count: cnt(function (m) { return m.state === 'otwarte'; }) }, { v: 'scalone', label: 'Scalone', count: cnt(function (m) { return m.state === 'scalone'; }) }] },
        { key: 'repo', label: 'Repozytorium', icon: 'repo', pinned: true, options: (REPOS[PJ.project().id] || []).map(function (r) { return { v: r.id, label: r.path, count: cnt(function (m) { return m.repo === r.id; }) }; }) },
        { key: 'review', label: 'Review', icon: 'eye', options: [{ v: 'ja', label: 'Na mnie', count: cnt(function (m) { return m.review === D.me; }) }, { v: 'czeka', label: 'Czeka', count: cnt(function (m) { return m.reviewState === 'czeka'; }) }, { v: 'zatwierdzone', label: 'Zatwierdzone', count: cnt(function (m) { return m.reviewState === 'zatwierdzone'; }) }] },
        { key: 'ci', label: 'CI', icon: 'pipeline', options: [{ v: 'red', label: 'Czerwone', count: cnt(function (m) { return m.pipeline === 'failed'; }) }, { v: 'ok', label: 'Zielone i w toku', count: cnt(function (m) { return m.pipeline !== 'failed'; }) }] }
      ],
      onChange: function (val) { tMrs.setFilter(filterFn(val)); }
    });
    tMrs.setFilter(filterFn(chips.values()));
  }

  // =============================================================================
  // Panels: repository (4 tabs) and one request
  // =============================================================================
  function reqRow(m) {
    return '<button class="pj-row" type="button" data-p22-mr="' + m.id + '"><span class="cell-ico" data-prov="' + m.provider + '">' + icon('git-pr') + '</span><span class="cell-2"><span class="cell-title"><span class="pj-key">' + esc(m.num) + '</span> ' + esc(m.title) + '</span>' +
      '<span class="cell-sub">' + esc(D.person(m.author).name) + ' · review ' + esc(D.person(m.review).initials) + ' ' + esc(m.reviewState) + (m.task ? ' · ' + m.task : m.ext ? ' · ' + m.ext : '') + '</span></span><span class="pj-row-meta">' + (m.state === 'scalone' ? PJ.st('muted', 'scalone') : checksHtml(m)) + '</span></button>';
  }
  function repoCtx(r, tab) {
    var pv = PROV[r.provider], reqs = REQS.filter(function (m) { return m.repo === r.id; }), open = reqs.filter(function (m) { return m.state === 'otwarte'; }), br = branchesOf(r), runs = runsOf(r);
    PJ.ctx({
      type: 'Repozytorium · ' + pv.label, icon: pv.icon, title: r.path, key: r.branch,
      sub: esc(r.url) + ' · podpięte ' + F.date(r.since) + ' przez ' + esc(D.person(r.by).initials),
      menu: function () { return repoMenu(r); },
      tabs: [
        { id: 'scalenia', label: pv.short, n: open.length, render: function () {
          return '<div class="pj-muted p22-note">Stan review i checków z ' + pv.label + ' (' + pv.status + '); zadanie po kluczu w nazwie gałęzi.</div>' + (reqs.length ? '<div>' + reqs.map(reqRow).join('') + '</div>' : '<div class="pj-empty">' + icon('git-pr') + '<b>Brak żądań scalenia</b></div>');
        } },
        { id: 'galezie', label: 'Gałęzie', n: br.length, render: function () {
          return '<table class="pj-matrix p22-br"><thead><tr><th>Gałąź</th><th>Linia / zadanie</th><th class="is-end">±</th></tr></thead><tbody>' + br.map(function (b) {
            var what = b.line ? PJ.st(b.line === 'dev' ? 'muted' : 'accent', b.line === 'dev' ? 'rozwój' : 'linia ' + b.line, 'git-branch') : b.task ? '<button class="pj-link p22-key" type="button" data-open-tab="task:' + b.task + '" data-peek="task:' + b.task + '">' + b.task + '</button>' + (b.req ? ' <span class="pj-key">' + esc(b.req.num) + '</span>' : b.merged ? ' <span class="pj-muted">scalona ' + esc(b.merged.num) + '</span>' : '') : b.ext ? '<span class="pj-key">' + b.ext + '</span>' + (b.req ? ' <span class="pj-key">' + esc(b.req.num) + '</span>' : '') : b.doc ? 'dokument' : '';
            return '<tr><td><span class="p22-bname">' + (b.prot ? '<span data-tip="Gałąź chroniona">' + icon('lock', 'icon-sm') + '</span>' : '') + '<span class="pj-key">' + esc(b.name) + '</span>' + (b.conf ? ' <span class="p22-lock" data-tip="Poufne">' + icon('lock', 'icon-sm') + '</span>' : '') + '</span><small>' + b.sha + ' · ' + F.timeOrDt(b.at) + '</small></td><td>' + what + '</td>' +
              '<td class="is-end pj-num p22-small">' + (b.prot ? '' : '+' + (b.ahead || 0) + ' -' + (b.behind || 0)) + '</td></tr>';
          }).join('') + '</tbody></table><div class="pj-actions"><button class="btn btn-sm" type="button" data-p22-edit="' + r.id + '">' + icon('sliders') + 'Edytuj mapowanie gałęzi</button></div>';
        } },
        { id: 'ci', label: 'Przebiegi CI', n: runs.length, render: function () {
          return '<div class="pj-muted p22-note">' + pv.ci + ' w ' + pv.label + '; wynik wraca do zadania jako ' + pv.status + '.</div><div>' + runs.map(function (x) {
            var c = CI[x.state], m = x.req ? REQS.filter(function (y) { return y.id === x.req; })[0] : null;
            return '<div class="pj-row p22-run"><span class="p22-run-ico" data-st="' + x.state + '">' + icon(c[2]) + '</span><span class="cell-2"><span class="cell-title p22-small"><span class="pj-key">' + esc(x.id) + '</span> ' + esc(x.ref) + '</span>' +
              '<span class="cell-sub">' + (m ? esc(m.num) + ' · ' : '') + F.timeOrDt(x.at) + ' · ' + esc(x.dur) + (x.fail ? ' · nie przeszedł: ' + esc(x.fail) : '') + (x.note ? ' · ' + esc(x.note) : '') + '</span></span>' +
              (x.state === 'bad' ? '<button class="btn btn-sm" type="button" data-p22-retry="' + esc(x.id) + '">' + icon('refresh') + 'Ponów</button>' : '') + '</div>';
          }).join('') + '</div>';
        } },
        { id: 'skany', label: 'Skany', n: r.scans.length, render: function () {
          return '<div class="pj-box"><div class="pj-box-title">' + icon('shield-check') + 'Skany robią nasze usługi, nie ' + pv.label + '</div><div class="pj-box-text">Te same narzędzia i wersje działają dla każdego dostawcy git; wyniki trafiają do modułu Bezpieczeństwo z deduplikacją.</div></div>' +
            '<div>' + r.scans.map(function (s) {
              var S = svc(s.svc), tools = S.tools.map(function (x) { return x[0] + ' ' + x[1]; }).join(', '), off = S.state !== 'dziala';
              return '<div class="pj-row p22-scan"><span class="cell-ico">' + icon(S.icon) + '</span><span class="cell-2"><span class="cell-title p22-small">' + esc(S.label) + ' <span class="pj-muted">' + esc(tools) + '</span></span>' +
                '<span class="cell-sub">' + (s.at ? F.timeOrDt(s.at) + ' · ' : '') + esc(s.what) + (off ? ' · ' + (s.ci ? 'wynik z trybu CI, usługa na węźle niezainstalowana' : 'brak usługi') : ' · ' + esc(S.node) + ', ' + esc(S.variant)) + '</span>' +
                '<span class="p22-scan-res">' + s.result + '</span></span>' + (off ? '<a class="btn btn-sm" href="p20-uslugi-bezpieczenstwa.html">' + icon('plus') + 'Zainstaluj</a>' : '<a class="btn btn-sm btn-ghost" href="' + s.href + '">' + icon('external') + 'Wyniki</a>') + '</div>';
            }).join('') + '</div>' +
            (r.id === 'r-nextapp' ? '<div class="pj-muted p22-note">Skaner aplikacji (ZAP) bada środowisko test-2.5.0-rc2, nie repozytorium: znaleziska F-1040 i F-1031.</div>' : '');
        } }
      ]
    }, { tab: tab });
    PJ.hydrate(doc.querySelector('.pj-ctx'));
  }
  function mrCtx(m) {
    if (D.mr(m.id)) { PJ.showEntity('mr:' + m.id); return; }
    var pv = PROV[m.provider];
    PJ.ctx({
      type: pv.req1.charAt(0).toUpperCase() + pv.req1.slice(1) + ' (' + pv.label + ')', icon: 'git-pr', key: m.num, title: m.title, sub: esc(m.source) + ' → ' + esc(m.target),
      menu: function () { return mrMenu(m); },
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        return '<div class="pj-box"><div class="pj-box-title">' + icon('git-pr') + esc(m.num) + ' · ' + m.commits + ' ' + PJ.plural(m.commits, 'commit', 'commity', 'commitów') + '</div><div class="pj-box-acts">' + m.checks.map(function (c) { var s = c[1] === 'ok' ? ['ok', 'check'] : c[1] === 'run' ? ['info busy', 'refresh'] : ['bad', 'x']; return PJ.st(s[0], c[0], s[1]); }).join('') + '</div></div>' +
          '<dl class="pj-props"><dt>Autor</dt><dd>' + PJ.who(m.author) + '</dd><dt>Review</dt><dd>' + PJ.who(m.review) + ' <span class="pj-muted">' + esc(m.reviewState) + '</span></dd><dt>Stan</dt><dd>' + PJ.st(m.state === 'scalone' ? 'ok' : 'info', m.state) + '</dd>' +
          '<dt>Repozytorium</dt><dd><span class="pj-key">' + esc(repoById(m.repo).path) + '</span></dd><dt>Powiązanie</dt><dd>' + linkHtml(m) + '</dd><dt>Zmieniono</dt><dd>' + F.dt(m.changed) + '</dd></dl>' +
          '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p22-ext="' + m.id + '">' + icon('external') + 'Otwórz w ' + pv.label + '</button><button class="btn btn-sm btn-ghost" type="button" data-copy="' + esc(m.source) + '">' + icon('copy') + 'Kopiuj gałąź</button></div>';
      } }]
    });
  }
  function extOpen(m) { PJ.toast('Otwieranie ' + m.num + ' w ' + PROV[m.provider].label + ' w nowej karcie przeglądarki (poza mockupem)', { tone: 'info', icon: 'external' }); }

  // =============================================================================
  // Menus
  // =============================================================================
  function repoMenu(r) {
    var pv = PROV[r.provider];
    return [{ header: r.path },
      { label: 'Edytuj mapowanie gałęzi', icon: 'sliders', run: function () { attachWindow({ edit: r }); } },
      { label: 'Synchronizuj teraz', icon: 'refresh', run: function () { syncNow(r); } },
      { label: 'Otwórz w ' + pv.label, icon: 'external', run: function () { PJ.toast('Otwieranie ' + r.url + ' (poza mockupem)', { tone: 'info', icon: 'external' }); } },
      { label: 'Kopiuj adres klonowania', icon: 'copy', run: function () { PJ.copy('git@' + r.url.replace('/', ':') + '.git', 'Adres klonowania skopiowany'); } },
      r.item ? { label: 'Pokaż w Danych', icon: 'database', href: 'p03-dane.html?scene=repo' + (PJ.project().id === 'nextapp' ? '' : '&projekt=' + PJ.project().id) } : null,
      { sep: true },
      { label: 'Odepnij od projektu', icon: 'x-circle', danger: true, run: function () { detachWindow(r); } }].filter(Boolean);
  }
  function mrMenu(m) {
    return [{ header: m.num + ' · ' + PROV[m.provider].label },
      D.mr(m.id) ? { label: 'Otwórz w karcie', icon: 'external', run: function () { PJ.openTab({ ref: 'mr:' + m.id }); } } : null,
      { label: 'Otwórz w ' + PROV[m.provider].label, icon: 'external', run: function () { extOpen(m); } },
      m.task ? { label: 'Otwórz zadanie ' + m.task, icon: 'board', run: function () { PJ.openTab({ ref: 'task:' + m.task }); } } : { label: 'Powiąż z zadaniem', icon: 'link', run: function () { linkTask(m); } },
      { label: 'Kopiuj nazwę gałęzi', icon: 'copy', run: function () { PJ.copy(m.source, 'Nazwa gałęzi skopiowana'); } }].filter(Boolean);
  }
  PJ.registerMenu('p22-repo', function (anchor, id) { var r = repoById(id); return r ? repoMenu(r) : []; });
  PJ.registerMenu('p22-mr', function (anchor, id) { var m = REQS.filter(function (x) { return x.id === id; })[0]; return m ? mrMenu(m) : []; });
  function linkTask(m) {
    var cand = D.tasks.filter(function (t) { return t.type !== 'epic' && ['gotowe', 'wydanie'].indexOf(t.step) < 0; }).slice(0, 8);
    var anchor = doc.querySelector('[data-menu="p22-mr"][data-ref="' + m.id + '"]') || doc.querySelector('.pj-ctx-head') || doc.body;
    PJ.menu(anchor, [{ header: 'Powiąż ' + m.num + ' z zadaniem' }].concat(cand.map(function (t) {
      return { label: t.key + ' · ' + t.title, icon: 'board', run: function () { var before = m.task; m.task = t.key; tMrs.update(m.id); PJ.toast(m.num + ' powiązany ręcznie z ' + t.key, { undo: function () { m.task = before; tMrs.update(m.id); } }); } };
    }), [{ sep: true }, { note: 'Główną drogą jest klucz w nazwie gałęzi; ręczne powiązanie jest zapasowe.' }]));
  }
  function syncNow(r) { var before = r.commit.at; r.commit.at = NOW; tRepos.update(r.id); PJ.toast(r.path + ': stan uzgodniony przez API ' + PROV[r.provider].label + ' (brakujące zdarzenia: 0)', { icon: 'refresh', undo: function () { r.commit.at = before; tRepos.update(r.id); } }); }

  // =============================================================================
  // Attach window (also "Edytuj mapowanie"): provider, repository from the integration, branches -> support lines, options
  // =============================================================================
  var detached = [];
  function attachWindow(o) {
    o = o || {};
    var p = PJ.project(), edit = o.edit || null;
    if (!hasModule(p)) return;
    var st = { prov: edit ? edit.provider : o.prov || (p.repo ? p.repo.provider : 'gitlab'), path: edit ? edit.path : o.path || null, data: edit ? !!edit.item : true, scans: true, key: p.key || '', map: {} };
    var lines = p.id === 'tentaflow' ? tfLines : naLines;
    function avail() { return AVAILABLE[st.prov].map(function (a) { var here = (REPOS[p.id] || []).some(function (r) { return r.path === a[0]; }); return { path: a[0], owner: a[1], here: here, branches: a[2] || ['main'] }; }); }
    function branchesFor(path) { if (edit) return branchesOf(edit).filter(function (b) { return b.prot || /^release|^docs/.test(b.name); }).map(function (b) { return b.name; }).concat(['main']).filter(function (v, i, a) { return a.indexOf(v) === i; }); var a = avail().filter(function (x) { return x.path === path; })[0]; return a ? a.branches : ['main']; }
    function guess(path) {
      var br = branchesFor(path), m = {};
      if (edit) edit.map.forEach(function (x) { m[x[1]] = x[0]; });
      else { lines.forEach(function (l) { var hit = br.filter(function (b) { return b === 'release/' + l.id; })[0]; m[l.id] = hit || ''; }); m.dev = br.indexOf('main') >= 0 ? 'main' : br[0]; }
      return m;
    }
    if (st.path) st.map = guess(st.path);
    var w = PJ.window({ title: edit ? 'Mapowanie gałęzi · ' + edit.path : 'Podepnij repozytorium', icon: edit ? 'sliders' : 'link', size: 'lg', body: '<div class="p22-att" data-p22-att></div>',
      foot: '<span class="p22-att-foot" data-p22-att-foot></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p22-att-ok>' + icon(edit ? 'check' : 'link') + (edit ? 'Zapisz mapowanie' : 'Podepnij') + '</button>',
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p22-att]'), ok = bd.querySelector('[data-p22-att-ok]');
        function draw() {
          var list = avail(), br = st.path ? branchesFor(st.path) : [], sec = D.securityServices;
          host.innerHTML = (edit ? '' :
            '<section><div class="pj-sec-title">' + icon('plug') + '1. Dostawca</div><div class="p22-provs">' + ['gitlab', 'github'].map(function (k) {
              var pv = PROV[k];
              return '<label class="pj-option"><input type="radio" name="prov" value="' + k + '"' + (st.prov === k ? ' checked' : '') + '><span><b>' + icon(pv.icon) + ' ' + pv.label + '</b><span>' + esc(k === 'gitlab' ? G.gitlab.host + ' · plan ' + G.gitlab.plan + ' · ' + pv.hook + ' działa' : pv.hook + ' w organizacji ' + G.github.org) + '</span></span></label>';
            }).join('') + '</div></section>' +
            '<section><div class="pj-sec-title">' + icon('repo') + '2. Repozytorium z integracji<span class="pj-spacer"></span><a class="pj-link" href="p17-integracje.html?scene=repozytoria">Integracje git</a></div>' +
              (detached.length ? '<div class="p22-restore">' + detached.map(function (d) { return '<div class="pj-box"><div class="pj-box-title">' + icon('restore') + 'Ostatnio odpięte: <span class="pj-key">' + esc(d.r.path) + '</span></div><div class="pj-box-text">Mapowanie gałęzi i powiązania pamiętamy ' + KEEP_DAYS + ' dni.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p22-restore="' + d.r.id + '">' + icon('restore') + 'Przywróć z mapowaniem</button></div></div>'; }).join('') + '</div>' : '') +
              '<div class="p22-repolist" role="radiogroup">' + list.map(function (a) {
                var other = a.owner && a.owner !== p.id && !a.here;
                return '<label class="p22-repoopt' + (a.here ? ' is-here' : '') + '"><input type="radio" name="path" value="' + esc(a.path) + '"' + (st.path === a.path ? ' checked' : '') + (a.here ? ' disabled' : '') + '><span class="pj-key">' + esc(a.path) + '</span>' +
                  '<span class="pj-muted">' + (a.here ? 'już w ' + esc(p.name) : other ? 'też w projekcie ' + esc(D.project(a.owner).name) : 'nieprzypisane · ' + a.branches.length + ' ' + PJ.plural(a.branches.length, 'gałąź', 'gałęzie', 'gałęzi')) + '</span></label>';
              }).join('') + '</div>' +
              (list.every(function (a) { return a.here; }) ? '<div class="pj-muted p22-note">Wszystkie repozytoria tej integracji są już podpięte. Nowe repozytorium dodaj najpierw do ' + (st.prov === 'github' ? 'instalacji GitHub App' : 'grupy w GitLab') + '.</div>' : '') + '</section>') +
            '<section><div class="pj-sec-title">' + icon('git-branch') + (edit ? '' : '3. ') + 'Gałęzie → linie wsparcia</div>' + (st.path ? '<table class="pj-matrix p22-map"><thead><tr><th>Linia wsparcia</th><th>Stan</th><th>Gałąź</th></tr></thead><tbody>' +
              lines.map(function (l) { return { id: l.id, label: 'Linia ' + l.id, sub: l.state + (l.supportTo ? ' · wsparcie do ' + l.supportTo.split('-').reverse().join('.') : '') }; }).concat([{ id: 'dev', label: 'Rozwój', sub: 'następna linia, gałęzie zadań' }]).map(function (l) {
                return '<tr><td><b>' + esc(l.label) + '</b></td><td class="pj-muted">' + esc(l.sub) + '</td><td><select class="select p22-sel" data-p22-map="' + l.id + '" aria-label="Gałąź dla: ' + esc(l.label) + '"><option value="">nie śledź</option>' + br.map(function (b) { return '<option' + (st.map[l.id] === b ? ' selected' : '') + '>' + esc(b) + '</option>'; }).join('') + '</select></td></tr>';
              }).join('') + '</tbody></table><div class="pj-muted p22-note">Commity i scalenia na gałęzi linii trafiają do zawartości jej wydań (backporty, changelog). Wykryto z nazw gałęzi; zmienisz to później w panelu repozytorium.</div>'
              : '<div class="pj-muted p22-note">Wybierz repozytorium, a zaproponujemy mapowanie z nazw gałęzi.</div>') + '</section>' +
            (edit ? '' : '<section><div class="pj-sec-title">' + icon('sliders') + '4. Opcje</div><div class="pj-form">' +
              '<label for="p22-key">Klucz zadania</label><input class="input mono" id="p22-key" name="key" value="' + esc(st.key) + '-" autocomplete="off"><span class="pj-form-hint">Gałąź, tytuł ' + PROV[st.prov].short + ' albo commit z tym kluczem łączy się z zadaniem.</span>' +
              '<label>Dane</label><span class="p22-tog"><button class="toggle' + (st.data ? ' on' : '') + '" type="button" data-p22-tog="data" aria-pressed="' + st.data + '" aria-label="Indeksuj w Danych"></button>Indeksuj kod w module Dane (Chat i dokumenty mogą go cytować)</span>' +
              '<label>Skany</label><span class="p22-tog"><button class="toggle' + (st.scans ? ' on' : '') + '" type="button" data-p22-tog="scans" aria-pressed="' + st.scans + '" aria-label="Skanuj naszymi usługami"></button>Skanuj naszymi usługami: ' + sec.filter(function (s) { return !s.optional; }).map(function (s) { return esc(s.label) + (s.state === 'dziala' ? '' : ' (brak usługi)'); }).join(', ') + '</span></div></section>');
          ok.disabled = !st.path;
          bd.querySelector('[data-p22-att-foot]').textContent = st.path ? (edit ? '' : 'Po podpięciu: webhook, pierwsza synchronizacja i uzgodnienie stanu ' + PROV[st.prov].short + ' przez API.') : '';
        }
        draw();
        host.addEventListener('change', function (e) {
          var n = e.target.name;
          if (n === 'prov') { st.prov = e.target.value; st.path = null; st.map = {}; draw(); }
          else if (n === 'path') { st.path = e.target.value; st.map = guess(st.path); draw(); }
          else if (e.target.hasAttribute('data-p22-map')) st.map[e.target.getAttribute('data-p22-map')] = e.target.value;
        });
        host.addEventListener('click', function (e) {
          var b;
          if ((b = e.target.closest('[data-p22-tog]'))) { var k = b.getAttribute('data-p22-tog'); st[k] = !st[k]; b.classList.toggle('on', st[k]); b.setAttribute('aria-pressed', String(st[k])); }
          else if ((b = e.target.closest('[data-p22-restore]'))) { w.close(); restoreRepo(b.getAttribute('data-p22-restore')); }
        });
        ok.addEventListener('click', function () {
          if (!st.path) return;
          var map = Object.keys(st.map).filter(function (k) { return st.map[k]; }).map(function (k) { return [st.map[k], k]; });
          w.close();
          if (edit) {
            var before = edit.map;
            edit.map = map; tRepos.update(edit.id); repoCtx(edit, 'galezie');
            PJ.toast('Zapisano mapowanie gałęzi: ' + edit.path, { undo: function () { edit.map = before; tRepos.update(edit.id); repoCtx(edit, 'galezie'); } });
          } else attachRepo(st, map);
        });
      } });
    return w;
  }
  function attachRepo(st, map) {
    var p = PJ.project(), id = 'r-' + st.path.split('/')[1];
    var r = { id: id, provider: st.prov, path: st.path, url: (st.prov === 'gitlab' ? G.gitlab.host : 'github.com') + '/' + st.path, branch: 'main', item: st.data ? 'new' : null, since: '2026-12-03', by: D.me, key: p.key,
      commit: { sha: shaOf(st.path), msg: 'pierwsza synchronizacja w toku', by: D.me, at: NOW }, ci: { state: 'run', text: 'odczyt przebiegów', at: NOW }, map: map, syncing: 0, scans: [] };
    (REPOS[p.id] = REPOS[p.id] || []).push(r);
    tRepos.addRows([r], { flash: true }); sizeRepos(); renderHeads(); tRepos.fit();
    var timer = setInterval(function () {
      r.syncing = Math.min(100, r.syncing + 20);
      if (r.syncing >= 100) { clearInterval(timer); delete r.syncing; r.commit.msg = 'v2.5.0-rc.2: pakiety instalacyjne'; r.commit.by = 'jw'; r.ci = { state: 'ok', text: 'pipeline zielony', at: NOW };
        r.scans = [{ svc: 'vuln-scanner', at: NOW, what: 'zależności main', result: 'bez znalezisk', href: 'p10-podatnosci.html?scene=skany' }]; }
      if (tRepos.row(r.id)) tRepos.update(r.id);
    }, matchMedia('(prefers-reduced-motion: reduce)').matches ? 1 : 500);
    PJ.toast('Podpięto ' + st.path + ': webhook ' + (st.prov === 'gitlab' ? 'grupy dcim' : 'aplikacji') + ', ' + map.length + ' ' + PJ.plural(map.length, 'gałąź zmapowana', 'gałęzie zmapowane', 'gałęzi zmapowanych') + (st.data ? ', indeks w Danych' : ''), { icon: 'link', undo: function () { clearInterval(timer); removeRepo(r, true); } });
  }

  // =============================================================================
  // Detach: what stops, what stays, until when it can be undone, blocks with their reason
  // =============================================================================
  function detachWindow(r) {
    var pv = PROV[r.provider], open = REQS.filter(function (m) { return m.repo === r.id && m.state === 'otwarte'; }), it = r.item ? D.item(r.item) : null;
    var psirt = r.id === 'r-nextapp' ? D.psirt.filter(function (x) { return x.key === 'SEC-2026-014'; })[0] : null;
    var blocks = psirt ? ['Otwarta sprawa PSIRT ' + psirt.key + ' ma backporty w toku w tym repozytorium (NA-219: linia 2.4 w testach, 2.3 w toku). Odpięcie zatrzymałoby status CI i zawartość wydań 2.4.4 i 2.3.10.',
      'Wydanie 2.5.0 w stabilizacji: SBOM i provenance kandydata 2.5.0-rc.2 wskazują commity tego repozytorium.'] : [];
    return PJ.impactWindow({
      title: 'Odepnij repozytorium', windowIcon: 'x-circle', icon: pv.icon, name: r.path, kicker: pv.label + ' · podpięte ' + F.date(r.since) + ' · ' + esc(PJ.project().name),
      blocks: blocks, blockTitle: 'Odpięcie zablokowane', blockTip: 'Otwarta sprawa PSIRT z backportami w tym repozytorium',
      goneTitle: 'Co się zatrzyma', goneIcon: 'pause', gone: [
        ['plug', 'zdarzenia z ' + esc(pv.hook), 'push, ' + pv.short + ' i CI przestaną docierać do ' + esc(PJ.project().name)],
        ['git-pr', open.length + ' ' + PJ.plural(open.length, 'otwarty ' + pv.short, 'otwarte ' + pv.short, 'otwartych ' + pv.short), 'stan review i checków przestanie się aktualizować przy zadaniach'],
        ['git-branch', r.map.length + ' ' + PJ.plural(r.map.length, 'mapowanie gałęzi', 'mapowania gałęzi', 'mapowań gałęzi'), 'nowe commity nie trafią do zawartości wydań'],
        ['shield', 'skany naszymi usługami', r.scans.length + ' ' + PJ.plural(r.scans.length, 'harmonogram', 'harmonogramy', 'harmonogramów') + ' skanów tego repozytorium']],
      stays: [['repo', 'repozytorium w ' + pv.label, 'nic nie usuwamy u dostawcy'], ['history', 'historia przy zadaniach', 'commity i ' + pv.short + ' zostają jako zamrożone odnośniki'],
        ['shield-check', 'wyniki dotychczasowych skanów', 'znaleziska i SBOM są dowodami w module Bezpieczeństwo']],
      extra: it ? '<label class="p22-check"><input type="checkbox" data-p22-drop-data><span>Usuń też z Danych element <b>' + esc(it.name) + '</b> (' + F.int(it.files || 0) + ' plików; fragmenty, wektory i graf trafią do kosza)</span></label>' : '',
      undo: 'Odpięcie da się cofnąć: „Podepnij repozytorium” przez ' + KEEP_DAYS + ' dni proponuje przywrócenie z mapowaniem gałęzi, a brakujące zdarzenia uzupełni odpytanie API ' + pv.label + '.',
      confirm: 'Odepnij', confirmIcon: 'x-circle',
      onConfirm: function (bd) { var drop = bd.querySelector('[data-p22-drop-data]'); removeRepo(r, false, drop && drop.checked); }
    });
  }
  function removeRepo(r, quiet, dropData) {
    var list = REPOS[PJ.project().id], at = list.indexOf(r);
    if (at < 0) return;
    list.splice(at, 1);
    tRepos.setRows(list.slice()); tMrs.setRows(reqsOf(PJ.project().id)); sizeRepos(); renderHeads(); tRepos.fit(); tMrs.fit();
    PJ.ctx(null);
    if (quiet) return;
    var entry = { r: r, at: at };
    detached.unshift(entry);
    PJ.toast('Odpięto ' + r.path + (dropData ? '; element Danych w koszu' : '') + ' · mapowanie pamiętamy ' + KEEP_DAYS + ' dni', { icon: 'x-circle', undo: function () { restoreRepo(r.id, true); } });
  }
  function restoreRepo(id, quiet) {
    var e = detached.filter(function (d) { return d.r.id === id; })[0];
    if (!e) return;
    detached.splice(detached.indexOf(e), 1);
    var list = REPOS[PJ.project().id];
    list.splice(Math.min(e.at, list.length), 0, e.r);
    tRepos.setRows(list.slice()); tMrs.setRows(reqsOf(PJ.project().id)); sizeRepos(); renderHeads(); tRepos.fit(); tMrs.fit();
    tRepos.activate(e.r.id, { open: false });
    if (!quiet) PJ.toast('Przywrócono ' + e.r.path + ' z mapowaniem gałęzi; zdarzenia z przerwy uzupełnione przez API', { icon: 'restore' });
  }

  // =============================================================================
  // Clicks of this screen
  // =============================================================================
  doc.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-p22="attach"], [data-p22="clear"]'))) {
      var what = b.getAttribute('data-p22');
      if (what === 'attach' && b.getAttribute('aria-disabled') !== 'true') attachWindow();
      else if (what === 'clear') chips.clear();
      return;
    }
    if ((b = e.target.closest('[data-p22-mr]'))) { var m = REQS.filter(function (x) { return x.id === b.getAttribute('data-p22-mr'); })[0]; if (m) { tMrs.activate(m.id, { open: false }); mrCtx(m); } return; }
    if ((b = e.target.closest('[data-p22-ext]'))) { e.stopPropagation(); extOpen(REQS.filter(function (x) { return x.id === b.getAttribute('data-p22-ext'); })[0]); return; }
    if ((b = e.target.closest('[data-p22-link]'))) { e.stopPropagation(); linkTask(REQS.filter(function (x) { return x.id === b.getAttribute('data-p22-link'); })[0]); return; }
    if ((b = e.target.closest('[data-p22-edit]'))) { attachWindow({ edit: repoById(b.getAttribute('data-p22-edit')) }); return; }
    if ((b = e.target.closest('[data-p22-retry]'))) { PJ.toast('Ponowiono ' + b.getAttribute('data-p22-retry') + ' w GitLab: e2e-tablica uruchomione', { icon: 'refresh' }); b.disabled = true; b.innerHTML = icon('refresh') + 'W toku'; return; }
  }, true);

  // =============================================================================
  // Project switch: repositories of THAT project, or how to switch the module on
  // =============================================================================
  function renderProject() {
    var p = PJ.project(), on = hasModule(p), btn = q('attach');
    if (emptyEl) { emptyEl.remove(); emptyEl = null; }
    if (on) { btn.removeAttribute('aria-disabled'); btn.removeAttribute('data-tip'); } else { btn.setAttribute('aria-disabled', 'true'); btn.setAttribute('data-tip', 'Moduł Repozytoria jest wyłączony w tym projekcie'); }
    chipsHost.hidden = !on;
    tRepos.setRows(on ? (REPOS[p.id] || []).slice() : []); tMrs.setRows(on ? reqsOf(p.id) : []);
    sizeRepos(); renderHeads();
    if (!on) {
      emptyEl = PJ.el('<div class="p22-off"><div class="pj-empty">' + icon('repo') + '<b>Repozytoria nie są włączone w projekcie ' + esc(p.name) + '</b><span>Moduł wymaga modułu Zadania; włączenie niczego nie zmienia u dostawcy git.</span>' +
        '<div class="pj-actions"><a class="btn btn-primary btn-sm" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Włącz w Ustawieniach projektu</a></div></div></div>');
      q('body').appendChild(emptyEl);
      return;
    }
    buildChips({ stan: 'otwarte' });
  }
  PJ.on('project', function () { PJ.ctx(null); renderProject(); });
  PJ.command('repo.attach', { title: 'Podepnij repozytorium', icon: 'link', run: function () { attachWindow(); } });

  // =============================================================================
  // Start and scenes
  // =============================================================================
  buildTables();
  renderProject();
  if (sc.scene === 'podepnij') {
    attachWindow({ prov: 'gitlab', path: PJ.project().id === 'tentaflow' ? null : 'dcim/nextapp-installer' });
  } else if (sc.scene === 'odepnij') {
    var rr = (REPOS[PJ.project().id] || [])[1];
    if (rr) { tRepos.activate(rr.id, { open: false }); repoCtx(rr); detachWindow(rr); }
  }
})();
