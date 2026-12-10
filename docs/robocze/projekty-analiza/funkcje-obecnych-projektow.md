# Funkcje obecnego UI Projektów (spis z kodu, 2026-12-03)

Lista kontrolna do przeprojektowania. Funkcje obecne mają zostać, tylko w nowym interfejsie.
Mapowanie na nowy zestaw mockupów: `mockups/projekty-cykl-20261203/SPEC-fala2.md`, sekcja 12.
PS oznacza `tentaflow-core/www/js/modules/project-studio.js`.

Mockupy `projekty-20260723` pokazują kilka rzeczy, których w kodzie nie ma: Retencja, zakładka
Dokumentacja, „Utwórz zadanie” z odpowiedzi czatu, wybór modelu w czacie.

## 1. Chat (`renderChat`, `sendChatMessage`)

**W trakcie odpowiedzi:**
- Strumieniowanie markdown z kursorem; trzy kropki przed pierwszym tokenem.
- Linia statusu etapu (`chatStatusText`): nazwa bloku przepływu RAG albo „narzędzie X” przy
  wywołaniu narzędzia przez agenta. Zostaje po ostatnim tokenie, bo odpowiedź jest jeszcze
  sprawdzana. Źródło: `stream_handlers.rs` (`chat_status`, broker postępu).
- Przypisy (`groupCitations`, `citationsHtml`):
  - chipy „plik · [1] [3]” grupowane po pliku;
  - okno fragmentów (`openCitationWindow`);
  - pseudo-źródło „streszczenie źródła”;
  - serwer może podmienić tekst odpowiedzi na wersję z poprawionymi przypisami.
- Wydajność (`updateChatMetrics`, `chat-metrics.js`), per rozmowa, tylko w pamięci karty: bieżące
  tok/s, średnia z n, sparkline, TTFT, podpowiedź z wyjaśnieniem.

**Historia i sterowanie:**
- Lista rozmów (prywatne) z tytułem i podglądem ostatniej wiadomości. Na wąskim ekranie szuflada.
- Nowa rozmowa z tytułem z pierwszej wiadomości. Zmiana nazwy i usunięcie.
- Historia: 50 ostatnich wiadomości.
- Stop zamiast Wyślij, kopiowanie, Enter / Shift+Enter.
- Licznik znaków od 50%, ostrzeżenie od 90% (limit 24 000).

**Czego nie ma:** wyboru modelu i przepływu (decydują ustawienia projektu), zakresu źródeł,
ponowienia, opinii, załączników, trybu agenta.

## 2. Wiedza i źródła

- **Źródła:**
  - rodzaje: dokument, URL, git, ZIP, OpenAPI (git i ZIP wymagają obszaru `repos`);
  - okno dodawania z formularzem zależnym od rodzaju (git: URL, gałąź, podkatalog, token);
  - upload w kawałkach po 512 KiB z postępem dla każdego pliku;
  - edycja źródła, ustawienie i wyczyszczenie tokenu git.
- **Ingest:** postęp z logiem faz i plików (do 200 linii), pasek, Anuluj, odpytywanie co 3 s,
  wznowienie śledzenia po powrocie. Ponowny ingest, odświeżenie git z przyrostową reindeksacją.
- **OpenAPI:** tabela endpointów i eksport CSV.
- **Przeszukaj:** filtr źródeł jako chipy, wynik (score), fragment, podgląd, przejście do Plików.
- **Pliki:** drzewo albo tabela, stronicowanie po 50, filtr, podgląd w edytorze kodu, kopiowanie
  ścieżki, usunięcie z indeksu, notatka o pominięciu albo błędzie.
- **Graf:**
  - stan TentaGrafu (dokumenty, pasaże, encje, fakty, synonimy);
  - akcje „zbuduj brakujące”, „ponów nieudane”, „przelicz embeddingi”, każda z szacunkiem kosztu;
  - tabela relacji i encji z filtrem (limit 2000).

## 3. Dokumentacja

Tylko moduł `docs` w szablonach i funkcja agenta `documentalist`. Zakładki ani edytora nie ma.

## 4. Testy

- **Przypadki:** import CSV, operacje masowe, duplikowanie, edytor ręczny i kodowy, wersje
  i przywracanie, próbne uruchomienie, asystent kodu.
- **Zestawy:** edytor puli przypadków.
- **Przebiegi:** ręczne, automatyczne, wydajnościowe; pulpit testera, live log, artefakty, CSV.
- **Generowania:** oś czasu agenta (`TfAgentActivity`) i recenzja.
- **Środowiska:** z kolejką akceptacji.
- **Harmonogramy.**
- **Raporty:** KPI, porównanie wydajności, wydruk.
- **Moja praca.**

## 5. Zadania

