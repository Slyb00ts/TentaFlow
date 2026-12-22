// ============ File: files.js - Explain a model decision on a specific revision without displaying the source document. ============
(() => {
  const OD = window.OD;
  const { esc, count, ic } = OD;
  const fileLabel = (f) => {
    if (f.review) return OD.chip(OD.PERSONAL[f.review.value], f.review.value === 'brak' ? 'warn' : 'accent');
    if (f.result.stage === 'unread') return OD.chip('Brak odczytu', 'warn', 'alert');
    if (f.result.stage === 'review') return OD.chip('Do sprawdzenia', 'warn', 'question');
    return f.result.value === 'tak' ? OD.chip('Wykryto', 'accent') : OD.chip('Nie wykryto', 'neutral');
  };
  OD.isFileReader = (id) => !OD.exercise && OD.folderAccess(id) && OD.ASSETS[id].owner === OD.me().who;
  OD.visibleFiles = () => Object.keys(OD.ASSETS).filter(OD.folderAccess).flatMap((id) => OD.filesAt(id));
  OD.uploadButton = (id) => OD.canAddFile(id) ? `<tf-button variant="primary" icon="plus" data-upload="${id}">Dodaj pliki</tf-button>` : '';
  const countFiles = (n) => count(n, 'plik', 'pliki', 'plików');
  const result = (file) => file.result.stage === 'unread' ? 'Odczyt niepełny'
    : file.result.stage === 'review' ? 'Wynik niepewny' : file.result.value === 'tak' ? 'Wykryto dane osobowe' : 'Nie wykryto danych osobowych';
  const reviewLabel = (file) => file.result.stage === 'unread' ? 'Nie udało się odczytać całego dokumentu. Dostarcz czytelną wersję. Bez odczytu plik pozostaje poza czatem.'
    : OD.reviewNeeded(file) ? 'Brakuje podstaw do oznaczenia pliku. Osoba z prawem weryfikacji może sprawdzić treść u źródła i zapisać decyzję.'
      : 'Kiedy model użyje tej wersji, zadanie przejmie jej oznaczenie. Pliki z tego samego projektu mają własne wyniki.';

  OD.catalogTabs = (active) => {
    const files = OD.visibleFiles();
    const tabs = [['zasoby', 'Zasoby', 'catalog']];
    if (files.length) tabs.push(['pliki', 'Pliki', 'file', files.length], ['weryfikacja', 'Do sprawdzenia', 'eye', files.filter(OD.reviewNeeded).length]);
    return OD.sectionSwitcher('catalog-tabs', 'Widok katalogu', active, tabs);
  };
  OD.bindCatalogTabs = (main, active) => {
    const tabs = main.querySelector('.catalog-tabs');
    tabs?.addEventListener('change', (event) => {
      const value = event.detail?.value;
      if (event.target !== tabs || value === active || !value) return;
      OD.ui.files = { q: '', asset: '', state: '' };
      OD.go(value === 'zasoby' ? '#/katalog' : `#/katalog?widok=${value}`);
    });
  };

  const eventsFor = (file) => OD.jobList().filter(({ run }) => OD.runInputs(run).some((i) => i.files?.some((ref) =>
    ref.id === file.id && ref.version === file.version)));
  const actualUse = (file, jobs) => {
    if (!OD.me().jobs) return '';
    return `<section class="card block job-sources"><h2>Pozostałe zadania korzystające z tej wersji</h2>
      ${jobs.length ? `<ul class="rows-l">${jobs.map((j) => {
        const used = OD.runInputs(j.run).flatMap((i) => i.files || []).find((f) => f.id === file.id && f.version === file.version);
        return `<li>${ic('brain')}<span><a class="lnk" href="#/ochrona/zadania/${j.id}">${esc(j.run.type)} · ${j.id}</a>
          <small>${OD.when(j.run.start)} · ${esc(OD.who(j.run.who).name)} · oznaczenie pliku w chwili użycia <b>${OD.PERSONAL[used.personal].toLowerCase()}</b></small></span>${OD.statusChip(j.run.status)}</li>`;
      }).join('')}</ul>` : '<p class="quiet">Brak innych dostępnych zadań dla tej wersji.</p>'}
    </section>`;
  };
  const revisions = (id, file) => {
    const seen = new Set();
    const versions = OD.ASSETS[id].versions.flatMap(({ v }) => {
      const item = OD.filesAt(id, v)?.find((f) => f.id === file.id);
      if (!item || seen.has(item.version)) return [];
      seen.add(item.version);
      return [{ item, v }];
    });
    if (versions.length < 2) return '';
    return `<section class="card block job-sources"><h2>Wersje pliku</h2><ul class="rows-l">${versions.map(({ item, v }) =>
      `<li>${ic('layers')}<span>${item.version === file.version ? `<b>Wersja ${item.version} · oglądasz</b>` :
        `<a class="lnk" href="${OD.fileRoute(id, file.id, v)}">Wersja ${item.version}</a>`}<small>${esc(item.name)} · ${OD.date(item.at)}</small></span>${fileLabel(item)}</li>`
    ).join('')}</ul></section>`;
  };

  OD.fileScreen = (id, file, v) => {
    if (!file) return { html: OD.denied() };
    const asset = OD.ASSETS[id];
    const current = OD.filesAt(id).find((f) => f.id === file.id);
    const latest = file === current && v === asset.versions[0].v;
    const job = file.task && OD.job(file.task);
    const actions = [
      latest && OD.canAddFile(id) && '<tf-button variant="secondary" icon="plus" data-replace>Nowa wersja</tf-button>',
      latest && OD.isFileReader(id) && !OD.reviewNeeded(file) && file.result.stage !== 'unread' && '<tf-button variant="primary" icon="chat" data-try-file>Użyj w czacie</tf-button>',
    ].filter(Boolean).join('');
    const support = file.result.labels?.length ? file.result.labels.map((label) => OD.chip(OD.cap(label), 'accent')).join('') : '';
    const html = `<div class="page file-page">
      ${OD.crumbs([['Katalog danych', '#/katalog'], [asset.name, OD.fileRoute(id, null, v)], [file.id]])}
      ${OD.head({ icon: 'file', title: file.name, chips: fileLabel(file), sub: `<span class="mono">${file.id}</span> · wersja ${file.version} · ${esc(asset.name)}`, actions })}
      ${!latest ? `<p class="archive-note">Oglądasz plik w starszej wersji zbioru. ${current ? `<a class="lnk" href="${OD.fileRoute(id, current.id)}">Przejdź do bieżącego zbioru · plik w wersji ${current.version}</a>` : 'Pliku nie ma już w zbiorze.'}</p>` : ''}
      <section class="file-verdict card block">
        <div class="bh"><h2>${result(file)}</h2>${file.review ? OD.chip('Przed korektą', 'neutral') : ''}</div>
        ${support ? `<div class="file-examples">${support}</div>` : ''}
        <p>${file.result.reason ? esc(file.result.reason) + '. ' : ''}${reviewLabel(file)}</p>
        <dl class="file-proof">
          <div><dt>Źródło wyniku</dt><dd>${file.task ? 'Klasyfikator PL · demo 1.0' : file.result.stage === 'unread' ? 'Brak tekstu do analizy' : 'Metadane importu · przykład'}</dd>
            <dd>${file.task ? `${OD.cap(file.result.method)} · ${count(file.result.parts || 0, 'fragment', 'fragmenty', 'fragmentów')}` : 'Dane demonstracyjne'}</dd></div>
          <div><dt>Wersja zbioru</dt><dd>${OD.assetLink(id, v)} · ${esc(v)}</dd><dd>${OD.date(file.at)} · ${OD.clock(file.at, false)}</dd></div>
          <div><dt>Dane osobowe</dt><dd>${OD.PERSONAL[OD.fileValue(file)]}</dd><dd>${file.review ? esc(OD.fileDecisionText(file)) : 'Wynik dla jednego pliku'}</dd></div>
        </dl>
        <div class="file-actions">${job ? `<a class="lnk" href="#/ochrona/zadania/${job.id}">Zadanie analizy · ${job.id} →</a>` : ''}
          ${latest && file.result.stage !== 'unread' && OD.canReviewFile(id) ? `<tf-button data-file-review size="sm" icon="edit" variant="secondary">${OD.reviewNeeded(file) ? 'Zapisz decyzję' : 'Skoryguj oznaczenie'}</tf-button>` : ''}</div>
      </section>
      ${file.log.length ? `<section class="card block"><h2>Historia weryfikacji</h2>${OD.history(file.log)}</section>` : ''}
      ${revisions(id, file)}
      ${actualUse(file, eventsFor(file).filter((j) => j.id !== file.task))}
      <p class="file-note">${file.task ? 'Model demonstracyjny działa lokalnie i może się mylić. W ewidencji zapisujemy kategorie i wersje, bez cytowania rozpoznanych wartości.' : 'Pierwotne wyniki są przykładowe. Dodanie nowego tekstu uruchamia lokalny model demonstracyjny.'}</p>
    </div>`;
    return { html, mount: (main) => {
      main.querySelector('[data-replace]')?.addEventListener('click', () => OD.openFileWindow(id, file));
      main.querySelector('[data-file-review]')?.addEventListener('click', () => OD.reviewFile(id, file));
      main.querySelector('[data-try-file]')?.addEventListener('click', () => OD.openFilePrompt(id, file));
    } };
  };

  const listView = (all, mode, id, v) => {
    const flags = OD.ui.files;
    const global = !id;
    const identity = id || mode;
    if (flags.scope !== identity) Object.assign(flags, { scope: identity, q: '', state: '', asset: '' });
    const assetIds = [...new Set(all.map((f) => f.asset))];
    const show = mode !== 'weryfikacja';
    const { yes, fix, no } = OD.fileStats(all);
    const details = `<section class="file-overview">
      <div class="file-how">${ic('brain')}<div><h2>${show ? 'Analiza treści plików' : 'Pliki wymagające decyzji'}</h2>
        <p>${show ? 'Model ocenia każdy plik osobno. Zadanie AI uwzględnia tylko użyte wersje plików.' : 'Otwórz plik, aby sprawdzić przyczynę. Gdy brakuje tekstu, dostarcz czytelną wersję.'}</p></div></div>
      ${show ? `<div class="file-counts"><span class="file-n-yes"><b>${yes}</b> Wykryto</span><span><b>${no}</b> Nie wykryto</span><span class="file-n-wait"><b>${fix}</b> Do sprawdzenia</span></div>` : ''}
    </section>`;
    const cols = `<tf-column key="file" label="Plik i wersja" renderer="html"></tf-column>
      ${global ? '<tf-column key="asset" label="Zbiór" renderer="html"></tf-column>' : ''}
      <tf-column key="result" label="Dane osobowe" renderer="html"></tf-column>
      <tf-column key="evidence" label="Skąd taki wynik" renderer="html"></tf-column>
      <tf-column key="origin" label="Źródło" renderer="html" hide-below="1024"></tf-column>`;
    const phone = window.innerWidth <= 720;
    const html = `${details}${phone ? `<tf-disclosure class="job-filters" label="Wyszukiwanie i filtry"${flags.q || flags.state || flags.asset ? ' open' : ''}>` : ''}<div class="filters file-filters">
      <tf-searchbox class="f-wide" placeholder="Szukaj pliku lub ID" value="${esc(flags.q)}" debounce="120"></tf-searchbox>
      ${show ? `<tf-select data-file-state aria-label="Wynik analizy">${[['', 'Każdy wynik'], ['tak', 'Wykryto'], ['nie', 'Nie wykryto'], ['brak', 'Do sprawdzenia']].map(([key, text]) => `<option value="${key}"${flags.state === key ? ' selected' : ''}>${text}</option>`).join('')}</tf-select>` : ''}
      ${global ? `<tf-select data-file-asset aria-label="Zbiór plików"><option value="">Wszystkie zbiory</option>${assetIds.map((key) => `<option value="${key}"${flags.asset === key ? ' selected' : ''}>${esc(OD.ASSETS[key].name)}</option>`).join('')}</tf-select>` : ''}
      <span class="file-matches" aria-live="polite"></span></div>
      ${phone ? '</tf-disclosure>' : ''}<tf-table class="t-files" empty-message="${!show && !all.length ? 'Nie ma plików do sprawdzenia' : 'Brak plików spełniających filtry'}">${cols}</tf-table>
      <p class="file-note">Początkowe wpisy są przykładowe. Dodane teksty ocenia lokalny model demonstracyjny. Brak wykrycia nie gwarantuje braku danych osobowych.</p>`;
    return { html, mount: (main) => {
      const table = main.querySelector('.t-files');
      const draw = () => {
        const q = flags.q.trim().toLowerCase();
        const filtered = all.filter((f) => (!q || `${f.name} ${f.id}`.toLowerCase().includes(q))
          && (!flags.state || !show || OD.fileValue(f) === flags.state) && (!flags.asset || f.asset === flags.asset));
        main.querySelector('.file-matches').textContent = countFiles(filtered.length);
        table.rows = filtered.map((file) => ({
          id: file.id, path: OD.fileRoute(file.asset, file.id, v),
          file: `<a class="record-link" href="${OD.fileRoute(file.asset, file.id, v)}">${ic('file')}<span>${esc(file.name)}<span class="c2 mono">${file.id} · w. ${file.version}</span></span>${ic('chevron-right')}</a>`,
          asset: esc(OD.ASSETS[file.asset].name), result: fileLabel(file), evidence: esc(OD.fileDecisionText(file)),
          origin: file.review ? 'Weryfikacja' : file.task ? 'Model lokalny' : file.result.stage === 'unread' ? 'Brak tekstu' : 'Import',
        }));
      };
      draw();
      main.querySelector('.file-filters tf-searchbox').addEventListener('search', (e) => { flags.q = e.detail.value; draw(); });
      for (const [selector, field] of [['[data-file-state]', 'state'], ['[data-file-asset]', 'asset']]) {
        main.querySelector(selector)?.addEventListener('change', (e) => {
          if (e.detail?.value !== undefined) { flags[field] = e.detail.value; draw(); }
        });
      }
      table.addEventListener('row-click', (e) => OD.go(e.detail.row.path, { from: OD.placeName() }));
    } };
  };
  OD.assetFileList = (id, v) => listView(OD.filesAt(id, v), 'pliki', id, v);
  OD.allFilesScreen = (mode) => {
    const all = OD.visibleFiles();
    if (!all.length) return { html: OD.denied() };
    const list = listView(mode === 'weryfikacja' ? all.filter(OD.reviewNeeded) : all, mode);
    const html = `<div class="page">${OD.backLink()}<header class="page-h"><div><h1 tabindex="-1">Katalog danych</h1>
      <p>Każdy wynik dotyczy jednej wersji pliku.</p></div></header>${OD.catalogTabs(mode)}${list.html}</div>`;
    return { html, mount: (main) => { OD.bindCatalogTabs(main, mode); list.mount(main); } };
  };
})();
