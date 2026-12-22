// =============================================================================
// File: catalog.js - Katalog danych: resources with their versions, and the way
// back to register entries and AI jobs for people who may see them.
// =============================================================================
(() => {
  const OD = window.OD;
  const { esc, ic, count } = OD;
  const linked = (id) => { const w = OD.world(); const me = OD.me(); return { act: me.act ? w.activities.filter((e) => e.assets.includes(id)) : [], brk: me.brk ? w.breaches.filter((e) => e.assets.includes(id)) : [] }; };
  const mayRegisters = () => OD.me().act || OD.me().brk;
  const usedBy = (id) => OD.jobList().filter((j) => j.run.allCalls.some((c) => (c.reads || []).some((i) => i.asset === id)) || OD.runInputs(j.run).some((i) => i.asset === id));

  const fileSummary = (files) => {
    const { yes, fix } = OD.fileStats(files);
    return `Wykryto w ${yes} z ${files.length} <span class="c2">${fix ? count(fix, 'plik', 'pliki', 'plików') + ' do sprawdzenia' : 'Sprawdzono wszystkie pliki'}</span>`;
  };

  OD.catalogScreen = () => {
    const view = OD.route.query.get('widok');
    if (view === 'pliki' || view === 'weryfikacja') return OD.allFilesScreen(view);
    const f = OD.ui.cat; const all = Object.values(OD.ASSETS).filter((a) => OD.assetVisible(a.id)); const kinds = [...new Set(all.map((a) => a.kind))].sort((a, b) => a.localeCompare(b, 'pl'));
    const html = `<div class="page">${OD.backLink()}<header class="page-h"><div><h1 tabindex="-1">Katalog danych</h1><p>${OD.me().catalog === 'all' ? 'Zbiory i źródła danych organizacji wraz z ich wersjami.' : 'Zasoby, którymi się opiekujesz, oraz udostępnione Tobie.'}</p></div>${OD.sourceAllowed() ? '<div class="acts"><tf-button variant="secondary" icon="brain" data-go="#/projekt/umowy" data-keep>Wypróbuj dodanie plików</tf-button></div>' : ''}</header>
      ${OD.catalogTabs('zasoby')}
      <div class="filters"><tf-searchbox class="f-wide" placeholder="Szukaj: nazwa, miejsce, opiekun, ID" value="${esc(f.q)}" debounce="160"></tf-searchbox><tf-select data-f="kind" aria-label="Rodzaj"><option value="">Każdy rodzaj</option>${kinds.map((k) => `<option value="${esc(k)}"${k === f.kind ? ' selected' : ''}>${esc(k)}</option>`).join('')}</tf-select></div>
      <div class="sumline"></div><tf-table empty-message="Brak zasobów dla tych filtrów"><tf-column key="name" label="Zasób" renderer="html"></tf-column><tf-column key="kind" label="Rodzaj i miejsce" renderer="html"></tf-column><tf-column key="owner" label="Opiekun" renderer="html" hide-below="900"></tf-column><tf-column key="ver" label="Obecna wersja" renderer="html"></tf-column><tf-column key="personal" label="Dane osobowe" renderer="html"></tf-column>${mayRegisters() ? '<tf-column key="links" label="Wpisy w rejestrach" renderer="html" hide-below="1024"></tf-column>' : ''}</tf-table></div>`;
    return { html, mount: (main) => {
      OD.bindCatalogTabs(main, 'zasoby');
      const table = main.querySelector('tf-table');
      const draw = () => {
        const q = f.q.trim().toLowerCase();
        const list = all.filter((a) => (!f.kind || a.kind === f.kind) && (!q || `${a.id} ${a.name} ${a.kind} ${a.place} ${OD.who(a.owner).name}`.toLowerCase().includes(q)));
        table.rows = list.map((a) => { const l = linked(a.id); return {
          id: a.id, name: OD.recordLink('katalog', a.id, a.name, a.icon), kind: `${esc(a.kind)}<span class="c2">${esc(a.place)}</span>`,
          owner: `<span class="c1 with" style="font-weight:500">${OD.avatar(a.owner)}${esc(OD.who(a.owner).name)}</span>`, ver: a.deleted ? `${OD.chip('Usunięty', 'neutral')}<span class="c2">${OD.dayFromIso(a.deleted.date)}</span>` : `<span class="c1" style="font-weight:500">Wersja ${esc(a.versions[0].v)}</span><span class="c2">${OD.dayFromIso(a.versions[0].date)}, ${esc(a.versions[0].size)}</span>`,
          personal: OD.filesAt(a.id) ? fileSummary(OD.filesAt(a.id)) : OD.personalChip(OD.world().metadata[a.id].value), links: l.act.length + l.brk.length ? [l.act.length && count(l.act.length, 'czynność', 'czynności', 'czynności'), l.brk.length && count(l.brk.length, 'naruszenie', 'naruszenia', 'naruszeń')].filter(Boolean).join(', ') : '<span class="none">Brak</span>',
        }; });
        main.querySelector('.sumline').innerHTML = `<span><b>${count(list.length, 'zasób', 'zasoby', 'zasobów')}</b></span>${f.q || f.kind ? '<tf-button variant="ghost" size="sm" icon="x" data-x="clear">Wyczyść filtry</tf-button>' : ''}`;
      };
      draw();
      table.addEventListener('row-click', (e) => OD.go(`#/katalog/${e.detail.row.id}`, { from: 'Katalog danych' }));
      main.querySelector('tf-searchbox').addEventListener('search', (e) => { f.q = e.detail.value; draw(); });
      const kind = main.querySelector('[data-f]'); kind.addEventListener('change', (e) => { if (e.detail?.value !== undefined) { f.kind = e.detail.value; draw(); } });
      main.firstElementChild.addEventListener('click', (e) => { if (e.target.closest('[data-x="clear"]')) { Object.assign(f, { q: '', kind: '' }); OD.refresh(); } });
    } };
  };

  OD.assetScreen = (id) => {
    const a = OD.ASSETS[id]; const mark = OD.world().metadata[id]; const used = OD.route.query.get('v'); const now = a.versions[0]; const l = linked(id); const jobs = OD.me().jobs ? usedBy(id) : null;
    const requested = OD.route.query.get('widok');
    const selected = used || now.v;
    if (used && !a.versions.some((v) => v.v === used)) return { html: OD.denied() };
    const files = OD.filesAt(id, selected);
    const file = OD.route.query.get('plik');
    if (file) return OD.fileScreen(id, files?.find((f) => f.id === file), selected);
    const tab = (requested === 'zadania' && jobs) || (requested === 'ochrona' && mayRegisters()) ||
      (requested === 'pliki' && files) ? requested : files && !used && !requested ? 'pliki' : 'wersje';
    const links = l.act.length + l.brk.length;
    const fileList = tab === 'pliki' ? OD.assetFileList(id, selected) : null;
    const compact = fileList && window.innerWidth <= 1020;
    const tabs = [
      files && ['pliki', 'Pliki', 'file', files.length],
      ['wersje', 'Wersje', 'layers', a.versions.length],
      mayRegisters() && ['ochrona', 'Ochrona danych', 'shield', links],
      jobs && ['zadania', 'Zadania AI', 'brain', jobs.length],
    ].filter(Boolean);
    const entry = (e, type) => `<li>${ic(type === 'act' ? 'registry' : 'alert')}<span><a class="lnk" href="#/ochrona/${type === 'act' ? 'czynnosci' : 'naruszenia'}/${e.id}">${esc(e.name)}</a><small><span class="mono">${e.id}</span>${e.owner ? `, odpowiada ${esc(OD.who(e.owner).name)}` : ''}</small></span>${OD.entryChip(e.status)}</li>`;
    const group = (title, list, type, none) => `<section class="card block"><h2>${title}</h2>${list.length ? `<ul class="rows-l" style="margin-top:12px">${list.map((e) => entry(e, type)).join('')}</ul>` : `<p class="quiet" style="margin-top:10px">${none}</p>`}</section>`;
    const body = fileList ? fileList.html : tab === 'ochrona' && mayRegisters() ? `<div class="pair-cards">${group('Czynności przetwarzania', l.act, 'act', 'Żadna czynność nie obejmuje tego zasobu.')}${group('Naruszenia', l.brk, 'brk', 'Żadne naruszenie nie dotyczy tego zasobu.')}</div>`
      : tab === 'zadania' && jobs ? `${OD.rulesPanel(id)}<h2 class="h2">Zadania korzystające ze zbioru</h2>${jobs.length ? '<tf-table class="t-list"><tf-column key="job" label="Zadanie" renderer="html"></tf-column><tf-column key="who" label="Kto uruchomił" renderer="text" hide-below="640"></tf-column><tf-column key="start" label="Początek" renderer="text"></tf-column><tf-column key="v" label="Użyta wersja" renderer="text"></tf-column><tf-column key="status" label="Wynik" renderer="html"></tf-column></tf-table>' : '<tf-empty-state icon="brain" title="Brak zadań AI" message="Żadne zadanie nie czytało tego zasobu."></tf-empty-state>'}`
        : `${mark.log.length ? `<section class="card block job-sources"><h2>Historia oznaczenia danych osobowych</h2>${OD.history(mark.log)}</section>` : ''}<tf-table class="t-list"><tf-column key="v" label="Wersja" renderer="html"></tf-column><tf-column key="date" label="Data" renderer="text"></tf-column><tf-column key="by" label="Autor" renderer="html"></tf-column><tf-column key="what" label="Co się zmieniło" renderer="text"></tf-column><tf-column key="size" label="Zawartość" renderer="html"></tf-column></tf-table>`;
    const html = `<div class="page">${OD.crumbs([['Katalog danych', '#/katalog'], [a.name]])}
      ${OD.head({ icon: a.icon, title: a.name, actions: files && selected === now.v ? OD.uploadButton(id) : '', chips: (a.deleted ? OD.chip('Usunięty', 'neutral') : '') + (OD.me().catalog === 'own' && a.owner !== OD.me().who ? OD.chip('Udostępniony', 'info') : ''), sub: `<span class="mono">${id}</span> · ${esc(compact ? a.place : a.about)}` })}
      ${a.deleted ? `<tf-alert style="display:block;margin-top:14px" tone="info" title="Zasób usunięto ${OD.dayFromIso(a.deleted.date)}" message="${esc(a.deleted.reason)}. Usunięcie wykonała osoba: ${esc(OD.who(a.deleted.by).name)}. Opis wersji pozostaje w katalogu."></tf-alert>` : used && used !== now.v ? `<tf-alert style="display:block;margin-top:14px" tone="info" title="Zadanie użyło wersji ${esc(used)}" message="Od tego czasu powstała nowsza, wersja ${esc(now.v)}. Użyta wersja jest zaznaczona na liście."></tf-alert>` : ''}
      ${compact ? `<tf-disclosure class="file-meta" label="Szczegóły zbioru · wersja ${esc(now.v)}">` : ''}
      <section class="card facts"><div><small>Opiekun</small><b>${OD.avatar(a.owner)}${esc(OD.who(a.owner).name)}</b><span class="s">${esc(OD.cap(OD.who(a.owner).role))}</span></div><div><small>Rodzaj i miejsce</small><b>${esc(a.kind)}</b><span class="s">${esc(a.place)}</span></div><div><small>${a.deleted ? 'Ostatnia wersja' : 'Obecna wersja'}</small><b>Wersja ${esc(now.v)}</b><span class="s">${OD.dayFromIso(now.date)}, ${esc(now.size)}</span></div><div><small>${files ? 'Dane osobowe w zbiorze' : 'Dane osobowe'}</small><b>${files ? `Wykryto w ${OD.fileStats(files).yes} z ${files.length}` : OD.PERSONAL[mark.value]}</b><span class="s">${files ? `Podsumowanie plików · w. ${esc(selected)}` : mark.log.length ? OD.esc(OD.who(mark.log[0].by).name) : mark.value === 'brak' ? 'Opiekun jeszcze nie zdecydował' : 'Oznaczył opiekun zasobu'}</span>${OD.allowMetadata(a) ? '<tf-button variant="ghost" size="sm" icon="edit" data-mark>Zmień oznaczenie</tf-button>' : ''}</div></section>
      ${compact ? '</tf-disclosure>' : ''}
      ${OD.sectionSwitcher('tabs', 'Widok zasobu', tab, tabs)}${body}</div>`;
    return { html, mount: (main) => {
      const tabs = main.querySelector('.tabs'); const table = main.querySelector('.t-list');
      tabs.addEventListener('change', (e) => { if (e.target === tabs && e.detail?.value && e.detail.value !== tab) { const q = new URLSearchParams(); if (used) q.set('v', used); q.set('widok', e.detail.value); OD.replaceHash(`#/katalog/${id}${q.size ? `?${q}` : ''}`); OD.refresh(); } });
      fileList?.mount(main);
      main.querySelector('[data-upload]')?.addEventListener('click', () => OD.openFileWindow(id));
      main.querySelector('[data-mark]')?.addEventListener('click', () => OD.editMetadata(a));
      main.querySelector('[data-prompt]')?.addEventListener('click', () => OD.openPrompt(id));
      main.querySelectorAll('[data-rule]').forEach((el) => el.addEventListener('click', () => OD.fillWindow(OD.world().rules[el.dataset.rule])));
      if (!table) return;
      if (tab === 'zadania') {
        table.rows = jobs.map((j) => ({ id: j.id, job: OD.jobLink(j.run), who: OD.who(j.run.who).name, start: OD.when(j.run.start), v: [...new Set([...OD.runInputs(j.run), ...j.run.allCalls.flatMap((c) => c.reads || [])].filter((i) => i.asset === id).map((i) => i.v))].join(', '), status: OD.statusChip(j.run.status) }));
        table.addEventListener('row-click', (e) => OD.go(`#/ochrona/zadania/${e.detail.row.id}`, { from: a.name }));
      } else table.rows = a.versions.map((v) => ({ _class: v.v === used ? 'is-marked' : '', v: `<span class="c1">Wersja ${esc(v.v)}</span>${v.v === used ? '<span class="c2" style="color:var(--tf-accent-2)">Użyta w zadaniu</span>' : ''}`, date: OD.dayFromIso(v.date), by: `<span class="c1 with" style="font-weight:500">${OD.avatar(v.by)}${esc(OD.who(v.by).name)}</span>`, what: v.what, size: OD.filesAt(id, v.v) ? `<a class="lnk" href="${OD.fileRoute(id, null, v.v)}">${esc(v.size)} →</a>` : esc(v.size) }));
    } };
  };
})();
