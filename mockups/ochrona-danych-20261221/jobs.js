// =============================================================================
// File: jobs.js - Ewidencja zadań AI: filtered list, one-page record of a job,
// the list of missing answers and the windows that fill them in.
// =============================================================================
(() => {
  const OD = window.OD;
  const { esc, ic, count, fmtDur, clock } = OD;

  // ----- Shared by all pages of "Ochrona danych" ---------------------------------
  OD.sectionSwitcher = (cls, label, active, tabs) => {
    if (window.innerWidth <= 1020) {
      return `<tf-select class="section-select ${cls}" label="${esc(label)}" value="${active}">${tabs.map(([id, name, , n]) => `<option value="${id}"${active === id ? ' selected' : ''}>${esc(name)}${n === undefined ? '' : ` (${n})`}</option>`).join('')}</tf-select>`;
    }
    return `<tf-tabs class="${cls}" variant="underline" value="${active}">${tabs.map(([id, name, icon, n]) => `<tf-tab id="${id}"${icon ? ` icon="${icon}"` : ''}${n === undefined ? '' : ` count="${n}"`}>${esc(name)}</tf-tab>`).join('')}</tf-tabs>`;
  };
  OD.sectionHead = (active, actions, lead) => {
    const me = OD.me(); const jobs = OD.jobList();
    const tabs = [me.jobs && ['zadania', 'Zadania AI', 'brain', jobs.length], me.jobs && ['braki', 'Do uzupełnienia', 'edit', OD.gaps().length], me.act && ['czynnosci', 'Czynności', 'registry', OD.world().activities.length], me.brk && ['naruszenia', 'Naruszenia', 'alert', OD.world().breaches.length], OD.canSeeDocuments() && ['dokumenty', 'Dokumenty RODO', 'file-text', OD.world().documents.filter((d) => !d.revoked).length]].filter(Boolean);
    return `<header class="page-h"><div><h1 tabindex="-1">Ochrona danych</h1><p>${lead}</p></div><div class="acts">${actions}</div></header>
      ${OD.sectionSwitcher('sect', 'Widok ochrony danych', active, tabs)}`;
  };
  OD.bindSection = (main, active) => {
    const tabs = main.querySelector('.sect');
    tabs.addEventListener('change', (e) => { if (e.target === tabs && e.detail.value !== active) OD.go(`#/ochrona/${e.detail.value}`); });
  };
  OD.when = (ms) => `${OD.isoDay(ms) === OD.isoDay(OD.START) ? 'Dziś' : OD.date(ms)}, ${clock(ms, false)}`;
  OD.history = (log) => `<ol class="hist">${log.map((h) => `<li>${OD.avatar(h.by, 'sm')}<div class="h-t">${esc(h.title)}</div><div class="h-w">${esc(OD.who(h.by).name)}, ${OD.date(h.at)}, ${clock(h.at, false)}</div>${h.changes.length ? `<dl class="diff">${h.changes.map((c) => `<dt>${esc(c.field)}</dt><dd><del>${esc(c.before || 'Brak')}</del><span class="to" aria-label="zmieniono na">→</span><ins>${esc(c.after || 'Brak')}</ins></dd>`).join('')}</dl>` : ''}${h.reason ? `<p class="h-r">Powód: ${esc(h.reason)}</p>` : ''}</li>`).join('')}</ol>`;
  // Cells live in shadow roots, so a control inside a row is found on the event path.
  OD.onCell = (table, attr, run) => table.addEventListener('click', (e) => {
    const el = e.composedPath().find((n) => n.nodeType === 1 && n.dataset?.[attr] !== undefined);
    if (el) { e.stopPropagation(); run(el.dataset[attr]); }
  }, true);

  // ----- The filter: a set and a model must meet in the SAME attempt ---------------
  const F0 = { from: '', to: '', who: '', asset: '', model: '', personal: '', page: 1 };
  OD.matchingAttempts = (job) => {
    const f = OD.ui.jobs;
    return job.run.allAttempts.filter((a) => (!f.asset || a.inputs.some((i) => i.asset === f.asset)) && (!f.model || OD.attemptModels(a).includes(f.model)));
  };
  OD.filteredJobs = () => {
    const f = OD.ui.jobs;
    return OD.jobList().filter((job) => {
      const day = OD.isoDay(job.run.start);
      return (!f.from || day >= f.from) && (!f.to || day <= f.to) && (!f.who || job.run.who === f.who) && (!f.personal || job.personal.value === f.personal) && (!(f.asset || f.model) || OD.matchingAttempts(job).length);
    });
  };
  const filterOn = () => Object.entries(OD.ui.jobs).some(([k, v]) => k !== 'page' && v);
  const inputLine = (i) => (i.asset ? `${OD.assetLink(i.asset, i.v)} <span class="none nb">wersja ${esc(i.v)}</span>` : esc(i.once));
  const STATE = { ok: ['check', 'Gotowe'], err: ['x', 'Błąd'], unknown: ['question', 'Nieznany'], live: ['clock', 'W toku'] };
  const state = (s) => `<span class="st ${s}">${ic(STATE[s][0])}${STATE[s][1]}</span>`;
  const uniq = (list) => [...new Set(list)];
  const jobCells = (job) => {
    const { run } = job; const paired = OD.ui.jobs.asset || OD.ui.jobs.model; const use = paired ? OD.matchingAttempts(job) : run.allAttempts;
    const inputs = []; use.forEach((a) => a.inputs.forEach((i) => { if (!inputs.some((x) => OD.inputLabel(x) === OD.inputLabel(i))) inputs.push(i); }));
    const models = uniq(use.flatMap(OD.attemptModels)); const wrap = (html) => (paired ? `<span class="hitpair">${html}</span>` : html);
    const rest = (n) => (n > 0 ? `<span class="c2">i ${n} więcej</span>` : ''); const helper = (m) => /embed|rerank/.test(m);
    const top = OD.ui.jobs.model ? [OD.ui.jobs.model, ...models.filter((m) => m !== OD.ui.jobs.model)] : models.slice().sort((a, b) => helper(a) - helper(b));
    const first = OD.ui.jobs.asset ? inputs.slice().sort((a, b) => (b.asset === OD.ui.jobs.asset) - (a.asset === OD.ui.jobs.asset)) : inputs;
    const main = top.slice(0, 2);
    return {
      id: run.id,
      job: OD.jobLink(run),
      who: `<span class="c1 nb" style="font-weight:500">${esc(OD.who(run.who).name)}</span><span class="c2">${esc(run.where)}</span>`,
      start: { display: `<span class="c1 nb" style="font-weight:500">${OD.when(run.start)}</span><span class="c2">${run.status === 'unknown' ? 'koniec nieznany' : run.status === 'live' ? 'trwa' : fmtDur(run.dur)}</span>`, value: run.start },
      data: wrap(first.length ? first.slice(0, 2).map((i) => `<span class="line">${inputLine(i)}</span>`).join('') + rest(first.length - 2) : `<span class="none">${run.status === 'live' ? 'Ustalanie wejść' : 'Bez zbiorów'}</span>`),
      model: wrap(main.length ? main.map((m) => `<span class="line">${esc(OD.modelLabel(m))}</span>`).join('') + rest(top.length - main.length) : '<span class="none">Przed pierwszą próbą</span>'),
      personal: OD.personalChip(job.personal.value),
      ref: job.purpose || job.ref ? `<span class="c2" style="font-size:13px;margin:0">${job.purpose ? esc(job.purpose.text) : '<span class="warn">Brak celu</span>'}</span><span class="c2 mono">${job.ref ? esc(job.ref.id) : `<span class="${OD.missing(job) ? 'warn' : 'none'}">Brak czynności</span>`}</span>` : `<span class="${OD.missing(job) ? 'warn' : 'none'}">${OD.missing(job) ? 'Brak celu i czynności' : 'Nie podano'}</span>`,
      status: state(run.status),
    };
  };

  OD.jobsScreen = () => {
    const f = OD.ui.jobs; const all = OD.jobList(); const size = 10;
    const compact = window.innerWidth <= 720;
    const opt = (list, cur) => list.map(([v, l]) => `<option value="${v}"${v === cur ? ' selected' : ''}>${esc(l)}</option>`).join('');
    const people = uniq(all.map((j) => j.run.who)); const assets = uniq(all.flatMap((j) => j.run.allAttempts.flatMap((a) => a.inputs.map((i) => i.asset)))).filter(Boolean).sort((a, b) => OD.ASSETS[a].name.localeCompare(OD.ASSETS[b].name, 'pl'));
    const models = uniq(all.flatMap((j) => j.run.allAttempts.flatMap(OD.attemptModels))).sort((a, b) => OD.modelLabel(a).localeCompare(OD.modelLabel(b), 'pl', { numeric: true }));
    const html = `<div class="page">${OD.backLink()}${OD.sectionHead('zadania', OD.me().csv ? '<tf-button variant="secondary" icon="download" data-x="csv">Pobierz CSV</tf-button>' : OD.readOnly('Bez prawa eksportu'), OD.me().jobs === 'own' ? 'Twoje zadania AI: kiedy, na jakich danych i w której wersji modelu.' : 'Każde użycie modelu AI: kto, kiedy, na jakich danych i w której wersji.')}
      ${compact ? '<tf-disclosure class="job-filters" label="Filtry">' : ''}
      <div class="filters"><tf-date-field class="f-date" label="Od dnia" value="${f.from}" max="2026-12-21" data-f="from"></tf-date-field><tf-date-field class="f-date" label="Do dnia" value="${f.to}" max="2026-12-21" data-f="to"></tf-date-field>
        <tf-select label="Konto inicjujące" data-f="who"><option value="">Wszystkie konta</option>${opt(people.map((p) => [p, OD.who(p).name]), f.who)}</tf-select>
        <tf-select label="Zbiór danych" data-f="asset"><option value="">Wszystkie zbiory</option>${opt(assets.map((a) => [a, OD.ASSETS[a].name]), f.asset)}</tf-select>
        <tf-select label="Model i wersja" data-f="model"><option value="">Wszystkie modele</option>${opt(models.map((m) => [m, OD.modelLabel(m)]), f.model)}</tf-select>
        <tf-select label="Dane osobowe" data-f="personal"><option value="">Dowolnie</option>${opt(Object.entries(OD.PERSONAL), f.personal)}</tf-select></div>
      ${compact ? '</tf-disclosure><p class="applied-filters"></p>' : ''}
      <div class="sumline" role="status"></div>
      <tf-table empty-message="Brak zadań dla tych filtrów" page-size="${size}"><tf-column key="job" label="Zadanie" renderer="html" width="17%"></tf-column><tf-column key="who" label="Kto uruchomił" renderer="html" hide-below="1024"></tf-column><tf-column key="start" label="Początek" renderer="html" nowrap></tf-column><tf-column key="data" label="Dane wejściowe" renderer="html"></tf-column><tf-column key="model" label="Model i wersja" renderer="html"></tf-column><tf-column key="personal" label="Dane osobowe" renderer="html" hide-below="900"></tf-column><tf-column key="ref" label="Cel i czynność" renderer="html" hide-below="1280"></tf-column><tf-column key="status" label="Wynik" renderer="html" hide-below="900"></tf-column></tf-table></div>`;
    return { html, mount: (main) => {
      OD.bindSection(main, 'zadania');
      const table = main.querySelector('tf-table'); const sum = main.querySelector('.sumline');
      const drawer = main.querySelector('.job-filters');
      const draw = () => {
        if (drawer) {
          const period = f.from && f.from === f.to ? OD.dayFromIso(f.from) : [f.from && `od ${OD.dayFromIso(f.from)}`, f.to && `do ${OD.dayFromIso(f.to)}`].filter(Boolean).join(' ');
          const labels = [period, f.who && OD.who(f.who).name, f.asset && OD.ASSETS[f.asset].name, f.model && OD.modelLabel(f.model), f.personal && `Dane osobowe · ${OD.PERSONAL[f.personal]}`].filter(Boolean);
          drawer.setAttribute('label', labels.length ? `Filtry (${labels.length})` : 'Filtry');
          main.querySelector('.applied-filters').textContent = labels.join(' · ');
        }
        const list = OD.filteredJobs(); const tries = list.reduce((n, j) => n + OD.matchingAttempts(j).length, 0);
        f.page = Math.min(f.page, Math.max(1, Math.ceil(list.length / size)));
        table.setAttribute('total', list.length); table.setAttribute('page', f.page);
        table.rows = list.slice((f.page - 1) * size, f.page * size).map(jobCells);
        sum.innerHTML = `<span><b>${count(list.length, 'zadanie', 'zadania', 'zadań')}</b>, ${count(tries, 'próba modelu', 'próby modelu', 'prób modelu')}</span>${f.asset && f.model ? '<span>Zbiór i model użyte razem w jednej próbie</span>' : ''}${filterOn() ? '<tf-button variant="ghost" size="sm" icon="x" data-x="clear">Wyczyść filtry</tf-button>' : ''}<span class="grow"></span><span>${OD.partial() ? 'Lista niepełna. Zapisy do 12:39.' : `Potwierdzone do ${clock(OD.now(), false)} z obu węzłów.`} Czas lokalny.</span>`;
        main.querySelector('[data-x="csv"]')?.toggleAttribute('disabled', !list.length || OD.partial());
      };
      draw();
      main.querySelectorAll('[data-f]').forEach((el) => el.addEventListener('change', (e) => {
        if (e.target !== el || e.detail?.value === undefined) return;
        f[el.dataset.f] = e.detail.value || ''; f.page = 1;
        if (f.from && f.to && f.from > f.to) el.setAttribute('error', 'Zły zakres dat'); else main.querySelectorAll('tf-date-field').forEach((d) => d.removeAttribute('error'));
        draw();
      }));
      table.addEventListener('page-change', (e) => { f.page = e.detail.page; draw(); main.scrollTop = 0; });
      table.addEventListener('row-click', (e) => OD.go(`#/ochrona/zadania/${e.detail.row.id}`, { from: 'Zadania AI' }));
      main.firstElementChild.addEventListener('click', (e) => {
        const act = e.target.closest('[data-x]')?.dataset.x;
        if (act === 'clear') { Object.assign(f, F0); OD.refresh(); } else if (act === 'csv') OD.exportJobs();
      });
    } };
  };

  // ----- One page of a job -------------------------------------------------------------
  const GAP = { both: 'Brakuje celu i czynności', purpose: 'Brakuje celu', ref: 'Brakuje czynności' };
  const refHtml = (job) => {
    if (!job.ref) return `<p class="${OD.missing(job) ? 'warn' : 'none'}">Nie wskazano</p>`;
    if (job.ref.kind === 'out') return `<p><span class="mono">${esc(job.ref.id)}</span>${job.ref.register ? `, ${esc(job.ref.register)}` : ''}</p>`;
    const act = OD.me().act && OD.entry('act', job.ref.id);
    return `<p>${act ? `<a class="lnk" href="#/ochrona/czynnosci/${job.ref.id}">${esc(act.name)}</a> ` : ''}<span class="mono none">${esc(job.ref.id)}</span></p>`;
  };
  OD.jobScreen = (_, id) => {
    const job = OD.job(id); const { run } = job; const focus = run.allAttempts.find((a) => a.id === OD.route.query.get('proba'))?.id; const gap = OD.missing(job);
    const f = OD.ui.jobs; const marked = new Set(focus ? [focus] : f.asset || f.model ? OD.matchingAttempts(job).map((a) => a.id) : []);
    const calls = run.allCalls.filter((c) => c.attempts); const again = run.allAttempts.length - calls.length; const own = !run.conv || run.who === OD.me().who;
    const inputs = OD.runInputs(run); const models = uniq(run.allAttempts.flatMap(OD.attemptModels));
    const outcomes = (model) => run.allAttempts.filter((a) => OD.attemptModels(a).includes(model)).map((a) => {
      const [label, tone, icon] = OD.STATUS[a.status];
      const result = a.no > 1 && a.status === 'ok' ? 'Sukces po ponowieniu' : label;
      const link = a.model === model ? a : a.also.find((other) => other.model === model);
      const role = link.role || (own ? a.call.name : a.call.safe || a.call.name);
      return `<span class="model-use" title="${a.id}"><span>${esc(role)}</span>${OD.chip(result, tone, icon)}</span>`;
    }).join('');
    const modelInfo = ({ model, role }) => {
      const m = OD.MODELS[model];
      return `<div class="pair">${role ? `<span class="c2">${esc(role)}</span>` : ''}
        <span class="c1">${esc(OD.modelLabel(model))}</span>
        <span class="c2 mono">${esc(m.id)}<br>rewizja ${esc(m.rev)}</span>
        <tf-disclosure label="Źródło i SHA-256"><span class="c2">${esc(m.src)}</span><span class="c2 mono">${esc(m.sha)}</span></tf-disclosure>
      </div>`;
    };
    const cells = run.allAttempts.map((a) => ({
      _class: marked.has(a.id) ? 'is-marked' : '',
      no: `<span class="c1">${esc(own ? a.call.name : a.call.safe || a.call.name)}</span>${a.call.attempts.length > 1 ? `<span class="c2 with" style="display:flex;align-items:center;gap:6px;margin-top:5px"><span class="no ${a.status}">${a.no}</span>Próba ${a.no} z ${a.call.attempts.length}</span>` : ''}<span class="c2 mono" title="Wywołanie">${a.call.id}</span><span class="c2 mono" title="Próba">${a.id}</span>${marked.has(a.id) ? `<span class="c2" style="color:var(--tf-accent-2)">${focus ? 'Wybrana w Zdarzeniach' : 'Pasuje do filtrów'}</span>` : ''}`,
      time: `<span class="c1" style="font-weight:500">${clock(run.start + a.t)}</span><span class="c2">${a.status === 'live' ? 'trwa' : a.d === null ? 'koniec nieznany' : fmtDur(a.d)}</span><span class="c2">${esc(a.node)}</span>`,
      model: [a, ...(a.also || [])].map(modelInfo).join(''),
      data: a.inputs.length ? a.inputs.map((i) => `<div class="pair"><span class="c1" style="font-weight:500">${i.asset ? OD.assetLink(i.asset, i.v) : esc(i.once)}</span><span class="c2">Wersja ${esc(i.v)}</span><span class="c2 mono">${OD.inputId(i, run)}</span>${OD.filesSummary(i)}</div>`).join('') : '<span class="none">Bez zbiorów wejściowych</span>',
      result: `${state(a.status)}${a.error ? `<span class="c2 err">${esc(a.error)}</span>` : ''}${a.why ? `<span class="c2"><b>Dlaczego ponowiono:</b> ${esc(a.why)}</span>` : ''}`,
    }));
    const backPath = OD.stack.at(-1)?.hash;
    const showEvent = run.expired || backPath?.startsWith('#/zdarzenia') ? '' : `<tf-button variant="secondary" icon="activity" data-keep data-go="#/zdarzenia/${focus || run.id}">Pokaż w Zdarzeniach</tf-button>`;
    const chat = run.conv && OD.convs[run.conv];
    const showChat = own && chat && !backPath?.startsWith('#/czat') ? `<a class="lnk" href="#/czat/${run.id}">Pokaż w czacie</a>` : '';
    const subtitle = [
      `<span class="mono">${run.id}</span>`, chat && (own ? esc(chat.title) : 'Czat'),
      chat && `Pytanie ${run.no} z ${chat.runs.length}`, showChat,
    ].filter(Boolean).join(' · ');
    const trialCount = count(run.allAttempts.length, 'próba', 'próby', 'prób');
    const attemptsText = again ? `${trialCount}, w tym ${count(again, 'ponowienie', 'ponowienia', 'ponowień')}` : trialCount;
    const html = `<div class="page">${OD.crumbs([['Ochrona danych', '#/ochrona/zadania'], ['Zadania AI', '#/ochrona/zadania'], [run.id]])}
      ${OD.head({ icon: 'brain', title: run.conv ? run.type : OD.runTitle(run), chips: OD.statusChip(run.status) + (gap ? OD.chip(GAP[gap], 'warn') : ''), sub: subtitle, actions: showEvent + (gap && OD.me().fill ? '<tf-button variant="primary" icon="edit" data-x="fill">Uzupełnij</tf-button>' : '') + (OD.me().fill ? '' : OD.readOnly('Tylko odczyt')) })}
      ${run.classifier ? '<tf-alert class="stripe" style="display:block;margin-top:14px" tone="info" title="Automatyczna analiza pliku" message="Model sprawdził zawartość tej wersji w przeglądarce. Ewidencja zachowuje wynik z chwili analizy."></tf-alert>' : ''}
      ${OD.choicePanel(job)}
      ${run.note ? `<tf-alert class="stripe" style="margin:14px 0 0" tone="warning" title="Wynik nieznany" message="${esc(run.note)}"></tf-alert>` : ''}
      ${run.expired ? `<tf-alert class="stripe" style="margin:14px 0 0" tone="info" title="Przebieg w Zdarzeniach wygasł ${OD.dayFromIso(run.expired)}" message="Pełny zapis zadania pozostaje na tej stronie."></tf-alert>` : ''}
      <section class="card facts"><div><small>Kto uruchomił</small><b>${OD.avatar(run.who)}${esc(OD.who(run.who).name)}</b><span class="s">${esc(OD.cap(OD.who(run.who).role))}</span><span class="s">Konto · <span class="mono">${esc(run.who)}</span></span></div><div><small>Kiedy</small><b>${OD.date(run.start)}, ${clock(run.start)}</b><span class="s">${run.status === 'unknown' ? 'Koniec nieznany' : run.status === 'live' ? 'Zadanie trwa' : `Trwało ${fmtDur(run.dur)}`}</span></div><div><small>Operacja</small><b>${esc(run.type)}</b><span class="s">${esc(run.where)}</span></div><div><small>Wykonanie</small><b>${count(calls.length, 'wywołanie modelu', 'wywołania modelu', 'wywołań modelu')}</b><span class="s">${attemptsText}</span><span class="s">${uniq(run.allAttempts.map((a) => a.node)).map((n) => `<span class="nb">${esc(n)}</span>`).join(', ')}</span></div></section>
      <div class="pair-cards three${models.length > 1 ? ' job-evidence' : ''}">
        <section class="card block"><h2>Dane wejściowe</h2>${inputs.length ? `<ul class="rows-l" style="margin-top:12px">${inputs.map((i) => `<li>${ic(i.asset ? OD.ASSETS[i.asset].icon : 'file')}<span>${i.asset ? OD.assetLink(i.asset, i.v) : esc(i.once)}<small><b>Wersja ${esc(i.v)}</b>, <span class="mono">${OD.inputId(i, run)}</span></small><small>${i.asset && OD.ASSETS[i.asset].deleted ? `Zbiór usunięto ${OD.dayFromIso(OD.ASSETS[i.asset].deleted.date)}` : `Dane osobowe: ${OD.PERSONAL[i.personal].toLowerCase()}`}</small>${OD.filesSummary(i)}</span></li>`).join('')}</ul>` : `<p class="quiet" style="margin-top:10px">${run.status === 'live' ? 'Trwa ustalanie zbiorów.' : 'Bez zbiorów wejściowych.'}</p>`}</section>
        <section class="card block"><h2>Modele</h2>${models.length ? '' : '<p class="quiet" style="margin-top:10px">Zadanie zapisano. Pierwsza próba jeszcze się nie rozpoczęła.</p>'}<ul class="rows-l" style="margin-top:12px">${models.map((m) => `<li>${ic('brain', 'vio')}<span>${esc(OD.MODELS[m].name)}<small><b>${esc(/^wersja/.test(OD.MODELS[m].ver) ? OD.cap(OD.MODELS[m].ver) : `Wersja ${OD.MODELS[m].ver}`)}</b>, rewizja <span class="mono">${esc(OD.MODELS[m].rev)}</span></small><small class="mono">${esc(OD.MODELS[m].id)}</small><span class="model-outcomes">${outcomes(m)}</span></span></li>`).join('')}</ul></section>
        <section class="card block"><h2>Dane osobowe, cel i czynność</h2>
          <div class="field" style="margin-top:12px"><div class="bh"><small>Dane osobowe</small>${OD.me().fill ? '<div class="acts"><tf-button variant="ghost" size="sm" icon="edit" data-x="personal">Zmień</tf-button></div>' : ''}</div><p><b>${OD.PERSONAL[job.personal.value]}</b></p><p class="src">${job.personal.manual ? `Ręcznie, ${esc(job.personal.from)}. Powód: ${esc(job.personal.reason)}` : `Automatycznie, ${esc(job.personal.from)}`}</p>${job.personal.manual ? `<p class="src none">Oznaczenie automatyczne: ${OD.PERSONAL[job.auto.value].toLowerCase()}, ${esc(job.auto.from)}</p>` : ''}</div>
          <div class="field"><div class="bh"><small>Cel</small>${OD.me().fill ? `<div class="acts"><tf-button variant="ghost" size="sm" icon="edit" data-x="fill">${job.purpose || job.ref ? 'Zmień' : 'Dodaj'}</tf-button></div>` : ''}</div>${job.purpose ? `<p>${esc(job.purpose.text)}</p><p class="src">${esc(OD.cap(job.purpose.from))}</p>` : `<p class="${gap ? 'warn' : 'none'}">Nie podano</p>`}</div>
          <div class="field"><small>${OD.me().external ? 'Czynność w innym rejestrze' : 'Czynność przetwarzania'}</small>${refHtml(job)}${job.ref ? `<p class="src">${esc(OD.cap(job.ref.from))}</p>` : ''}</div></section></div>
      <h2 class="h2">Wywołania i próby modelu</h2><tf-table empty-message="Oczekiwanie na pierwsze wywołanie"><tf-column key="no" label="Wywołanie" renderer="html" width="20%"></tf-column><tf-column key="time" label="Początek i czas" renderer="html" width="13%"></tf-column><tf-column key="model" label="Model i wersja" renderer="html" width="22%"></tf-column><tf-column key="data" label="Dane wejściowe" renderer="html" width="21%"></tf-column><tf-column key="result" label="Wynik" renderer="html"></tf-column></tf-table>
      ${job.log.length ? `<section class="card block"><div class="bh"><h2>Historia uzupełnień</h2></div>${OD.history(job.log)}</section>` : ''}</div>`;
    return { html, mount: (main) => {
      main.querySelector('tf-table').rows = cells;
      main.querySelectorAll('[data-choice]').forEach((el) => el.addEventListener('click', () => OD.fillWindow(job, job.candidates[Number(el.dataset.choice)])));
      main.firstElementChild.addEventListener('click', (e) => { const act = e.target.closest('[data-x]')?.dataset.x; if (act === 'personal') personalWindow(job); else if (act === 'fill') OD.fillWindow(job); });
    } };
  };

  // ----- Windows ------------------------------------------------------------------------------
  const FOOT = (label) => `<div class="wfoot"><tf-button variant="ghost" data-action="cancel">Anuluj</tf-button><tf-button variant="primary" data-action="save">${label}</tf-button></div>`;
  OD.windowFoot = FOOT;
  const personalWindow = (job) => {
    let value = job.personal.value;
    // Without the right to correct, a person may add the mark but never take an automatic one off.
    const fixed = !OD.me().correct && job.auto.value === 'tak';
    if (fixed) {
      OD.window({ title: 'Dane osobowe', subtitle: job.id, icon: 'lock', width: 480, foot: '<div class="wfoot"><tf-button variant="primary" data-action="cancel">Zamknij</tf-button></div>', body: `<p class="w-lead">Oznaczenie <b>tak</b> pochodzi automatycznie ${esc(job.auto.from)}. Może je zdjąć tylko osoba z prawem korekty, na przykład inspektor ochrony danych.</p>` });
      return;
    }
    OD.window({
      title: 'Zmień oznaczenie danych osobowych', subtitle: job.id, icon: 'shield', width: 520, foot: FOOT('Zapisz oznaczenie'),
      body: `<tf-segmented size="md" label="Czy zadanie używało danych osobowych?" value="${value}">${Object.entries(OD.PERSONAL).map(([v, l]) => `<option value="${v}">${l}</option>`).join('')}</tf-segmented><p class="w-lead">Automatycznie: <b>${OD.PERSONAL[job.auto.value].toLowerCase()}</b>, ${esc(job.auto.from)}. To oznaczenie pozostanie w historii.</p><tf-textarea label="Powód zmiany" rows="3" placeholder="Na przykład: zdjęcia pokazują pojazdy pracowników"></tf-textarea>`,
      mount: (win) => win.querySelector('tf-segmented').addEventListener('change', (e) => { value = e.detail.value; }),
      action: (act, win) => {
        const field = win.querySelector('tf-textarea'); const reason = field.value.trim();
        if (value === job.personal.value) { field.setAttribute('error', 'Wybierz inne oznaczenie niż obecne'); return; }
        if (!reason) { field.setAttribute('error', 'Wpisz powód zmiany'); return; }
        const before = job.personal; const me = OD.me().who; const had = OD.missing(job);
        job.personal = { value, from: OD.who(me).name, manual: true, reason };
        job.log.unshift({ at: OD.now(), by: me, title: 'Zmieniono oznaczenie danych osobowych', changes: [{ field: 'Dane osobowe', before: `${OD.PERSONAL[before.value]} (${before.manual ? 'ręcznie' : 'automatycznie'})`, after: `${OD.PERSONAL[value]} (ręcznie)` }], reason });
        win.close(true); OD.refresh();
        const now = OD.missing(job);
        OD.toast('Zapisano oznaczenie', !had && now ? 'Zadanie trafiło do wykazu „Do uzupełnienia”.' : had && !now ? 'Zadanie zniknęło z wykazu „Do uzupełnienia”.' : `Dane osobowe: ${OD.PERSONAL[value].toLowerCase()}.`, 'success', job.id);
      },
    });
  };

  // Hints come only from entries and jobs that used the same resources.
  const hints = (job) => {
    const assets = OD.runInputs(job.run).map((i) => i.asset).filter(Boolean); const w = OD.world();
    const acts = OD.me().act ? w.activities.filter((a) => a.status === 'aktywna' && a.assets.some((x) => assets.includes(x))) : [];
    const near = OD.jobList().filter((j) => j !== job && OD.runInputs(j.run).some((i) => assets.includes(i.asset)));
    return { acts, refs: uniq(near.filter((j) => j.ref).map((j) => j.ref.id)), purposes: uniq([...near.filter((j) => j.purpose).map((j) => j.purpose.text), ...acts.map((a) => a.purpose)]).slice(0, 3) };
  };
  OD.fillWindow = (record, suggestion = null) => {
    const setting = Boolean(record.scope);
    if (setting ? !OD.me().correct : !OD.me().fill) return;
    const initial = suggestion || record;
    const inside = !OD.me().external;
    const hint = setting ? { acts: [], refs: [], purposes: [] } : hints(record);
    let mode = initial.ref?.kind || (inside ? 'in' : 'out');
    let picked = initial.ref?.kind === 'in' ? initial.ref.id : '';
    const chips = (list, attr) => (list.length ? `<div class="hints"><span>Podpowiedzi:</span>${list.map(([v, l]) => `<tf-chip clickable variant="outline" status="accent" data-${attr}="${esc(v)}" label="${esc(l)}"></tf-chip>`).join('')}</div>` : '');
    OD.window({
      title: setting ? 'Ustawienia nowych zadań' : 'Cel i czynność', subtitle: setting ? record.scope : `${record.id}, ${record.run.type}`, icon: 'edit', width: 600, foot: FOOT('Zapisz'),
      body: `${setting ? '<p class="w-lead">Wartości zostaną użyte przy kolejnych zadaniach. Wyczyść pola, żeby usunąć ustawienie.</p>' : suggestion ? `<p class="w-lead">Propozycja · ${esc(suggestion.scope)}</p>` : ''}<tf-textarea class="w-purpose" label="Po co użyto danych?" rows="2" placeholder="Na przykład: wyjaśnienie reklamacji klienta" value="${esc(initial.purpose?.text || '')}"></tf-textarea>${initial.purpose ? '' : chips(hint.purposes.map((p) => [p, p]), 'purpose')}
        <div class="w-sep">Której czynności to dotyczy?</div>${inside ? '<tf-segmented class="w-mode" size="md"><option value="in">Czynność z rejestru</option><option value="out">Numer z innego systemu</option></tf-segmented>' : ''}
        <div class="w-in"><tf-combobox label="Czynność" placeholder="Wpisz nazwę lub numer" clearable></tf-combobox><p class="w-selected" role="status"></p>${chips(hint.acts.map((a) => [a.id, `${a.id} ${a.name}`]), 'act')}</div>
        <div class="w-out"><div class="w2"><tf-input label="Numer czynności" placeholder="RCP/2026/12" value="${esc(initial.ref?.kind === 'out' ? initial.ref.id : '')}"></tf-input><tf-input label="Nazwa rejestru (opcjonalnie)" value="${esc(initial.ref?.kind === 'out' ? initial.ref.register : OD.EXTERNAL_REGISTER)}"></tf-input></div>${inside ? '' : chips(hint.refs.map((r) => [r, r]), 'out')}</div><p class="w-err" role="alert" hidden></p>`,
      mount: (win) => {
        const seg = win.querySelector('.w-mode'); const box = win.querySelector('tf-combobox');
        const show = () => { win.querySelector('.w-in').hidden = mode !== 'in'; win.querySelector('.w-out').hidden = mode !== 'out'; };
        if (seg) {
          seg.value = mode;
          seg.setAttribute('aria-label', 'Źródło odwołania do czynności');
          seg.addEventListener('change', (e) => {
            mode = e.detail.value;
            seg.value = mode;
            win.querySelector('.w-err').hidden = true;
            show();
          });
        }
        box.options = inside && OD.me().act ? OD.world().activities.filter((a) => a.status === 'aktywna').map((a) => ({ value: a.id, label: a.name, description: a.id })) : [];
        if (inside && !OD.me().act) {
          const ids = uniq(OD.jobList().filter((j) => j.ref?.kind === 'in').map((j) => j.ref.id));
          box.options = ids.map((id) => ({ value: id, label: id }));
          box.setAttribute('label', 'Numer czynności z własnych zadań');
        }
        const summary = win.querySelector('.w-selected');
        const choose = (id) => {
          picked = id;
          const item = box.options.find((o) => o.value === id);
          box.value = item?.label || id;
          summary.textContent = id ? `Wybrano ${id}${item && item.label !== id ? ' · ' + item.label : ''}` : '';
          win.querySelector('.w-err').hidden = true;
        };
        if (picked) choose(picked);
        box.addEventListener('change', (e) => choose(e.detail.value || ''));
        box.addEventListener('input', (e) => {
          const value = e.detail.query.trim().toLowerCase();
          const item = box.options.find((o) => o.value.toLowerCase() === value);
          picked = item?.value || '';
          summary.textContent = item ? `${item.value} · ${item.label}` : '';
          win.querySelector('.w-err').hidden = true;
        });
        win.addEventListener('click', (e) => {
          const chip = e.target.closest('tf-chip'); if (!chip) return;
          if (chip.dataset.purpose) win.querySelector('.w-purpose').value = chip.dataset.purpose;
          if (chip.dataset.act) choose(chip.dataset.act);
          if (chip.dataset.out) win.querySelector('.w-out tf-input').value = chip.dataset.out;
        });
        show();
      },
      action: (act, win) => {
        const text = win.querySelector('.w-purpose').value.trim(); const [num, reg] = [...win.querySelectorAll('.w-out tf-input')].map((el) => el.value.trim());
        const me = OD.me().who;
        const chosen = suggestion && text === (suggestion.purpose?.text || '') &&
          (mode === 'in' ? picked === (suggestion.ref?.id || '') : num === suggestion.ref?.id && reg === (suggestion.ref?.register || '')) &&
          (!suggestion.ref || mode === suggestion.ref.kind);
        const from = chosen ? `${suggestion.from}, wybór: ${OD.who(me).name}` : `ręcznie, ${OD.who(me).name}`;
        const next = mode === 'in' ? (picked ? { kind: 'in', id: picked, from } : null) : num ? { kind: 'out', id: num, register: reg, from } : null;
        if (mode === 'in' && !picked && win.querySelector('tf-combobox').value.trim()) {
          const err = win.querySelector('.w-err');
          err.hidden = false;
          err.textContent = 'Wybierz czynność z listy albo wyczyść pole, aby zapisać tylko cel.';
          return;
        }
        const had = !setting && OD.missing(record);
        const changes = [];
        const name = (r) => (!r ? '' : r.kind === 'out' ? `Inny system · ${r.id}${r.register ? `, ${r.register}` : ''}` : `TentaFlow · ${r.id}`);
        if (text !== (record.purpose?.text || '')) changes.push({ field: 'Cel', before: record.purpose?.text, after: text });
        if (next?.kind !== record.ref?.kind || next?.id !== record.ref?.id || (next?.register || '') !== (record.ref?.register || '')) changes.push({ field: 'Czynność', before: name(record.ref), after: name(next) });
        if (!changes.length) { const err = win.querySelector('.w-err'); err.hidden = false; err.textContent = 'Zmień cel lub powiązanie z czynnością, żeby zapisać.'; return; }
        if (changes[0].field === 'Cel') record.purpose = text ? { text, from } : null;
        if (changes.some((c) => c.field === 'Czynność')) record.ref = next;
        record.log.unshift({ at: OD.now(), by: me, title: setting ? 'Zmieniono ustawienia' : had ? 'Uzupełniono zadanie' : 'Zmieniono cel lub czynność', changes });
        if (!setting) record.candidates = [];
        win.close(true); OD.refresh();
        if (setting) {
          OD.toast('Ustawienia zapisane', 'Poprzednie zadania pozostały bez zmian.');
          return;
        }
        const now = OD.missing(record);
        if (had && !now) OD.toast('Zadanie uzupełnione', `${record.id} zniknęło z wykazu.`, 'success', record.id);
        else if (now) OD.toast('Zapisano część', `${record.id} · ${GAP[now].toLowerCase()}. Zadanie zostaje w wykazie.`, 'info', record.id);
        else OD.toast('Zapisano zmiany', record.id, 'success', record.id);
      },
    });
  };

  // ----- Do uzupełnienia -----------------------------------------------------------------------
  OD.gapsScreen = () => {
    const all = OD.gaps(); const f = OD.ui.gaps; const n = (k) => all.filter((j) => OD.missing(j) === k).length;
    if (f.kind && !n(f.kind)) f.kind = '';
    const list = all.filter((j) => !f.kind || OD.missing(j) === f.kind); const unset = OD.jobList().filter((j) => j.personal.value === 'brak').length;
    const note = unset ? `<div class="sumline" style="margin:14px 0 0"><span>${count(unset, 'zadanie ma', 'zadania mają', 'zadań ma')} nieokreślone oznaczenie danych osobowych.</span><tf-button variant="ghost" size="sm" trailing-icon="arrow-right" data-x="unset">Pokaż te zadania</tf-button></div>` : '';
    const html = `<div class="page">${OD.backLink()}${OD.sectionHead('braki', OD.me().fill ? '' : OD.readOnly('Tylko odczyt'), 'Zadania z danymi osobowymi, którym brakuje celu lub czynności.')}
      ${all.length ? `<div class="sumline"><tf-segmented size="md" value="${f.kind}" aria-label="Czego brakuje"><option value="">Wszystkie (${all.length})</option><option value="purpose">Brak celu (${n('purpose')})</option><option value="ref">Brak czynności (${n('ref')})</option><option value="both">Brak obu (${n('both')})</option></tf-segmented></div>
      <tf-table><tf-column key="job" label="Zadanie" renderer="html" width="17%"></tf-column><tf-column key="who" label="Kto uruchomił" renderer="html" hide-below="900"></tf-column><tf-column key="start" label="Początek" renderer="html"></tf-column><tf-column key="why" label="Skąd dane osobowe" renderer="html"></tf-column><tf-column key="gap" label="Czego brakuje" renderer="html"></tf-column><tf-column key="fix" label="" renderer="html" align="right" nowrap></tf-column></tf-table>` : '<tf-empty-state icon="check-circle" title="Wszystko uzupełnione" message="Każde zadanie z danymi osobowymi ma cel i czynność."></tf-empty-state>'}${note}</div>`;
    return { html, mount: (main) => {
      OD.bindSection(main, 'braki');
      const table = main.querySelector('tf-table'); const seg = main.querySelector('tf-segmented');
      if (table) {
        table.rows = list.map((job) => {
          const cells = jobCells(job); const gap = OD.missing(job);
          return { id: job.id, job: cells.job, who: cells.who, start: cells.start.display, why: `<span class="c2" style="font-size:13px;margin:0">${esc(OD.cap(job.personal.manual ? `oznaczyła osoba: ${job.personal.from}` : job.personal.from))}</span>`, gap: `<span style="display:flex;gap:6px;flex-wrap:wrap">${gap !== 'ref' ? OD.chip('Cel', 'warn') : ''}${gap !== 'purpose' ? OD.chip('Czynność', 'warn') : ''}</span>`, fix: OD.me().fill ? `<tf-button variant="secondary" size="sm" data-fill="${job.id}">Uzupełnij</tf-button>` : '' };
        });
        OD.onCell(table, 'fill', (id) => OD.fillWindow(OD.job(id)));
        table.addEventListener('row-click', (e) => OD.go(`#/ochrona/zadania/${e.detail.row.id}`, { from: 'Do uzupełnienia' }));
        seg.addEventListener('change', (e) => { f.kind = e.detail.value; OD.refresh(); });
      }
      main.querySelector('[data-x="unset"]')?.addEventListener('click', () => { Object.assign(OD.ui.jobs, F0, { personal: 'brak' }); OD.go('#/ochrona/zadania', { from: 'Do uzupełnienia' }); });
    } };
  };
})();
