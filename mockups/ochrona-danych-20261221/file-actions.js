// ============ File: file-actions.js - Process only the text explicitly submitted to the offline catalog. ============
(() => {
  const OD = window.OD;
  const { esc } = OD;
  const examples = [
    ['Instrukcja', 'Instrukcja serwisowa.txt', 'Przed uruchomieniem pompy sprawdź stan filtra. Filtr należy wymieniać co trzy miesiące.'],
    ['Płace', 'Wypłaty.txt', 'Pracownik numer 71 otrzymał wynagrodzenie w wysokości 6800 zł.'],
    ['Kontakt', 'Kontakt.txt', 'W sprawie odbioru zadzwoń do opiekuna. Adres e-mail opiekuna to serwis@example.test.'],
    ['Niejasny opis', 'Notatka.txt', 'Oryginał przekazano we wtorek. Załącznik nr 2.'],
  ];
  OD.exampleBatch = [0, 1, 3].map((n, i) => ({ name: `Notatka-${i + 1}.txt`, text: examples[n][2], example: n === 0 ? 'pump' : undefined }));
  const limit = 32768;
  const maxFiles = 10;
  OD.openFileWindow = (id, previous = null) => {
    if (!OD.canAddFile(id)) return;
    const asset = id === OD.importId ? OD.projectSource : OD.ASSETS[id];
    let closing = false;
    const current = OD.filesAt(id);
    const title = previous ? 'Nowa wersja pliku' : id === OD.importId ? 'Dodaj do projektu Umowy' : 'Dodaj do zbioru';
    const name = previous?.name || `Notatka-${(current?.length || 0) + 1}.txt`;
    OD.window({
      title, subtitle: asset.name, icon: 'file', width: 610,
      body: `<p class="w-lead">Zapis uruchamia lokalny model demonstracyjny. Użyj fikcyjnych danych. Tekst pozostaje w przeglądarce.</p>
        <tf-segmented data-file-mode size="md" label="Źródło treści" value="paste"><option value="paste">Wpisz tekst</option><option value="disk">Z urządzenia</option></tf-segmented>
        <div class="file-compose" data-file-paste>
          <div class="file-examples">${examples.map(([label], i) => `<tf-button variant="secondary" size="sm" data-insert="${i}">${esc(label)}</tf-button>`).join('')}</div>
          <tf-input label="Nazwa pliku" value="${esc(name)}" maxlength="160" data-filename></tf-input>
          <tf-textarea rows="5" label="Treść" placeholder="Wybierz przykład powyżej albo wpisz własny tekst…" data-file-text></tf-textarea>
        </div>
        <div class="file-compose" data-file-disk hidden>
          <p class="w-lead">Pliki tekstowe UTF-8 do 32 KiB. ${previous ? 'Wybierz jeden plik.' : 'Możesz dodać do 10 plików naraz.'} Obsługiwane formaty to TXT, CSV, TSV i MD. Skan lub PDF wymaga wcześniejszego odczytu tekstu.</p>
          <input type="file" accept=".txt,.csv,.tsv,.md" ${previous ? '' : 'multiple'} hidden>
          <tf-button variant="secondary" icon="folder" data-file-pick>${previous ? 'Wybierz plik' : 'Wybierz pliki'}</tf-button><p data-chosen class="w-lead"></p>
        </div>
        <p class="w-lead">${previous ? `Poprzednia wersja ${previous.version} zachowa swój wynik. Od nowa ocenimy tylko zmieniony plik.` : 'Każdy plik dostanie własny identyfikator, wersję i ocenę. Nazwa pliku nie wpływa na wynik.'}</p>
        <div class="w-err" data-file-error role="alert" hidden></div>
        <tf-button size="sm" variant="secondary" data-enable-recording hidden>Przywróć zapis</tf-button>`,
      foot: OD.windowFoot(previous ? 'Zapisz wersję' : id === OD.importId ? 'Dodaj do projektu' : 'Dodaj do zbioru'),
      mount: (win) => {
        win.addEventListener('closing', () => { closing = true; });
        const get = (s) => win.querySelector(s);
        get('[data-file-mode]').addEventListener('change', (e) => {
          const disk = e.detail?.value === 'disk';
          get('[data-file-paste]').hidden = disk;
          get('[data-file-disk]').hidden = !disk;
          get('[data-file-error]').hidden = true;
        });
        win.querySelectorAll('[data-insert]').forEach((el) => el.addEventListener('click', () => {
          const [, title, example] = examples[Number(el.dataset.insert)];
          if (!previous) get('[data-filename]').value = title;
          get('[data-file-text]').value = example;
          get('[data-file-error]').hidden = true;
        }));
        const picker = get('input[type="file"]');
        get('[data-file-pick]').addEventListener('click', () => picker.click());
        picker.addEventListener('change', () => {
          get('[data-chosen]').textContent = Array.from(picker.files, (file) => file.name).join(' · ');
          get('[data-file-error]').hidden = true;
        });
        get('[data-enable-recording]').addEventListener('click', () => {
          OD.recording = true;
          get('[data-file-error]').hidden = true;
          get('[data-enable-recording]').hidden = true;
        });
      },
      action: async (act, win) => {
        if (act !== 'save' || win.hasAttribute('aria-busy')) return;
        const get = (s) => win.querySelector(s);
        const error = (text) => {
          get('[data-file-error]').hidden = false;
          get('[data-file-error]').textContent = text;
        };
        if (!OD.recording) {
          get('[data-enable-recording]').hidden = false;
          return error('Ewidencja jest niedostępna. Nie zapisano pliku ani nie uruchomiono modelu. Treść czeka w formularzu.');
        }
        let items;
        if (get('[data-file-disk]').hidden) {
          const text = get('[data-file-text]').value;
          const name = get('[data-filename]').value.trim();
          if (!name || name.length > 160) return error('Wpisz nazwę do 160 znaków.');
          if (!text.trim()) return error('Wpisz treść lub wybierz jeden z przykładów.');
          if (new TextEncoder().encode(text).length > limit) return error('Tekst w tej demonstracji może mieć do 32 KiB.');
          items = [{ name, text }];
        } else {
          const selected = [...get('input[type="file"]').files];
          if (!selected.length) return error('Wybierz plik z urządzenia.');
          if (selected.length > (previous ? 1 : maxFiles)) return error('Przekroczono dopuszczalną liczbę plików.');
          if (selected.some((f) => !/\.(txt|csv|tsv|md)$/i.test(f.name) || f.size > limit || f.name.length > 160)) {
            return error('Sprawdź rozszerzenia, nazwy do 160 znaków i rozmiar do 32 KiB. Nie dodano żadnego pliku.');
          }
          win.setAttribute('aria-busy', 'true');
          try {
            items = await Promise.all(selected.map(async (file) => ({ name: file.name, text: await file.text() })));
          } catch {
            return error('Nie udało się odczytać wybranych plików. Żaden nie został dodany.');
          } finally {
            win.removeAttribute('aria-busy');
          }
        }
        if (!win.isConnected || closing) return;
        if (current !== OD.filesAt(id) || !OD.canAddFile(id) || !OD.recording) {
          return error('Zmieniono zbiór lub dostęp. Otwórz ponownie aktualną wersję.');
        }
        const records = OD.importTexts(id, items, previous);
        const unresolved = records.filter(OD.reviewNeeded).length;
        get('[data-file-text]').value = '';
        win.close(true);
        OD.ui.files = { asset: '', state: '', q: '' };
        OD.go(OD.fileRoute(id, records.length === 1 ? records[0].id : null), { from: OD.placeName() });
        if (records.length > 1) {
          OD.toast('Dodano pliki', `Zapisano ${records.length}. Do sprawdzenia pozostało ${unresolved}.`, unresolved ? 'warning' : 'success');
        }
      },
    });
  };

  OD.reviewFile = (asset, file) => {
    if (!OD.canReviewFile(asset) || file.result.stage === 'unread' || !OD.filesAt(asset).includes(file)) return;
    const initial = OD.fileValue(file);
    const revision = file.log.length;
    OD.window({
      title: 'Weryfikacja pliku', subtitle: `${file.name} · wersja ${file.version}`, icon: 'eye', width: 550,
      body: `<p class="w-lead">Sprawdź tę wersję u źródła lub uzyskaj potwierdzenie od opiekuna. Zachowamy wynik automatyczny i Twoją decyzję.</p>
        <tf-segmented label="Czy plik zawiera dane osobowe?" value="${initial}" size="md"><option value="tak">Tak</option><option value="nie">Nie</option><option value="brak">Nie ustalono</option></tf-segmented>
        <tf-textarea rows="3" label="Podstawa decyzji" placeholder="Opisz sposób sprawdzenia bez przytaczania danych osoby."></tf-textarea>
        <p class="w-lead">Korekta dotyczy tej wersji pliku. Zapis poprzednich zadań pozostanie bez zmian. Kolejna wersja przejdzie własną analizę.</p>`,
      foot: OD.windowFoot('Zapisz decyzję'),
      action: (action, win) => {
        if (action !== 'save') return;
        const value = win.querySelector('tf-segmented').value;
        const field = win.querySelector('tf-textarea');
        const reason = field.value.trim();
        if (!OD.canReviewFile(asset) || !OD.filesAt(asset).includes(file) || revision !== file.log.length) {
          field.setAttribute('error', 'Stan zmienił się w czasie edycji. Otwórz plik ponownie.');
          return;
        }
        if (!reason || initial === value) {
          field.setAttribute('error', initial === value ? 'Wybierz inne oznaczenie.' : 'Podaj podstawę decyzji.');
          return;
        }
        const by = OD.me().who;
        file.review = { value, by };
        file.log.unshift({ at: OD.now(), by, title: 'Zmieniono oznaczenie tej wersji pliku', reason,
          changes: [{ field: 'Dane osobowe', before: OD.PERSONAL[initial], after: OD.PERSONAL[value] }] });
        win.close(true);
        OD.refresh();
        OD.toast('Zapisano decyzję', 'Kolejne zadania uwzględnią tę zmianę.');
      },
    });
  };
})();
