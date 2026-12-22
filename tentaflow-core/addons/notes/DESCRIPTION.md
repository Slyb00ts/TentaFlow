# Notatki

W jednym miejscu możesz pisać, wspólnie redagować dokumenty i wyszukiwać informacje w notatkach oraz w dostępnych plikach projektów. Zacznij od pustej notatki, dyktowania albo importu. Do pisania, łączenia notatek i wyszukiwania słów nie potrzebujesz modelu AI.

## Pisanie i współpraca

Tytuł i treść tworzą jeden dokument. Edytor pokazuje zmiany i kursory pozostałych osób. Na pasku znajdziesz formatowanie tekstu, nagłówki, listy, tabele, obrazy, załączniki oraz przełącznik między edycją wizualną, źródłem Markdown i czytaniem. Podczas dyktowania możesz pisać dalej. Rozpoznany tekst trafi w miejsce, w którym zacząłeś dyktować.

Zmiany zapisują się automatycznie. `Ctrl/Cmd+S` wysyła oczekujące zmiany od razu. Komunikat „Zapisano” oznacza, że węzeł przechowujący dokument potwierdził zapis. Jeśli połączenie się urwie, pozostaw kartę otwartą do czasu ponownego połączenia i potwierdzenia zapisu.

W historii wersji osoba z prawem edycji może nazwać wersję, porównać zmiany i przywrócić tytuł oraz treść. Jeśli ktoś zmienił dokument po porównaniu, trzeba porównać go jeszcze raz. Przywracanie zachowuje punkt powrotu, bieżące uprawnienia i powiązania projektu.

## Organizacja

- Widoki **Wszystkie**, **Przypięte**, **Moje**, **Udostępnione mi** i **Kosz** pokazują liczbę notatek. Możesz sortować listę według tytułu, daty utworzenia albo ostatniej zmiany. Przeglądarka zapamiętuje układ i otwarte karty.
- We właściwościach ustawisz ikonę, status, datę, własne pola i tagi. Właściciel może włączyć opcję **Używaj jako szablonu**. Nowa notatka z szablonu dostaje własne kopie załączników. **Dzisiaj** otwiera lub tworzy notatkę dla lokalnej daty urządzenia.
- Dodaj tag we właściwościach lub wpisz `#tag` w treści. Zmiana nazwy na już używaną łączy tagi. Zmiana nazwy i usuwanie tagu obejmują Twoje własne notatki.
- Wpisz `[[`, żeby wybrać cel z dostępnych notatek. Działają też `[[Tytuł#Nagłówek]]` i `[[Tytuł|etykieta]]`. Dawny tytuł zostaje aliasem. Panel kontekstu pokazuje spis treści, linki w obu kierunkach i graf otwartej notatki.
- `Ctrl/Cmd+K` otwiera paletę. `Ctrl/Cmd+\` przełącza pasek boczny, a `Ctrl/Cmd+Shift+\` panel kontekstu. Z trybu skupienia wyjdziesz klawiszem `Esc`. Na telefonie widoki przełączasz na dolnym pasku.

## Dostęp i projekty

Właściciel może udostępnić notatkę albo cały folder. W oknie udostępniania wybierz osoby, grupy lub projekt i ustaw odczyt albo edycję. Organizacji można nadać odczyt, jeśli administrator zezwolił na takie udostępnianie. Skopiowany link otwiera notatkę tylko osobom, które już mają do niej dostęp.

Notatka dziedziczy dostęp z folderów. Po przeniesieniu jej lub folderu zmieniają się też odziedziczone prawa. Cofnięcie jednego udostępnienia pozostawia prawa nadane inną drogą. Odbiorcy tracą dostęp do notatki przeniesionej do kosza.

Powiązanie notatki z projektem pozwala korzystać z niej w Project Studio. Samo powiązanie nie nadaje dostępu. Żeby zobaczyć notatkę w projekcie, potrzebujesz uprawnienia do wiedzy projektu i prawa do tej notatki. Odpowiedzi oparte na dokumentach mają numerowane źródła.

## Wyszukiwanie i graf

- **Słowa** przeszukują tytuł, treść i tagi. Możesz wpisać początek słowa, frazę w cudzysłowie albo pominąć polskie znaki. Wpisanie `lodz` znajduje też „Łódź”.
- **Pełne wyszukiwanie** łączy dopasowanie słów, znaczenia i powiązań dostępnych w indeksie. W filtrach wybierzesz m.in. autora, folder, tagi, projekt i okres ostatniej edycji. **Tylko moje notatki** ogranicza wyniki do dokumentów, których jesteś właścicielem.
- **Zapytaj ze źródłami** tworzy odpowiedź na podstawie dostępnych dokumentów. Możesz włączyć pliki projektowe, jeśli masz wymagane uprawnienia. Kliknięcie przypisu prowadzi do źródła.
- **Graf** pokazuje jawne powiązania także bez skonfigurowanego modelu. Po włączeniu analizy treści i zakończeniu indeksowania może uwzględniać również encje i fakty. Wyszukaj węzeł lub otwórz sąsiedztwo wybranej notatki.

## Import, eksport i kosz

Wybierz do 16 plików Markdown lub ZIP. Aby przenieść sejf z załącznikami, umieść je w archiwum razem z notatkami i zachowaj układ folderów. Import odtwarza ścieżki, tagi, aliasy, odsyłacze i dane z nagłówków YAML do 64 KiB. Pomija ukryte ścieżki. Jeśli nazwa koliduje z udostępnionym folderem, powstaje prywatny folder z kolejnym numerem. Przerwanie importu pozostawia już dodane notatki.

Eksport zapisuje w `notes.zip` Twoje aktywne notatki i ich załączniki. Ścieżki linków wskazują położenie plików w archiwum. Komentarze, formatowanie i kolejność kluczy w YAML mogą się zmienić.

Właściciel może przenieść do kosza notatkę lub folder z zawartością. Przywrócenie notatki odtwarza potrzebną ścieżkę folderów. Po 30 dniach zawartość kosza podlega automatycznemu usunięciu. Trwałe usunięcie obejmuje również historię i pliki.

## Konfiguracja i automatyzacja

Dyktowanie korzysta z aliasu `notes-stt`. Wspólna usługa wiedzy używa `rag-embeddings` do wyszukiwania według znaczenia i `rag-llm` do generowania odpowiedzi oraz wydobywania faktów. Administrator przyznaje uprawnienia do wiedzy, plików, nagrywania i projektów. Zmiany w indeksie pojawiają się w tle.

| Blok flow | Narzędzie | Działanie |
|---|---|---|
| `notes.search` | `search_notes` | Wyszukiwanie słów w dostępnych notatkach |
| `notes.create` | `create_note` | Utworzenie notatki z tytułem, treścią i tagami |
| `notes.append` | `append_note` | Dopisanie do dokumentu z uwzględnieniem równoległych zmian |
| `notes.get_related` | `get_related_notes` | Odczyt powiązanych notatek w wybranym zakresie |

Narzędzia działają z uprawnieniami osoby uruchamiającej flow. Agenci mogą też odnaleźć źródło Notatek przez `core.knowledge_list` i przeszukać je przez `core.knowledge_search`.
