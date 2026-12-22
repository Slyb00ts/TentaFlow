# TentaFlow a kryteria C.1 i C.2

**Aktualne dokumenty.** [Przewodnik użytkownika](obsluga.md) · [Wdrożenie dla administratora](wdrozenie.md) · [Pliki S3 w Katalogu i zakres dla TentaNas](katalog-s3-tentanas.md) · [Pokrycie zadań ML i próby odbiorowe](pokrycie-ml.md) · [Wyniki prób](wyniki-prob.md)

Opisują one prace prowadzone lokalnie od rewizji `4fc30a658`. [Wyniki prób](wyniki-prob.md) podają, co pokazano 22 grudnia 2026 r. na węźle testowym z fikcyjnymi danymi, a czego jeszcze nie potwierdzono. To demonstracja, nie odbiór. Dokumenty nie stwierdzają wdrożenia u klienta ani spełnienia całej SWZ.

Automatyczna ocena plików w Katalogu jest już w kodzie. Jej działanie i granice opisują [przewodnik użytkownika](obsluga.md#katalog-danych) i [przewodnik administratora](wdrozenie.md#jak-powstaje-ocena-pliku), a [próby do wykonania](pokrycie-ml.md#automatyczna-klasyfikacja-plików) mapa ścieżek ML. [Projekt klasyfikacji](klasyfikacja-plikow.md) i [projekt ochrony](ochrona-ai-bus-trening.md) pokazują wcześniejsze założenia.

Poniższy audyt, porównanie analiz i makiety dotyczą wersji sprzed tych prac. Pozostają jako materiał historyczny i punkt odniesienia.

[**Otwórz interaktywną makietę**](../../output/html/tentaflow-c1-c2.html) · [58 scenariuszy](../../output/html/tentaflow-c1-c2.html#/scenariusze) · [Przewodnik po dziesięciu podpunktach](przewodnik.md) · [Wspólny plan](plan.md) · [Karta odbioru PDF](../../output/pdf/tentaflow-c1-c2.pdf)

**Stan na 21 grudnia 2026 r.** Wszystkie trzy niezależne analizy prowadzą do tego samego wyniku. Na rewizji `6243039e6` nie da się wykazać pełnego spełnienia C.1 ani C.2. Ocena dotyczy obecnego produktu. „TAK” w pokazanym fragmencie SWZ jest zobowiązaniem do dostarczenia danego zakresu na etapie realizacji.

| Zakres | Stan dostępny w kodzie | Co uniemożliwia odbiór |
| --- | --- | --- |
| **C.1 · 2 pkt** | Tabele czynności i naruszeń, początkowe czynności, role i częściowa synchronizacja | Brak prowadzenia obu rejestrów z powiązaniami do konkretnych zasobów, niezależną kontrolą praw, historią zmian i eksportem z ID. |
| **C.2 · 3 pkt** | Fragmenty audytu czatu i embeddingów, przebiegi techniczne, dane o części treningów | Brak gwarantowanego zapisu każdego zadania z wersjami danych i modelu, jednej kompletnej karty, celu i odwołania, wykazu braków oraz czterech wspólnych filtrów z eksportem. |
| **Zdarzenia** | Oś czasu, wyszukiwarka, inspektor i częściowa informacja o sesji | Grupowanie po fragmentach przebiegu może rozbić jedno pytanie lub błędnie połączyć równoległe wywołania. To dodatkowa potrzeba użytkownika. |

**Ważne rozróżnienie.** Naruszenie ochrony danych to np. omyłkowe wysłanie pliku z danymi klientów niewłaściwemu adresatowi. Naruszenie może też polegać na utracie, zniszczeniu lub zmianie danych, a także na nieuprawnionym dostępie. Definicję i zakres dokumentowania opisują [art. 4 pkt 12 i art. 33 ust. 5 RODO w publikacji UODO](https://uodo.gov.pl/pl/file/1460). Informację może przekazać pracownik, dział IT lub system monitorowania. W projekcie uprawniona osoba rejestruje incydent i wiąże go z konkretnymi zasobami. Błąd modelu trafia do Zdarzeń, a brak opisu celu do wykazu „Do uzupełnienia”. Ani jedno, ani drugie samo w sobie nie jest zgłoszeniem naruszenia.

## Materiały do decyzji i odbioru

- [Sprawdź, co filtr przekazałby do AI](../../output/html/tentaflow-pii.html#nazwiska). [Badanie 18 detektorów PII i IBM Granite](research-pii.md) obejmuje zagraniczne nazwiska w polskich dokumentach, pominięcia i zmiany poza danymi osobowymi. [Projekt ochrony dla AI, Flow Buildera, TentaBus i treningu](ochrona-ai-bus-trening.md) opisuje proponowane rozwiązanie. Wyniki na danych syntetycznych nie wystarczają do włączenia automatycznej wysyłki.
- [Dodaj trzy pliki do pustego folderu](../../output/html/tentaflow-c1-c2.html#/projekt/umowy). Przykład pokazuje powstanie zbioru, trzy różne wyniki i pytanie o jeden plik. Własne krótkie teksty analizuje lokalny model demonstracyjny. Używaj fikcyjnych danych. [Projekt automatycznej klasyfikacji](klasyfikacja-plikow.md) opisuje obsługę istniejących projektów, skanów, aktualizacji i wyjątków. To rozszerzenie Astry po doprecyzowaniu wymagań przez użytkownika.
- [Makieta w jednym pliku HTML](../../output/html/tentaflow-c1-c2.html) otwiera się na rozmowie Nordwind. Wybierz „Scenariusze makiety” lub „Makieta”, aby zobaczyć pełny zakres. Po wpisaniu numeru podpunktu, np. `C.2.4`, możesz od razu otworzyć pasujący przykład. Osoby i wpisy są przykładowe. Zmiany trwają do odświeżenia karty.
- [Przewodnik](przewodnik.md) łączy każdy podpunkt z działaniem i oczekiwanym wynikiem. [Ocena makiet](ocena-makiet.md) zawiera osobne wrażenia Astry i Gemini z pierwszego kontaktu, listę poprawek i zakres późniejszych testów. Makieta pokazuje projekt przyszłego działania. Kod produktu pozostał bez zmian.
- [Pięciostronicowy skrót i karta odbioru w PDF](../../output/pdf/tentaflow-c1-c2.pdf) zawiera dziesięć pól do zaznaczenia po sprawdzeniu produktu i przykład drzewa rozmowy.
- [Wspólny plan wykonania](plan.md) obejmuje wszystkie podpunkty, kolejność prac, zasady powiązań i konkretne próby odbiorowe. Astra przygotowała przekrojowe zasady, katalog, Zdarzenia i scenariusze, Opus część o obu rejestrach i nawigacji, Gemini kontrakt ewidencji AI. Autorzy odnieśli się do pozostałych analiz i uzgodnili połączony plan.
- [Mapa ścieżek ML](pokrycie-ml.md) podaje punkty w kodzie i sposób sprawdzenia, czy każda czynna droga do modelu zostawia dowód. Wdrożenie C.2 jest możliwe bez C.1 przez wskazanie identyfikatora czynności z zewnętrznego rejestru.

## Trzy niezależne analizy

| Autor | Gdzie zajrzeć |
| --- | --- |
| [Astra 6.3](analiza-astra.md) | Macierz dziesięciu podpunktów, konkretne próby grupowania i współbieżności w JS, odtworzenie zmiany danych wejściowych w SQLite. |
| [Claude Code Opus 5.5 xhigh](analiza-opus.md) | Rozróżnienie deklaracji i kodu, pola rejestrów, techniczne ograniczenia oraz scenariusze odbiorowe. |
| [Gemini Neon](analiza-gemini.md) | Przepływ danych między modułami, role w organizacji, miejsca uruchamiania modeli i pokrycie operacji spoza czatu. |

Autorzy różnie nazywają częściowy stan. Istnienie tabeli lub pola może być wartościowym elementem technicznym, mimo że użytkownik nie może wykonać całej czynności. Różnice w nazwach ocen nie zmieniają wniosku. Propozycje z analiz są niezależnymi opiniami. Uzgodnione rozstrzygnięcia opisuje wspólny plan.

## Co przyjęliśmy po porównaniu analiz

- Jeden rekord zlecenia łączy wszystkie operacje i próby, z dokładnym wskazaniem użytych wersji dla każdej próby. Przekazanie do innego węzła nie tworzy drugiego zadania.
- Najpierw utrwalamy zlecenie. Tuż przed wykonaniem utrwalamy faktyczny model i wejścia. Po zakończeniu zapisujemy wynik. Wersja silnika, nazwa modelu lub data zapytania nie zastępują dowodu wersji.
- Inspektor może znaleźć i powiązać zasób, mając prawo do jego metadanych. Otwarcie pliku wymaga osobnego dostępu. Sam dostęp do pliku nie odsłania wpisów.
- Wykaz zadań na danych osobowych obejmuje brak celu, brak odwołania oraz brak obu pól. Nieustalona klasyfikacja jest oddzielnym stanem.
- Rodzic wywołania jest znany przy uruchomieniu. Nie przypisujemy go według ostatniego wiersza lub zbliżonej godziny. Po wygaśnięciu diagnostyki karta zadania nadal zawiera dowód użytych danych i modelu.

**Podstawa i ograniczenia.** Zrzut strony 26 z 33 dokumentu „swz_5269829” i widoczny początek strony następnej, kod oraz próby na sztucznych danych. Nie przeprowadzano odbioru na działającej instalacji. Pełny wzór umowy jest potrzebny m.in. do oceny terminu i odpowiedzialności za niewykonanie zakresu. Wspólna ocena techniczna nie rozstrzyga, co zaznaczyć w ofercie.
