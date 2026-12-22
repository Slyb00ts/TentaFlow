// ============ File: project.js - Let a reader trigger catalog registration from a source project. ============
(() => {
  const OD = window.OD;
  const { esc, count, ic } = OD;
  OD.projectScreen = () => {
    const id = OD.importId;
    const source = OD.projectSource;
    const items = OD.filesAt(id);
    const queued = !items;
    const files = queued ? OD.exampleBatch : items;
    const unresolved = queued ? 0 : files.filter(OD.reviewNeeded).length;
    const pump = items?.find((f) => f.example === 'pump' && !OD.reviewNeeded(f));
    const batch = items?.map((file) => OD.runs[file.task]).find((run) =>
      run?.batch && run.sourceVersion === OD.ASSETS[id].versions[0].v)?.batch;
    const status = (file) => OD.reviewNeeded(file) ? OD.chip('Do sprawdzenia', 'warn', 'question')
      : OD.fileValue(file) === 'tak' ? OD.chip('Wykryto', 'accent') : OD.chip('Nie wykryto', 'neutral');
    const examples = files.map((item, index) => {
      const file = queued ? `<b>${esc(item.name)}</b>` :
        `<a class="lnk" href="${OD.fileRoute(id, item.id)}">${esc(item.name)} · w. ${item.version} ${ic('chevron-right')}</a>`;
      const task = !queued && item.task && OD.job(item.task);
      const note = queued ? esc(item.text) : esc(OD.fileDecisionText(item));
      return `<li><span class="sample-file">${ic('file-text')}</span>
        <div class="batch-file">${file}<p>${note}</p>
          ${task ? `<a class="batch-task" href="#/ochrona/zadania/${task.id}">Zadanie analizy · ${task.id}</a>` : ''}</div>
        ${queued ? `<span class="batch-number">0${index + 1}</span>` : status(item)}</li>`;
    }).join('');
    const primary = queued ? '<tf-button variant="primary" data-batch icon="plus">Dodaj 3 przykłady do projektu</tf-button>'
      : `<tf-button variant="primary" icon="catalog" data-go="${OD.fileRoute(id)}" data-keep>Otwórz w katalogu</tf-button>`;
    const html = `<div class="page project-demo">${OD.backLink()}
      <header class="page-h"><div><h1 tabindex="-1">Projekt Umowy</h1>
        <p>${esc(source.name)}</p></div>
        ${OD.chip('Demonstracja', 'neutral')}</header>
      <section class="card project-samples">
        <header><span class="project-folder">${ic('folder')}</span><div>
          <h2>${queued ? 'Pusty folder projektu' : esc(source.name)}</h2>
          <p>${queued ? 'Pierwszy plik utworzy zbiór w katalogu.' :
            `${count(files.length, 'plik', 'pliki', 'plików')} · wersja zbioru ${OD.ASSETS[id].versions[0].v} · ${id}`}</p>
        </div>${batch ? `<tf-button variant="secondary" size="sm" icon="activity" data-go="#/zdarzenia/${batch}" data-keep>Pokaż import w Zdarzeniach</tf-button>` : ''}</header>
        <div class="project-intro"><h2>${queued ? 'Trzy pliki do dodania' : 'Dane osobowe w plikach'}</h2>
        <p>${queued ? 'Wszystkie trafią do tego folderu. Model przeczyta każdy plik osobno.' :
          `Folder jest już w katalogu. ${unresolved ? `Do sprawdzenia ${count(unresolved, 'plik', 'pliki', 'plików')}.` : 'Każdy plik ma już wynik.'} Wybierz plik, żeby zobaczyć szczegóły.`}</p></div>
        <ul class="batch-items">${examples}</ul>
        <footer>${OD.recording ? primary : '<tf-button data-file-reconnect variant="primary" icon="restore">Przywróć zapis</tf-button>'}
          <tf-button variant="secondary" data-from-project icon="file">${queued ? 'Dodaj własny tekst' : 'Dodaj pliki'}</tf-button>
        </footer>
        ${OD.recording ? '' : '<p class="project-warning">Ewidencja jest niedostępna. Dodawanie i analiza czekają na przywrócenie zapisu.</p>'}
      </section>
      <aside class="project-info">${ic(pump ? 'chat' : 'brain')}<div><b>${pump ? 'Które pliki trafią do czatu?' : 'Analiza lokalna'}</b>
        <p>${queued ? 'Model demonstracyjny działa w tej karcie. Możesz też wypróbować własny krótki tekst z fikcyjnymi danymi. Treść pozostaje na urządzeniu.' :
          pump ? `Zadaj pytanie o wymianę filtra. Na karcie zadania zobaczysz tylko użyty plik „${esc(pump.name)}”.` :
          'Zadanie uwzględnia wyniki użytych plików. Po zmianie treści model oceni nową wersję. Może przeoczyć dane osobowe.'}</p>
        ${pump ? '<tf-button data-project-ask variant="secondary" size="sm" icon="chat">Zapytaj o filtr w czacie</tf-button>' : ''}</div>
      </aside></div>`;
    return { html, mount: (main) => {
      main.querySelector('[data-batch]')?.addEventListener('click', () => {
        if (OD.filesAt(id) || !OD.sourceAllowed() || !OD.recording) return;
        OD.importTexts(id, OD.exampleBatch);
        OD.refresh();
      });
      main.querySelector('[data-project-ask]')?.addEventListener('click', () => OD.openFilePrompt(id, pump));
      main.querySelector('[data-from-project]').addEventListener('click', () => OD.openFileWindow(id));
      main.querySelector('[data-file-reconnect]')?.addEventListener('click', () => {
        OD.recording = true;
        OD.refresh();
      });
    } };
  };
})();