- **Widoki:** lista i tablica (przeciąganie zmienia status), zakres z podprojektami.
- **Filtry:** typ, status, ważność, „moje”, zarchiwizowane.
- **Pasek:** świeżość indeksu, typy zadań, zajętość miejsca na załączniki.
- **Okno zadania:**
  - opis markdown z podglądem, rodzic i epik, relacje;
  - komentarze z @wzmiankami, edycja i usuwanie komentarzy;
  - czas w statusach, historia;
  - przekazanie z przypiętą notatką, „niekontynuowane”, przeniesienie do innego projektu;
  - archiwizacja z cofnięciem, kopiowanie linku.
- **Media:** wznawialny upload, wklejanie ze schowka, galeria, podgląd wideo z konwersją.

## 6. ML Studio (Połączenia)

- **Karta połączenia:** stan treningu, metryki, zbiory, modele, ostatnia synchronizacja.
- **Akcje:** otwórz, utwórz, podepnij istniejący, ustawienia, „synchronizuj teraz”, odłącz
  z odebraniem dostępu.
- **Mapowanie uprawnień:** poziom w projekcie `read` / `write` / `admin` przekłada się na
  `viewer` / `editor` w ML Studio.

## 7. Członkowie

- **Grupy:** stali, dziedziczeni, czasowi, wygasli.
- **Uprawnienia:** efektywne jako chipy obszar R/W/A; edycja dostępu (funkcje, administrator, data
  wygaśnięcia).
- **Zaproszenia**, przekazanie własności, przekazanie pracy przy usuwaniu członka.
- **Katalog funkcji** z edytorem grantów i macierzą, lista agentów projektu.
- **Granty twórców projektu** istnieją tylko w protokole, bez UI.

## 8. Ustawienia

- **Podstawy:** nazwa, prefiks klucza (blokowany po użyciu), opis.
- **Typy zadań.**
- **Moduły:** `knowledge` wymagany, `tests`, `docs`, `chat`, `tasks`; przy dziedziczeniu zablokowane.
- **Graf:** „Ekstrakcja grafu” i „TentaGraf w wyszukiwaniu”, każdy z własnym zapisem i ostrzeżeniem
  o koszcie.
- **RAG:** przepływ ingestu, przepływ wyszukiwania, model projektu (aliasy), poziom rozumowania
  streszczeń.
- **Agenci:** 7 funkcji z modelem.
- **Tagi:** dodawanie, zmiana nazwy, usuwanie, liczba użyć.
- **Podprojekty i dziedziczenie** z podglądem różnic.
- **Strefa niebezpieczna:** archiwizacja i usunięcie projektu.

## 9. Lista, kreator, przegląd, powiadomienia

- **Lista:**
  - karty albo tabela;
  - filtry aktywne / archiwum / zakończone / wszystkie, filtr funkcji, wyszukiwarka;
  - drzewo podprojektów, liczniki zadań;
  - menu: podprojekt, przenieś, zakończ albo wznów z listą blokujących zadań, import.
- **Kreator (3 kroki):** nazwa, prefiks i szablon; moduły; zespół z funkcjami i datą wygaśnięcia.
- **Przegląd:** KPI, trend zdawalności, ostatnie przebiegi, aktywność, szybkie akcje. Według
  właściciela niepotrzebny w nowym projekcie.
- **Powiadomienia:** dzwonek, toast, „oznacz wszystkie”, deep linki.

## 10. Inne

- **Eksport:** zakres (węzeł albo poddrzewo), przebiegi, wektory, nazwiska, postęp z logiem, pobranie
  przez podpisany URL.
- **Import:** podgląd drzewa i decyzja o wektorach.
- **Deep linki:** `projectId`, `tab`, `sub`, `runId`, `genId`, `taskKey`/`taskId`, `eventId`,
  `commentId`.

## Funkcje łatwe do zgubienia

1. Status etapu RAG widoczny także po ostatnim tokenie.
2. Tok/s ze średnią i sparkline oraz TTFT per rozmowa.
3. Podmiana tekstu na wersję z poprawionymi przypisami.
4. Przypisy grupowane po pliku i pseudo-źródło „streszczenie źródła”.
5. Stop zamiast Wyślij, licznik znaków z progami 50% i 90%.
6. Wznawianie śledzenia ingestu po powrocie.
7. Szacunek kosztu przy akcjach TentaGrafu.
8. Osobny zapis przełączników grafu.
9. Poziom rozumowania streszczeń.
10. Token git: ustaw albo wyczyść, bez odczytu.
11. Wznawialne uploady i wklejanie ze schowka.
12. Przypięta notatka przekazania, czas w statusach.
13. Świeżość indeksu zadań.
14. Zakończenie projektu z listą blokujących zadań i potwierdzeniem przez wpisanie prefiksu.
15. Deep linki z powiadomień do przebiegu, zdarzenia, komentarza.
