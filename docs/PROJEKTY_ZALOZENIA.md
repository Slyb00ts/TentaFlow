# Projekty - założenia (wydanie 1, 2026-12-03)

Moduł Projekty prowadzi każdy projekt organizacji: rozwój własnych produktów, wdrożenia
i utrzymanie u klientów, bazy wiedzy, projekty ML. Wytwarzanie oprogramowania (zadania, git,
wydania, testy, SBOM, SSDLC, CRA) i obsługa klientów (umowy, SLA) to moduły, które projekt włącza,
gdy ich potrzebuje.

- Analiza poprzedniego projektu: `docs/PROJEKTY_ANALIZA_20261203.md`.
- Mockupy: `mockups/projekty-cykl-20261203/` (kontrakt `SPEC.md`, procedury BPMN w `procesy/`).
- Plany `PROJECT_STUDIO_WORKFLOW_PLAN.md` i `PROJECT_STUDIO_SECURITY_PLAN.md` zostają jako źródło
  szczegółów. Gdzie się różnią od tego dokumentu, **wiąże ten dokument**. Lista nadpisanych decyzji
  jest w sekcji 20.

## 1. Słownik (jedno słowo, jedno znaczenie)

| Pojęcie | Znaczenie | Nie mylić z |
|---|---|---|
| Projekt | jednostka pracy; ma typ, moduły, członków, dane | produktem (produkt to projekt typu „Rozwój produktu”) |
| Moduł | włączana część projektu (Zadania, Wydania, ML Studio, ...) | funkcją |
| Szablon | zestaw startowy projektu: moduły, wymagane role, macierz uprawnień; zostaje jako etykieta | rodzajem projektu (takiego podziału nie ma) |
| Funkcja | rola osoby lub agenta w projekcie (PM, Developer, Tester, Security, Release Manager, DevOps, Designer, Koordynator zgłoszeń) | modułem, poziomem uprawnień |
| Element danych | jedna pozycja w tabeli Dane: plik, repozytorium, link, specyfikacja API, notatka, nagranie | „źródłem” (tego słowa już nie używamy) |
| Zadanie | praca do wykonania; zawsze instancja procedury | zgłoszeniem klienta (to typ zadania w projekcie klienta) |
| Zgłoszenie klienta | zadanie w projekcie klienta objęte umową SLA | błędem produktu |
| Procedura | proces BPMN z biblioteki organizacji, wersjonowany | workflow (słowa nie używamy w interfejsie) |
| Krok | zadanie użytkownika, automatu albo agenta w procedurze | statusem (status to rzut kroku na kolumnę) |
| Zegar | licznik terminów z celami i pauzami | timerem BPMN (timer czyta termin z zegara) |
| Umowa | klient, produkty, okres, plan SLA, kalendarz wsparcia, okres wsparcia, kontakty | projektem klienta |
| Linia wsparcia | gałąź wersji produktu wspierana do daty (np. 2.4) | wydaniem |
| Wydanie | konkretna wersja (2.4.4) w linii; funkcjonalne, łatkowe albo bezpieczeństwa | kandydatem (rc) |
| Instalacja | klient × produkt × wydanie × środowisko, z historią | „wersją u klienta” |
| Żądanie scalenia | PR w GitHub, MR w GitLab; w interfejsie zawsze nazwa dostawcy („PR #88”, „MR !482”) | |
| Znalezisko | wynik skanera, pentestu albo zgłoszenia, po deduplikacji | podatnością potwierdzoną |
| Sprawa PSIRT | potwierdzona podatność lub incydent prowadzony przez PSIRT organizacji | zadaniem naprawczym |
| Firma | firma z Kontaktów (core); klient = firma z aktywną umową | „klientem” jako osobnym bytem (takiego nie ma) |
| Szansa | rekord handlowy w Sprzedaży (także Lead, Oferta z wersjami) | projektem handlowym (to przestrzeń pracy z modułem Szanse) |
| Projekt z klientem | dowolny projekt z polem „klient” (firma z Kontaktów); zwykle z szablonu Handlowy, potem z podprojektami Realizacja i Utrzymanie | osobnym rodzajem projektu (nie ma go) |
| Aktywność | e-mail, spotkanie, telefon, notatka z rozmowy, zaplanowany krok (usługa core) | zadaniem (zadanie jest instancją procedury) |
| Plan SLA | część serwisowa umowy | „Politykami limitów” we Flow Builderze |
| Kalendarz pracy | godziny, święta, strefa (core) | aplikacją Kalendarz (spotkania) |

## 2. Typy projektów i moduły

### 2.1 Moduły

| Grupa | Moduł | Co daje | Wymaga |
|---|---|---|---|
| Podstawa | **Dane** (zawsze włączone) | tabela elementów, przetwarzanie RAG, streszczenia, podgląd | - |
| | Chat | rozmowa z danymi projektu z przypisami do elementów | - |
| | Dokumentacja | dokumenty generowane z danych i zatwierdzane | - |
| Praca | Zadania | lista, tablica, procedury, „Moja praca” | - |
| | Sprinty i backlog | planowanie sprintu z pojemnością | Zadania |
| | Roadmapa | roadmapa produktu albo harmonogram wdrożenia (zależnie od typu projektu) | Zadania |
| | Czas pracy | ewidencja i szacunek kontra wykonanie | Zadania |
| Wytwarzanie | Repozytoria | GitHub, GitLab: gałęzie, PR/MR, pipeline, commity przy zadaniu | Zadania |
| | Wydania | linie wsparcia, wydania, bramki, changelog, instalacje u klientów | Zadania |
| | Testy | runda testów wydania, kolejka „Do weryfikacji”, testy agentowe w GUI (agent eksplorator klika po aplikacji według planu); stary menedżer przypadków nie przechodzi - testy wynikają z procedur i flow | - |
| | Bezpieczeństwo | znaleziska, SBOM, VEX, wyjątki, pentesty | Wydania |
| | Zgodność CRA | profil CRA produktu, Załącznik I, fazy SSDLC, dokumentacja techniczna, ocena zgodności | Bezpieczeństwo |
| Klient i sprzedaż | Umowa i SLA | umowa z firmą (część serwisowa), plan SLA, zgłoszenia, raport SLA | Zadania |
| | Szanse | szanse sprzedaży projektu (lista i tablica etapów), wartość ważona, zespół szansy, „Przekaż do realizacji”; dane należą do Sprzedaży | aplikacja Sprzedaż |
| | Oferty | wersje ofert z kalkulacją, PDF, akceptacja budżetu (procedura BPMN); dane Sprzedaży | Szanse |
| | Aktywności | oś e-maili, spotkań, telefonów i zaplanowanych kroków z osobami klienta; usługa Aktywności w core | - |
| | Finanse | budżet bazowy (zamrożona oferta), koszty i faktury, marża plan kontra wykonanie; dane Rozliczeń | aplikacja Rozliczenia |
| AI | ML Studio | powiązane projekty ML, modele, metryki treningu | - |
| | Agenci | agenci jako członkowie projektu z funkcją | - |

Zasady:
- Panel projektu i paleta pokazują tylko włączone moduły. Nie ma martwych zakładek.
- Wyłączenie modułu ukrywa go i zatrzymuje jego automaty (np. webhooki, harmonogramy testów),
  ale **nie usuwa danych**. Ponowne włączenie przywraca stan. Okno wyłączenia mówi, co się zatrzyma.
- Moduł, od którego zależą inne, ma w oknie listę zależnych (np. „Wydania - wyłączy też
  Bezpieczeństwo i Zgodność CRA”).
- Wyłączenia nie da się zrobić, gdy blokuje je obowiązek prawny: Bezpieczeństwo i Zgodność CRA
  w produkcie z otwartą sprawą PSIRT albo w okresie wsparcia (podpowiedź z powodem).
- Moduły w podprojekcie domyślnie dziedziczy z rodzica, z możliwością nadpisania.
- Moduł, który jest widokiem danych innej aplikacji (Szanse i Oferty - Sprzedaż, Finanse -
  Rozliczenia), bez tej aplikacji jest przygaszony z podpowiedzią. Projekt nie kopiuje tych danych:
  pokazuje je i wywołuje akcje aplikacji-właściciela.

### 2.2 Szablony projektów (decyzja właściciela 2026-12-05)

Projekty nie dzielą się na rodzaje. Ten sam projekt bywa najpierw handlowy, a potem realizacyjny.
**Szablon** ustawia tylko moduły na start, wymagane role i domyślną macierz uprawnień, a nazwa
szablonu zostaje jako etykieta projektu. Projekt z dowolnego szablonu może później włączyć każdy moduł.

| Szablon | Moduły na start | Wymagane role | Przykład |
|---|---|---|---|
| Dokumenty i chat | Dane, Chat, Dokumentacja | właściciel; reszta to udostępnienie | Przetargi 2026 |
| Handlowy | Dane, Chat, Zadania (procedura prosta), Szanse, Oferty, Aktywności, Dokumentacja | PM, opiekun handlowy, dział | Energetyka - DCIM, Szpital - moduł BMS 2027 |
| Realizacja | Dane, Chat, Zadania, Roadmapa (harmonogram), Czas pracy, Aktywności, Umowa i SLA (część wdrożeniowa) | PM, dział realizujący | Energetyka - DCIM › Realizacja |
| Utrzymanie | Dane, Chat, Zadania (zgłoszenia), Umowa i SLA, Czas pracy, Aktywności | PM, koordynator zgłoszeń, dział | Energetyka - DCIM › Utrzymanie |
| Rozwój produktu | Dane, Chat, Dokumentacja, Zadania, Sprinty, Roadmapa (produktu), Repozytoria, Wydania, Testy, Bezpieczeństwo, Zgodność CRA, Agenci | PM (właściciel produktu), dział | NextApp, TentaFlow |
| R&D | Dane, Chat, Dokumentacja, Zadania, Roadmapa, Czas pracy, Repozytoria | lider (PM), dział | Prognozy zużycia energii |
| ML | Dane, Chat, ML Studio | lider (PM) | Detekcja anomalii zasilania |
| Pusty | Dane | właściciel | |

**Klient jest polem drugorzędnym.** Każdy projekt może, ale nie musi, wskazywać firmę z Kontaktów
(i opcjonalnie umowę). Szablon od tego nie zależy.

**Podprojekty wynikają z procedur organizacji, nie z aplikacji.** Przykład: projekt
„Energetyka - DCIM” startuje z szablonu Handlowy. Po wygranej zespół zakłada w nim podprojekty
z szablonów Realizacja i Utrzymanie (akcja „Przekaż do realizacji” tylko to podpowiada). Aplikacja
pozwala na każdy układ: pojedynczy projekt, projekt z podprojektami albo zmianę modułów w miejscu.
Widok „z podprojektami” pokazuje całość, więc widać, co z czego wynika.

**Zgoda na duży budżet** (np. dwóch członków zarządu powyżej progu) będzie osobną procedurą BPMN
„Akceptacja projektu” uruchamianą przez szablon albo próg budżetu. Powstanie w późniejszym etapie.

## 3. Układ i nawigacja

Szkielet jak w Notatkach 2.0 (`mockups/notatki-20261202/SPEC.md`): cały ekran pracuje, bez ramek
i marginesów, przewijają się tylko panele.

```
| sidebar TentaFlow 240/56 | panel projektu 264 | praca 1fr | kontekst 380 |
```

- **Panel projektu** (zwijany, szerokość zapamiętana):
  - na górze przełącznik projektu: nazwa, typ, klient; otwiera wybór z wyszukiwaniem, ostatnimi,
    ulubionymi i drzewem podprojektów;
  - sekcja **Dla mnie**: Moja praca, Skrzynka;
  - sekcja **projektu**: włączone moduły z licznikami;
  - sekcja **Organizacja** (zależnie od uprawnień): Projekty (portfel), Klienci i umowy,
    PSIRT, Procedury, Integracje;
  - na dole „Ustawienia projektu”.
- **Górny pasek strefy pracy**: karty (otwarte widoki i elementy, np. „Tablica”, „NA-231”,
  „SEC-2026-014”), z prawej lupa (Ctrl+K), „+ Nowe” (menu), przycisk panelu kontekstu, gdy jest
  zwinięty. Link do zadania, sprawy, elementu danych otwiera **nową kartę**, nigdy nie podmienia
  bieżącej.
- **Pasek widoku**: jeden wiersz, czyli przełącznik widoku, filtry jako chipy, szukaj w widoku
  i jedna główna akcja widoku. Drugiego rzędu filtrów nie ma; dodatkowe filtry siedzą pod „+ Filtr”.
- **Panel kontekstu**: szczegóły zaznaczonego wiersza lub karty (zadanie, element danych,
  znalezisko, zgłoszenie) z przyciskiem „Otwórz w karcie”. Zwijany i zapamiętany.
- Maksymalnie dwa poziomy nawigacji nad treścią: panel projektu i pasek widoku. Nie ma nagłówka
  projektu, okruszków ani drugiego paska zakładek.
- Stan układu jest w `localStorage` (klucze jak w Notatkach: platformowy `tentaflow.sidebar`
  oraz `pj.widths`, `pj.ui.<widok>`).
- Elementy pływające (menu, popovery, podgląd po najechaniu, paleta, okna) mają niemal
  nieprzezroczyste, rozmyte tło.

## 4. Dane projektu

Jedna tabela wszystkich elementów projektu, bez grup.

| Kolumna | Treść |
|---|---|
| Nazwa | ikona typu, nazwa; drugi wiersz szary: skąd (nazwa pliku w archiwum, adres, `gałąź @ commit`) |
| Typ | Plik (PDF, DOCX, XLSX, PPTX, obraz, skan), Repozytorium, Strona WWW, Specyfikacja API, Notatka (addon Notatki), Nagranie (transkrypcja przez STT), Archiwum (rozpakowane do osobnych elementów z odnośnikiem „z archiwum X”) |
| Stan | Czeka, Przetwarzanie (etap: odczyt, fragmenty, wektory, graf; postęp), Gotowe, Gotowe bez grafu, Nieaktualne (źródło się zmieniło, czeka na odświeżenie), Błąd (powód jednym zdaniem i akcja), Pominięte (format bez tekstu) |
| Dodano | data i awatar osoby (albo „automat”, gdy odświeżenie) |
| Zmieniono | dla repozytoriów i stron: ostatnia synchronizacja, harmonogram odświeżania |
| Rozmiar | bajty, strony, pliki w repozytorium |
| Fragmenty | liczba fragmentów w indeksie |
| Etykiety | dowolne etykiety projektu (filtr i zakres dla Chatu) |
| Poufne | kłódka: element dostępny tylko dla funkcji z dostępem poufnym; przetwarzany wyłącznie modelem lokalnym |

Zachowanie:
- Najechanie na nazwę po 300 ms pokazuje kartę **streszczenia**: 3-5 zdań, pokrycie streszczenia
  (np. „streszczenie z 78% dokumentu”), etykiety, liczba fragmentów, „cytowany w 14 odpowiedziach”.
- Klik w wiersz otwiera **panel kontekstu** elementu z zakładkami:
  - Streszczenie: pełne, z przyciskiem „Kopiuj”;
  - Podgląd: dokument wyrenderowany (PDF, DOCX, obraz) albo drzewo plików repozytorium;
  - Fragmenty: lista fragmentów z wyszukiwaniem i miejscem w dokumencie;
  - Graf: encje i fakty z TentaGrafu;
  - Historia: wersje pliku, synchronizacje, ponowne przetworzenia;
  - Użycie: odpowiedzi Chatu i zadania, które go cytują.
- Dodawanie: upuszczenie plików w dowolne miejsce tabeli albo „Dodaj” z menu (Pliki, Folder,
  Repozytorium, Strona WWW, Specyfikacja API, Z Notatek, Nagranie). Nowe wiersze pojawiają się
  od razu ze stanem „Czeka”, postęp jest w wierszu.
- Zaznaczenie wielu wierszy: pasek akcji zbiorczych (Przetwórz ponownie, Etykiety, Poufne,
  Wyklucz z Chatu, Usuń z „Cofnij”).
- Filtry: typ, stan, etykieta, dodał; wyszukiwanie po nazwie przy każdym znaku; sortowanie po
  każdej kolumnie; tabela wirtualizowana (tysiące wierszy).
- Stopka: „412 elementów · 398 gotowych · 9 w toku · 3 błędy · 2,1 GB”.
- Wyszukiwanie w treści i graf wiedzy są w Chacie i w palecie („Szukaj w danych”), nie w tabeli.

## 5. Zadania i procedury

- Każde zadanie jest **instancją procedury** z biblioteki organizacji. Typ zadania wybiera procedurę
  (ustawienie projektu, z wersją). Status i kolumna tablicy są rzutem bieżącego kroku na kategorię
  (Do zrobienia, W toku, Weryfikacja, Gotowe). Przeciągnięcie karty kończy krok i wybiera przepływ.
  Gdy z miejsca docelowego prowadzi kilka przepływów, karta pyta, którym iść.
- Procedura prosta (Do zrobienia, W toku, Gotowe) jest dostępna dla projektów bez wytwarzania.
- Biblioteka procedur (pliki BPMN w `mockups/projekty-cykl-20261203/procesy/`):

| Procedura | Dla | Terminy |
|---|---|---|
| Rozwój funkcji | funkcjonalność, techniczne | fazy SSDLC z bramkami; termin z planu sprintu |
| Obsługa błędu | błąd produktu | wewnętrzny termin według wagi (eskalacja do PM), backport po liniach |
| Zgłoszenie klienta pod SLA | zgłoszenie klienta | reakcja, obejście, rozwiązanie z umowy; ostrzeżenie przy 75%, przekroczenie z eskalacją u nas i u klienta; pauza „czeka na klienta” |
| Podatność (PSIRT, CRA) | podatność, sprawa PSIRT | potwierdzenie przyjęcia, termin naprawy według CVSS i umów, art. 14: 24 h, 72 h, 14 dni |
| Poważny incydent (CRA) | incydent | art. 14: 24 h, 72 h, 1 miesiąc |
| Wydanie | wydanie | bramki wydania, zatwierdzenie z rozdziałem obowiązków |

- Procedury obowiązkowe (Podatność, Poważny incydent) zmienia tylko właściciel procesów
  organizacji. Projekt może mieć własną kopię pozostałych.
- Dostęp do instancji i jej kroków wynika z uprawnień w projekcie i poufności zadania.
- Krok przydziela się do **funkcji** w projekcie, a osobę wybiera reguła (główny dev modułu,
  najmniej obciążony, zastępca przy nieobecności). W silniku to luka do zbudowania (sekcja 19).
- Karta zadania pokazuje **pasek procedury**: kroki przebyte, bieżący z osobą i terminem, następne.
  Pełny diagram z podświetlonym krokiem otwiera się jednym klikiem.
- Waga (krytyczny, istotny, mało istotny) opisuje skutek błędu. Priorytet (P1-P4) jest
  w zgłoszeniu klienta i wynika z macierzy umowy (wpływ × pilność). Błąd produktu dziedziczy
  najwyższy priorytet powiązanych zgłoszeń.

## 6. Zegar terminów

Jedna usługa platformy, używana przez SLA zgłoszeń, terminy naprawy podatności, terminy CRA,
obowiązki i timery procedur.

- Zegar ma **cele** (np. reakcja, obejście, rozwiązanie; wczesne ostrzeżenie, zgłoszenie, raport
  końcowy), a każdy cel ma termin, próg ostrzeżenia i stan (w toku, dotrzymany, przekroczony,
  nie dotyczy).
- **Kalendarz** wybiera się w chwili liczenia: najpierw umowy, potem projektu, potem organizacji.
  Kalendarz ma godziny, strefę, święta kraju i dni wolne. Terminy CRA liczone są zawsze w czasie
  ciągłym.
- **Pauza** ma powód z listy dozwolonej umową i stronę (klient, dostawca, zewnętrzna). Pauza
  strony dostawcy nie zatrzymuje zegara SLA.
- Zmiana priorytetu lub umowy przelicza terminy. Historia zostaje i trafia do raportu SLA.
- Timer procedury czyta termin z zegara i jest przezbrajany wiadomością „termin przeliczony”.

## 7. Klienci, umowy i SLA

### 7.1 Model (decyzje właściciela 2026-12-03)

- **Klient to firma z Kontaktów.** Kontakty przechodzą z addonu WASM do core jako aplikacja
  natywna, bo core (Projekty, powiadomienia CRA) nie może zależeć od addonu, który da się wyłączyć.
  Firma ma nazwę, NIP, kraj i strefę czasową. Osoby kontaktowe to osoby z Kontaktów. Projekty
  przechowują tylko identyfikatory (`company:`, `person:`), a nazwy pobierają z rejestru zasobów.
  „Klient” nie jest osobnym bytem: to firma z aktywną umową.
- **Umowa jest jednym bytem w core** (usługa Umów) z częściami:
  - handlowa: zamawiający, użytkownik końcowy, przedmiot, wartość, okres, odnowienie, harmonogram
    fakturowania, szansa źródłowa, oferta bazowa; edytuje Sprzedaż;
  - serwisowa: produkty z liniami, plan SLA, kalendarz wsparcia, okres wsparcia produktu,
    zobowiązania (np. poprawka krytycznej podatności w 72 h), kredyty, dozwolone pauzy, eskalacje po
    obu stronach, kontakty umowy (osoby z Kontaktów z rolą umowną: techniczny, eskalacyjny,
    bezpieczeństwa); edytują Projekty;
  - wdrożeniowa (opcjonalna): kamienie odbioru i go-live; edytują Projekty.
  Druga aplikacja widzi część cudzą w trybie odczytu z „Edytuj w …”. Aneksy to kolejne wersje z datą
  obowiązywania. Działa także w organizacji bez Sprzedaży albo bez modułów wytwórczych.
- **Plan SLA** jest częścią umowy, tworzony z szablonów organizacji („Premium 24/7”, „Standard 8x5”).
  Dla każdego P1-P4: cele reakcji, obejścia i rozwiązania, godziny wsparcia, progi ostrzeżenia
  i eskalacji, dozwolone powody pauzy; do tego cel umowny i kredyt. Słowo „SLA” w produkcie znaczy
  tylko to: dotychczasowe „Polityki SLA” w Flow Builderze zmieniają nazwę na **„Polityki limitów”**
  (decyzja właściciela), razem z `docs/SLA_POLITYKI_ADMIN.md`.
- **Zgłoszenie klienta** żyje w podprojekcie Utrzymanie, ma umowę, priorytet, zgłaszającego (osoba
  z Kontaktów albo e-mail) i zegar. Gdy przyczyną jest błąd produktu, łączy się z zadaniem w projekcie
  produktu relacją „rozwiązywane przez”; jeden błąd może rozwiązywać zgłoszenia kilku klientów.
- **Instalacja**: firma końcowa × produkt × wydanie × środowisko, z historią wdrożeń (moduł Wydania).
  Z niej wynika, kogo dotyczy podatność, które zgłoszenia zamyka wydanie i komu wysłać advisory.
- **Kalendarz pracy** (godziny, święta, strefa) to jeden słownik core dla zegara, struktury
  organizacyjnej i umów. Nie mylić z aplikacją Kalendarz (spotkania).

### 7.2 Widoki

- **SLA (pulpit)**: zgłoszenia wszystkich klientów pogrupowane w stany:
  - zagrożone (najbliższy termin u góry),
  - przekroczone,
  - w pauzie (z powodem i stroną),
  - w terminie.
  Do tego filtr klienta, produktu i priorytetu.
- **Zgłoszenie klienta**: trzy zegary obok siebie, oś zdarzeń z pauzami, powiązany błąd produktu
  z jego krokiem procedury i wydaniem, w którym będzie poprawka.
- **Umowa**: macierz planu SLA, kalendarz wsparcia z podglądem przeliczenia terminu, eskalacje,
  instalacje, okres wsparcia, kontakty.
- **Raport SLA dla klienta** (za miesiąc lub kwartał):
  - zgłoszenia z celami i wynikami,
  - pauzy z uzasadnieniem,
  - wykluczenia,
  - wynik wobec celu umownego,
  - naliczony kredyt.
  Szkic przygotowuje model, a PM zatwierdza; kopiowanie jako tekst, Markdown lub PDF.

### 7.3 Klient nie ma dostępu do TentaFlow (decyzja właściciela 2026-12-03)

Klient nie loguje się do TentaFlow. Powód: bezpieczeństwo i separacja - dane wewnętrzne (zadania,
sprawy PSIRT, kod, dane projektu) nie mogą być w tej samej aplikacji co konta zewnętrzne.

- Zgłoszenia od klienta przychodzą e-mailem, telefonem albo z monitoringu; rejestruje je
  Koordynator zgłoszeń (e-mail na adres serwisowy może tworzyć szkic zgłoszenia do kwalifikacji).
- Do klienta wychodzą: odpowiedzi i powiadomienia e-mailem z kontaktów umowy, raport SLA (PDF),
  advisory bezpieczeństwa (CSAF publikowane na stronie producenta i e-mail do kontaktu
  bezpieczeństwa), changelog i SBOM jego wersji jako pliki.
- To spełnia obowiązek informowania użytkowników z CRA (art. 14 ust. 8 i Załącznik I część II)
  bez kont klienta: kanałem jest publiczne advisory i e-mail do kontaktu bezpieczeństwa.
- Na przyszłość: osobny **panel klienta** jako odrębna aplikacja, wdrażana oddzielnie
  i zintegrowana z TentaFlow wąskim, jawnym API (zgłoszenia klienta, komentarze, akceptacje
  obejścia i odbioru, raport SLA, advisory i pliki jego wersji). Panel nie ma dostępu do niczego
  poza tym API. Projekt modelu danych zostawia na to miejsce: zgłoszenie ma kanał przyjęcia
  (`email`, `telefon`, `monitoring`, `panel`), a komentarz flagę „widoczny dla klienta”.

## 8. Git: GitHub i GitLab

- Wspólny model: repozytorium, gałąź, commit, żądanie scalenia (PR albo MR), przebieg CI
  (Actions albo pipeline), status zwrotny. W interfejsie zawsze nazwy dostawcy.
- Powiązanie z zadaniem: klucz w nazwie gałęzi (`NA-231-...`), w tytule PR/MR i w commicie.
  Automat jest główną drogą, ręczne podpięcie zapasową.
- **GitHub**: GitHub App z jednym adresem webhooków dla wszystkich instalacji (routing po
  repozytorium) i statusem zwrotnym przez check runs. Konta użytkowników łączy „Połącz konto”.
- **GitLab**: webhook na projekt albo na grupę (zależnie od planu licencji), status zwrotny przez
  commit status, konta łączone przez domenę lub OIDC.
- **Niezależność od dostawcy git (decyzja właściciela 2026-12-03)**: SBOM, skany podatności,
  sekretów i SAST robimy własnymi narzędziami (sekcja 11), nie funkcjami bezpieczeństwa GitHub
  ani GitLab. Od dostawcy bierzemy tylko kod, zdarzenia (webhooki) i stan PR/MR oraz CI. Dzięki temu
  działa to tak samo na GitLab Premium, GitHub i każdym innym repozytorium git, a zmiana dostawcy
  albo planu licencji nie zmienia dowodów zgodności.
- Po przerwie łączności system uzgadnia stan przez odpytanie API (zdarzenia mogły zginąć).
- Issues: bez synchronizacji dwukierunkowej w pierwszym wydaniu.
- Zdarzenia git są wiadomościami do procedur (PR/MR otwarty, scalony, przebieg CI zakończony,
  tag wydania), korelowanymi po kluczu zadania.
- Przy zadaniu (zakładka Kod) widać gałąź, PR/MR ze stanem review i checków, commity i środowisko
  podglądu, a przy wydaniu zawartość z git kontra plan.

## 9. Wydania, linie wsparcia, instalacje

- **Linia wsparcia** ma datę końca wsparcia (miesiąc i rok, podawane klientowi przy zakupie)
  z uzasadnieniem. CRA: co najmniej 5 lat, chyba że oczekiwany czas używania jest krótszy. Według
  wytycznych Komisji C/2026/6013 5 lat to zabezpieczenie, a nie wartość domyślna, i każda istotnie
  zmieniona wersja deklaruje własny okres. Starszej linii można nie łatać, jeśli przejście na nowszą
  jest bezpłatne (linia 2.3 kończy się, klient przechodzi bezpłatnie na 2.4). Wydane aktualizacje
  bezpieczeństwa zostają dostępne co najmniej 10 lat od wydania albo do końca wsparcia, zależnie od
  tego, co dłuższe.
- **Wydanie** jest jednym bytem z typem (funkcjonalne, łatkowe, bezpieczeństwa) i linią. Ma
  kandydatów (rc), bramki, changelog, SBOM, podpis i provenance oraz listę instalacji.
- Poprawka obejmująca kilka linii ma **backporty**: macierz zadanie × linia × stan (do zrobienia,
  w toku, scalone, wydane).
- Bramki wydania (procedura Wydanie):
  - testy regresji,
  - bezpieczeństwo (brak High/Critical bez wyjątku, SBOM gotowy i podpisany, provenance),
  - changelog zatwierdzony,
  - dokumentacja,
  - zatwierdzenie Release Managera innego niż autor kandydata.
- Changelog w trzech wariantach (użytkownik, administrator, wewnętrzny) i dwóch językach. Każde
  zdanie ma odnośnik do zadań, a zdania niepewne są oznaczone.

## 10. Testy

Obecny moduł Testy zostaje (przypadki, zestawy, przebiegi, generowanie przez agenta, środowiska,
harmonogramy, raporty) i dostaje:
- **rundę testów wydania**: plan dla kandydata, przypadki z wynikami, retesty po poprawkach,
  kryteria wyjścia;
- śledzenie wymaganie → przypadek → wynik dla wersji (dowód do dokumentacji CRA);
- kolejkę „Do weryfikacji”: zgłoszenia automatów i agenta eksploratora z deduplikacją.

## 11. Bezpieczeństwo

- **Znaleziska** z narzędzi uruchamianych w kontenerach albo w CI (SAST, skan sekretów, SCA, DAST),
  z alertów dostawcy git, z pentestów i ze zgłoszeń. Deduplikacja po odcisku.
- Każde znalezisko ma:
  - ważność (CVSS), EPSS, informację o KEV,
  - komponent,
  - linie i wydania dotknięte,
  - termin naprawy (polityka według ważności; wiąże najkrótszy termin z polityki i umów klientów),
  - stan.
- **VEX**: agent proponuje status i uzasadnienie (`not_affected` z justyfikacją, `affected`,
  `fixed`, `under_investigation`) z dowodem z repozytorium. Zatwierdza człowiek z funkcją Security.
- **SBOM** każdego wydania, podpisany. Do tego porównanie z poprzednim wydaniem (dodane, usunięte,
  zmienione komponenty), licencje i codzienne sprawdzanie wydań wspieranych wobec nowych podatności
  (sekcja 11.2).
  - Formaty według BSI TR-03183-2 v2.1 i CISA 2026 Minimum Elements: CycloneDX 1.6 lub nowszy
    (domyślnie 1.6, 1.7 do wyboru) i SPDX 3.0.1.
  - Każdy komponent ma skrót SHA-512 i licencję jako identyfikator SPDX; SBOM zapisuje narzędzie
    i kontekst generowania.
  - SBOM nie zawiera informacji o podatnościach. Te są w osobnym dokumencie VEX (CycloneDX VEX albo
    CSAF VEX).
  - Eksport SBOM i VEX dla klienta i organu nadzoru.
  - SBOM generujemy sami, niezależnie od dostawcy git: narzędzia open source (np. syft albo
    cdxgen do SBOM, trivy albo grype i osv-scanner do podatności, gitleaks do sekretów, semgrep do
    SAST) w kontenerach TentaFlow albo w CI klienta z wysłaniem wyniku do TentaFlow. Wersje narzędzi
    przypięte i zapisane w SBOM jako narzędzie generujące. Źródłem jest kod z repozytorium i gotowy
    artefakt (obraz, paczka instalacyjna), bo SBOM ma opisywać to, co dostaje klient.
- **Wyjątki**: akceptacja ryzyka z terminem wygaśnięcia, środkami kompensującymi i zatwierdzającym
  innym niż wnioskodawca.
- **PSIRT na poziomie organizacji**:
  - sprawa może dotyczyć kilku produktów, a zadania naprawcze żyją w ich projektach;
  - sprawa jest poufna na warstwie danych;
  - agenci w sprawie używają tylko modelu lokalnego.
- **CRA art. 14** stosuje się od 11.09.2026, także do produktów wprowadzonych wcześniej. Zdarzeń
  sprzed tej daty nie zgłasza się wstecz.
  - Podatność aktywnie wykorzystywana: wczesne ostrzeżenie do 24 h, zgłoszenie do 72 h, raport
    końcowy do 14 dni od udostępnienia środka naprawczego lub zaradczego.
  - Poważny incydent: 24 h, 72 h, raport końcowy do 1 miesiąca od zgłoszenia 72-godzinnego.
  - Informowanie użytkowników, w miarę możliwości w formacie maszynowym.
  - Zegar startuje od chwili „powzięcia wiedzy”, czyli rozsądnej pewności po wstępnej ocenie
    (wytyczne Komisji C/2026/6013). Sprawa zapisuje tę chwilę i jej uzasadnienie.
  - Podatności w komponencie, której w produkcie nie da się wykorzystać, nie trzeba zgłaszać. Jako
    dowód zostaje VEX `not_affected` z uzasadnieniem.
- **Platforma ENISA (SRP)** nie ma API, wymaga EU Login z MFA i działa po angielsku.
  - System przygotowuje treść pól po angielsku: CVE/EUVD ID, ważność i wpływ, informacje
    o atakującym, środki dla użytkowników, państwa członkowskie.
  - System liczy terminy i pilnuje potwierdzeń.
  - Wysyła człowiek z funkcją Security, który jest przedstawicielem producenta w SRP, i wpisuje numer
    potwierdzenia.
  - Ustawienia organizacji trzymają listę przedstawicieli SRP i koordynatora CSIRT.
- **CVD**: polityka ujawniania, `security.txt`, adres zgłoszeń, potwierdzenie przyjęcia zgłaszającemu
  (praktyka: 2 dni robocze), embargo, advisory CSAF publikowane po poprawce, zgłoszenie do opiekuna
  komponentu zewnętrznego.
- **Pentesty**: zlecenie z zakresem i oknem, konta czasowe, plan według WSTG/ASVS, import raportu
  jako znaleziska, retest.

### 11.1 Narzędzia bezpieczeństwa jako usługi TentaFlow (decyzja właściciela 2026-12-03)

Narzędzia instaluje się tak samo jak silniki LLM: z katalogu usług (Serwisy → kategoria
**Bezpieczeństwo**), jednym kreatorem, jako kontener Docker albo paczka natywna, na wybranym węźle
mesh. Nikt nie instaluje ich ręcznie na serwerze.

| Usługa (id) | Narzędzia | Docker | Natywnie | Uwagi |
|---|---|---|---|---|
| Generator SBOM (`sbom-generator`) | syft (domyślnie), cdxgen (wybór), cosign do podpisu | tak | syft i cosign: linux, macOS, Windows | cdxgen potrzebuje Node i JDK, więc jest tylko w kontenerze |
| Skaner podatności (`vuln-scanner`) | trivy, grype, osv-scanner | tak | linux, macOS, Windows | bazy podatności aktualizowane według harmonogramu albo z lustra wewnętrznego (instalacje bez internetu); zawiera monitor SBOM, czyli codzienne dopasowanie wydanych SBOM-ów do baz (sekcja 11.2) |
| Skaner sekretów (`secret-scanner`) | gitleaks | tak | linux, macOS, Windows | skan każdego push i pełnej historii na żądanie |
| Analiza kodu (`sast-scanner`) | opengrep (silnik LGPL-2.1) albo semgrep CE z przypiętymi zestawami reguł | tak | linux, macOS | **Licencje reguł trzeba ocenić osobno.** Rejestr Semgrep ma Semgrep Rules License, a `opengrep-rules` ma LGPL-2.1 **z Commons Clause** (zakaz sprzedaży, także jako płatnej usługi). Domyślnie: własny zestaw reguł organizacji. Zestawy zewnętrzne są wybierane w kreatorze z widoczną licencją i uwagą „do użytku wewnętrznego, nie do odsprzedaży”, do potwierdzenia przez dział prawny |
| Skaner aplikacji (`dast-scanner`) | OWASP ZAP | tak | nie (Java), opcja „zewnętrzny” | uruchamiany na środowisko testowe wydania, nigdy na produkcję klienta bez zgody |

Zasady:
- Każde narzędzie ma **przypiętą wersję i sumę SHA-256** w jednym pliku wersji platformy
  (`scripts/versions.env`), jak biblioteki natywne. Wariant natywny pobiera oficjalne wydanie
  i sprawdza sumę przed instalacją; brak lub niezgodność sumy przerywa instalację. Wersja narzędzia
  trafia do SBOM i do wyniku skanu jako dowód.
- Narzędzia są programami wiersza poleceń, więc usługa ma cienką warstwę wykonawczą (jak
  `test-runner`): przyjmuje zadanie skanu (repozytorium i commit albo artefakt), uruchamia narzędzie
  w ograniczonym procesie (limity CPU, pamięci, czasu, sieć tylko do repozytorium i bazy
  podatności), zwraca wynik w formacie znormalizowanym (SARIF, CycloneDX, SPDX) i usuwa kopię kodu.
- Katalog usług potrzebuje dwóch rzeczy, których dziś nie ma:
  1. **binarka z wydania** - pobranie gotowej binarki z oficjalnego wydania z przypiętą sumą, bez
     kompilowania (`build.sh` dziś buduje ze źródeł);
  2. **wykonawca narzędzi** - wspólna warstwa wykonawcza dla usług CLI.
  Obie trzeba dodać do schematu manifestów `tentaflow-containers/_schema`.
- Moduł Bezpieczeństwo w ustawieniach projektu pokazuje **wymagane usługi** ze stanem
  (zainstalowana, na którym węźle, wersja, ostatni skan) i przycisk „Zainstaluj brakujące”. Ten
  przycisk otwiera kreator usług z wybranym wariantem (Docker albo natywny) i węzłem. Projekt nie
  włączy skanów, dopóki usługi nie działają; podpowiedź mówi, czego brakuje.
- Skany idą do dowolnego węzła mesh z działającą usługą (jak zapytania do modeli). Kod nie opuszcza
  organizacji.
- **Tryb CI** jako alternatywa: pipeline klienta uruchamia te same narzędzia w tych samych wersjach
  i wysyła wynik do TentaFlow tokenem projektu. Ekran integracji daje gotowy fragment `.gitlab-ci.yml`
  albo workflow GitHub Actions. Wynik z CI i ze skanu w TentaFlow są nie do odróżnienia w dowodach,
  bo wersje narzędzi są te same.
- Edycja `slim` platformy też może je zainstalować (to narzędzia, nie silniki modeli), więc filtr
  katalogu edycji `slim` przepuszcza kategorię Bezpieczeństwo.

### 11.2 Wyszukiwanie podatności w zależnościach (decyzja właściciela 2026-12-08)

Podstawą jest SBOM, nie ponowny skan kodu. Każde wydanie ma zapisany SBOM, a system porównuje
SBOM-y wszystkich wspieranych wydań z aktualnymi bazami podatności. Nowa podatność w bibliotece
wydanej miesiące temu zostaje wykryta bez dotykania repozytorium.

**Dwa momenty wyszukiwania:**
1. **Przy zmianie kodu** (PR/MR, kandydat wydania): `vuln-scanner` skanuje zależności z repozytorium
   i z gotowego artefaktu. Wynik idzie jako check do PR/MR; High/Critical bez wyjątku blokuje bramkę
   wydania.
2. **Monitor SBOM** (zadanie harmonogramu w `vuln-scanner`, domyślnie raz na dobę oraz po każdej
   aktualizacji baz): bierze zapisane SBOM-y wszystkich linii wsparcia i dopasowuje je do baz
   (grype albo trivy w trybie SBOM, bez dostępu do kodu). Nowe trafienie tworzy znalezisko
   z liniami, wydaniami i instalacjami dotkniętymi oraz terminem z polityki albo umowy SLA.

**Źródła danych o podatnościach:**

| Źródło | Co daje |
|---|---|
| OSV.dev | baza zbiorcza ekosystemów: RustSec (crates), npm, PyPI, Go, Maven, NuGet; główne źródło dla kodu Rust |
| GitHub Advisory Database (GHSA) | publiczna baza porad; używana jako dane, bez funkcji bezpieczeństwa GitHub |
| NVD (CVE) | biblioteki C/C++ i systemowe, dopasowanie po CPE |
| EUVD (ENISA) | identyfikator europejski, potrzebny w zgłoszeniach CRA |
| bazy dystrybucji (Debian, Alpine, RHEL i inne) | pakiety systemowe w obrazach kontenerów (trivy) |
| CISA KEV | czy podatność jest aktywnie wykorzystywana; trafienie w KEV proponuje start procedury PSIRT/CRA |
| EPSS | prawdopodobieństwo wykorzystania, do kolejności pracy |

Bazy aktualizują się według harmonogramu, a instalacje bez internetu pobierają je z lustra
wewnętrznego. Data i wersja bazy użytej do dopasowania są zapisane przy wyniku jako dowód.

**Komponenty spoza menedżerów pakietów.** Skanery widzą tylko to, co jest w manifestach
(`Cargo.lock`, `package-lock.json` i podobne) i w pakietach systemowych. Biblioteki C/C++ kompilowane
ze źródeł, biblioteki natywne z `scripts/versions.env`, kod skopiowany do repozytorium (vendoring)
i binarki zewnętrzne trzeba dopisać do SBOM jako komponenty z identyfikatorem purl albo CPE, wersją
i skrótem. Źródła tych wpisów:
- `scripts/versions.env` (automatycznie, każda przypięta zależność natywna jest komponentem);
- plik komponentów ręcznych w repozytorium produktu, przeglądany w review.
Bez tego podatności tych bibliotek nie zostaną znalezione. Bramka wydania sprawdza, czy każda
zależność z `versions.env` ma wpis w SBOM.

**Ocena znaleziska:**
1. Deduplikacja po odcisku: ta sama podatność z kilku narzędzi i kilku linii to jedno znalezisko
   z listą dotkniętych wydań.
2. Ocena, czy dotyczy produktu: agent sprawdza w repozytorium, czy podatny kod jest używany
   (wywołania, włączone funkcje, konfiguracja), i proponuje status VEX z dowodem. Zatwierdza
   człowiek z funkcją Security. `not_affected` z uzasadnieniem zamyka sprawę i jest dowodem dla CRA.
3. Dotyczy: zadanie naprawcze w projekcie produktu z terminem, przy kilku liniach backporty;
   wydanie łatki zamyka znalezisko statusem `fixed`.
4. KEV albo informacja o wykorzystaniu: procedura PSIRT/CRA z zegarem art. 14.

**Informacje spoza baz.** Ostrzeżenia od dostawców bibliotek komercyjnych, list mailowych
i zgłoszenia badaczy trafiają przez skrzynkę PSIRT (adres z `security.txt`) jako zgłoszenie
i są rejestrowane jako znalezisko ręcznie albo przez agenta z linkiem do źródła.

**Niezależność od dostawcy git.** Dostawca git nie jest źródłem alertów o zależnościach (sekcja 8),
więc kompletność SBOM decyduje o tym, co zostanie znalezione.

## 12. Zgodność CRA i SSDLC

**Zakres czasowy (art. 69 CRA).** Obowiązki zgłoszeń z art. 14 dotyczą wszystkich produktów, także
wprowadzonych przed 11.12.2027, i działają od 11.09.2026. Wymagania zasadnicze (Załącznik I),
ocena zgodności, dokumentacja techniczna i art. 13 dotyczą produktów wprowadzonych do obrotu od
11.12.2027, a wcześniejszych tylko po istotnej modyfikacji. Moduł pokazuje to przy każdym wydaniu
(„podlega: art. 14” albo „podlega: pełne wymagania CRA”). Blokady w interfejsie, które wynikają
z polityki organizacji albo z umów (np. przechowywanie dowodów), są opisane jako polityka lub
zobowiązanie umowne, a nie jako przepis.

Moduł na poziomie produktu, zasilany danymi z pozostałych modułów:
- **Profil CRA**:
  - kategoria (domyślna, ważna klasy I/II, krytyczna według rozporządzenia wykonawczego
    (UE) 2025/2392) z uzasadnieniem,
  - procedura oceny zgodności: dla kategorii domyślnej moduł A; dla klasy I moduł A tylko przy
    pełnym zastosowaniu norm zharmonizowanych; dla klasy II B+C albo H,
  - stan norm: dziś żadna norma zharmonizowana do CRA nie jest opublikowana w Dz.U.; EN 40000-1-1
    i 1-2 opublikowano 18.11.2026, a EN 40000-1-3 (obsługa podatności) jest w głosowaniu,
  - zakres: wersja instalowana u klienta podlega CRA, a usługa SaaS NIS2,
  - okres wsparcia z uzasadnieniem,
  - punkt kontaktowy,
  - koordynator CSIRT,
  - polityka CVD.
- **Załącznik I** jako macierz: wymaganie zasadnicze → kontrola lub środek → dowód (test, przegląd,
  konfiguracja, dokument) → stan dla każdego wydania. Braki są widoczne jako zadania.
- **Fazy SSDLC** każdej wersji z kryteriami wyjścia:
  1. wymagania (wymagania bezpieczeństwa, ASVS),
  2. projekt (model zagrożeń przy wpływie high),
  3. implementacja (review, SAST, sekrety, SCA),
  4. weryfikacja (DAST, testy uprawnień, pentest),
  5. wydanie (SBOM, podpis, provenance, konfiguracja domyślna, brak znanych podatności
     wykorzystywalnych),
  6. utrzymanie (monitoring, PSIRT).
  - Każda praktyka ma mapę na NIST SSDF 1.1 (PO, PS, PW, RV; wersja 1.2 jest dopiero szkicem),
    OWASP SAMM 2 i IEC 62443-4-1 (8 praktyk).
  - Provenance według SLSA Build: cel L2. Attestations w GitHub dają L2, a izolowany reusable
    workflow L3.
  - Samoocena SAMM jest wynikiem w systemie.
  - Ramy SSDLC nie dają domniemania zgodności z CRA; służą jako źródło dowodów.
- **Dokumentacja techniczna** (Załącznik VII) jako sekcje generowane z danych i wersjonowane per
  wydanie, ze stanem kompletności.
- **Deklaracja zgodności UE** i informacje dla użytkownika (Załącznik II).
- **Istotna modyfikacja**: zmiana oznaczona jako istotna uruchamia ponowną ocenę.
- Dowody i dokumentacja są przechowywane co najmniej 10 lat lub przez okres wsparcia, a projekt
  z dowodami nie może być usunięty (blokada z podpowiedzią).

### 12.1 Procedury oceny zgodności (Załącznik VIII CRA)

| Procedura | Kto ocenia | Co robi producent | Kiedy |
|---|---|---|---|
| **Moduł A** - wewnętrzna kontrola | sam producent, bez jednostki notyfikowanej | ocena ryzyka, dokumentacja techniczna, sprawdzenie wymagań Załącznika I (produkt i proces obsługi podatności), deklaracja zgodności UE, oznakowanie CE (dla oprogramowania na deklaracji albo stronie produktu) | produkt domyślny; klasa I tylko przy pełnym zastosowaniu norm zharmonizowanych |
| **Moduł B + C** - badanie typu UE i zgodność z typem | jednostka notyfikowana bada typ produktu i wydaje certyfikat; producent pilnuje, żeby każda wersja odpowiadała typowi | jak w A, plus udostępnienie produktu i dokumentacji do badania | klasa I bez norm zharmonizowanych, klasa II |
| **Moduł H** - pełne zapewnienie jakości | jednostka notyfikowana zatwierdza i nadzoruje cały system jakości producenta (projektowanie, wytwarzanie, obsługa podatności) | system jakości z audytami | klasa I bez norm, klasa II (zamiast B + C) |
| Europejski certyfikat cyberbezpieczeństwa | jednostka certyfikująca w schemacie UE | certyfikacja | produkty krytyczne; dobrowolnie inne |

### 12.2 Produkty organizacji i wstępna klasyfikacja

Ocena robocza, do potwierdzenia przez osobę odpowiedzialną za zgodność (to nie jest porada prawna).
O kategorii decyduje **podstawowa funkcja** produktu (opisy kategorii w rozporządzeniu wykonawczym
(UE) 2025/2392). Funkcja poboczna z listy nie przenosi całego produktu do klasy.

| Produkt | Co robi | Kategoria (wstępnie) | Procedura | Do udokumentowania w ocenie |
|---|---|---|---|---|
| **Solutio (NextApp)** | DCIM, zarządzanie nieruchomościami, BMS: monitorowanie i sterowanie urządzeniami przez Modbus, BACnet i SNMP; bez własnego sprzętu | domyślna | moduł A | dlaczego odczyt urządzeń przez SNMP nie czyni z produktu „systemu zarządzania siecią” (klasa I) - podstawową funkcją jest zarządzanie infrastrukturą obiektu, nie siecią; ryzyko sterowania urządzeniami (BMS) jako główny temat oceny ryzyka i IEC 62443-4-1 dla klientów z infrastruktury krytycznej |
| **TentaFlow** | platforma AI: przepływy, modele, agenci, mesh węzłów, zarządzanie kontenerami i usługami; instalowana u klienta | domyślna, ale wymaga starannej oceny | moduł A (jeśli domyślna) | dlaczego nie jest to: system zarządzania tożsamością (klasa I) - użytkownicy i role są funkcją pomocniczą; VPN (klasa I) - mesh łączy własne węzły platformy, nie jest ogólnym tunelem dla ruchu użytkownika; hypervisor ani środowisko uruchomieniowe kontenerów (klasa II) - TentaFlow steruje zewnętrznym Dockerem i zewnętrznymi hypervisorami, sam ich nie implementuje. Wersja SaaS (jeśli powstanie) podlega NIS2, nie CRA. Osobno: AI Act. |

Wniosek dla modułu: profil CRA każdego produktu ma pole kategorii z uzasadnieniem i listą pytań
z tabeli powyżej, datę przeglądu i osobę zatwierdzającą. Zmiana podstawowej funkcji albo istotna
modyfikacja uruchamia ponowną ocenę.

## 13. Roadmapa

- **Roadmapa produktu**:
  - tematy i inicjatywy w kolumnach Teraz, Następnie, Później albo na osi kwartałów;
  - wersje jako kamienie milowe;
  - pasy linii wsparcia z datą końca;
  - **zobowiązania wobec klientów** (klient × inicjatywa × obiecany termin) jako znaczniki, z widokiem
    „co obiecaliśmy którym klientom”;
  - prośby klientów jako źródło pozycji.
- **Harmonogram wdrożenia** (projekt albo podprojekt z szablonu Realizacja):
  - etapy i kamienie milowe z datami,
  - plan bazowy i aneksy z porównaniem,
  - przesunięcia z przyczyną i propozycją przeplanowania następników,
  - ścieżka krytyczna,
  - zależność od wydania produktu („wymaga NextApp 2.5”).

## 14. Widoki ról („Moja praca”)

Jeden ekran, układ zależny od funkcji osoby (przełącznik, gdy osoba ma kilka). Na górze „Na dziś”:
najwyżej 5 pozycji z terminem.

| Funkcja | Zawartość |
|---|---|
| Developer | moje zadania według kroku, review na mnie, moje PR/MR z czerwonymi checkami, błędy wracające z testów, środowiska podglądu |
| Tester | kolejka testów i retestów z rundą, rundy wydań w toku, środowiska z kontami, „Do weryfikacji” od automatów |
| PM | zgłoszenia klientów zagrożone SLA, stan wydań i bramek, roadmapa kontra realizacja, zobowiązania, obciążenie zespołu, ryzyka |
| Security / PSO | sprawy PSIRT z zegarem CRA, znaleziska do triage, propozycje VEX, wyjątki wygasające, obowiązki |
| Release Manager | wydania z bramkami, backporty, changelogi do zatwierdzenia, instalacje do aktualizacji |
| Koordynator zgłoszeń | nowe zgłoszenia do kwalifikacji, zegary reakcji, pauzy czekające na klienta |

## 15. Agenci

Agenci są członkami projektu z funkcją (testujący, security, review, programista drobnych poprawek,
eksplorator). Wykonują kroki procedur typu agent. Zawsze są rozpoznawalni po kolorze morskim, ikonie
i modelu w podpisie. Decyzje końcowe (VEX, waga, akceptacja wyjątku, zatwierdzenie wydania) należą
do człowieka. W zadaniach i sprawach poufnych agent może użyć tylko modelu lokalnego; brama AI to
egzekwuje, a publikacja procedury z krokiem agenta na modelu zewnętrznym w procedurze poufnej jest
odrzucana.

## 16. Uprawnienia i poufność

Model ma trzy warstwy (propozycja 2026-12-05):

1. **Kto widzi projekt (dostęp).** Projekt udostępnia się osobom, grupom i **działom** ze struktury
   organizacyjnej, każdemu z poziomem **Odczyt**, **Współpraca** albo **Zarządzanie**. Dział daje
   dostęp wszystkim swoim osobom, także nowym; można zaznaczyć „z jednostkami podrzędnymi”. To jest
   jedyny wymagany element w projekcie z szablonu Dokumenty i chat.
2. **Kto co robi (funkcje).** PM, opiekun handlowy, handlowiec, dział realizujący, developer,
   tester, security, release manager, devops, designer, koordynator zgłoszeń, obserwator. Funkcje
   to role systemowe z katalogu ról. Funkcja daje uprawnienia do modułów według **macierzy
   z szablonu** (obszar × poziom), na przykład:
   - w szablonie Handlowy handlowiec edytuje Szanse, Oferty i Aktywności, realizacja je czyta;
   - marżę i kalkulację widzą tylko funkcje z dostępem do finansów;
   - PM zarządza wszystkim.
   Projekt może macierz zmienić. Serwer egzekwuje macierz, a interfejs przygasza niedostępne akcje
   z podpowiedzią.
3. **Wymagane role** zależą od szablonu (tabela w 2.2). Kreator nie przepuszcza bez nich; w szablonie
   Dokumenty i chat wystarczy właściciel i lista udostępnienia.

Zasady wspólne:
- Uprawnienia efektywne to suma: poziom dostępu z udostępnienia plus uprawnienia funkcji. Ekran
  członków pokazuje je jako chipy obszar R/W/A i odpowiada na pytanie „dlaczego ta osoba to widzi”.
- Podprojekt domyślnie dziedziczy dostęp i funkcje z rodzica, z możliwością zawężenia albo
  poszerzenia (np. utrzymanie bez handlowców).
- Członkostwo może mieć datę wygaśnięcia (konta czasowe, podwykonawcy).
- Rozdział obowiązków: zatwierdzający wydanie, wyjątek i VEX `not_affected` jest inną osobą niż
  autor.
- Poufne zadania, sprawy i elementy danych są niewidoczne bez dostępu poufnego. Nie widać nawet ich
  liczby; liczniki pokazują „+1 poufne” tylko osobom z dostępem.
- Klient nie ma kont w TentaFlow (sekcja 7.3).

## 17. Powiadomienia

Skrzynka powiadomień należy do **platformy**, nie do Projektów (decyzja właściciela 2026-12-03).
- Piszą do niej wszystkie aplikacje: Projekty, Kontakty, Sprzedaż, Notatki, Serwisy, Flow Builder
  i system.
- Ma jedną pozycję w sidebarze TentaFlow, z licznikiem nieprzeczytanych.
- Każde powiadomienie ma aplikację, obiekt i rodzaj, a przejście otwiera obiekt w jego aplikacji.
- Kanały: w aplikacji i e-mail, ustawiane według aplikacji i rodzaju. Eskalacje SLA i terminy CRA
  idą zawsze e-mailem i nie da się ich wyłączyć.
- Wpis w historii zadania mówi, do kogo i dlaczego poszło powiadomienie.
- Eskalacje idą łańcuchem przełożonych i zastępców ze struktury organizacyjnej, a po stronie klienta
  do kontaktu eskalacyjnego z umowy.

## 18. Istniejące funkcje Projektów

| Funkcja | W nowym układzie |
|---|---|
| Wiedza: źródła, pliki, przeszukiwanie | moduł Dane (tabela) + „Szukaj w danych” w palecie i Chacie |
| Chat projektu z przypisami | moduł Chat; przypis otwiera element danych w panelu kontekstu |
| Testy | moduł Testy (sekcja 10) |
| Dokumentacja | moduł Dokumentacja |
| Połączenia ML Studio | moduł ML Studio, wyłączony domyślnie poza projektem ML |
| Członkowie, Ustawienia | Ustawienia projektu: Podstawowe, Moduły, Członkowie i funkcje, Procedury, Kalendarz, Integracje, Retencja |
| Eksport i import projektu | bez zmian, w Ustawieniach |

## 19. Luki platformy, które nowe założenia odsłaniają

| Luka | Gdzie | Uwagi |
|---|---|---|
| Przydział kroku procedury do funkcji projektu z regułą | silnik procesów | dziś krok ma jednego użytkownika |
| Wiązanie instancji procedury z zadaniem i uprawnieniami projektu | silnik procesów + Projekty | |
| Zegar z pauzą i kalendarzem wybieranym w chwili liczenia | nowa usługa | timery BPMN liczą tylko czas trwania |
| Trwałe powiadomienia i e-mail z eskalacją | platforma | dziś toast i skrzynka Projektów |
| Webhooki GitHub App i GitLab | Tier 2 REST | nowy wyjątek dla wejść z dostawców git, z weryfikacją podpisu |
| Modele lokalne wymuszone dla danych poufnych na każdej ścieżce LLM | brama AI | dotyczy także węzła LLM przepływów |
| Monitor SBOM i lustro baz podatności (OSV, GHSA, NVD, EUVD, KEV, EPSS) | usługa `vuln-scanner` + harmonogram | sekcja 11.2; wersja i data bazy zapisywane przy wyniku |
| Komponenty natywne z `scripts/versions.env` w SBOM | generator SBOM + bramka wydania | potrzebne identyfikatory purl/CPE dla każdej przypiętej biblioteki (sekcja 11.2) |

Szczegółowe luki silnika procesów wynikające z procedur są w `mockups/projekty-cykl-20261203/procesy/README.md`.

## 20. Co ten dokument zmienia w starych planach

| Stara decyzja | Nowa |
|---|---|
| WF §0 pkt 8, §18 pyt. 7: SLA bez polityk per klient | SLA z umowy klienta (sekcja 7) |
| WF §3: workflow jako statusy, wykonanie w Projektach | zadanie jest instancją procedury BPMN (sekcja 5) |
| WF §4.2, SEC §10: osobne zegary SLA i obowiązków | jedna usługa zegara (sekcja 6) |
| SEC §16: PSIRT w fazie F2 | PSIRT i art. 14 pierwsze (sekcja 21) |
| SEC: sprawa PSIRT w bazie projektu | PSIRT organizacji |
| WF i SEC: trzy byty wersji/wydania | jedno Wydanie z linią i backportami (sekcja 9) |
| WF „funkcje projektu” (obszary) | moduły projektu; „funkcja” znaczy rolę |
| obecne Projekty: wiedza jako źródła w grupach | Dane jako tabela elementów (sekcja 4) |
| obecne Projekty: ML Studio zawsze | moduł ML Studio (sekcja 2) |
| WF §14.1: powód nieobecności | nie przechowujemy (zgodnie z planem struktury) |
| mockup d12: typ Bezpieczeństwo 24/48/72 h | termin naprawy według ważności z polityki i umów |
| WF §1a i plan CRM `LIFECYCLE.md`: podprojekty Presales / Realizacja / Utrzymanie odrzucone | jeden projekt z podprojektami Realizacja i Utrzymanie, zakładanymi według procedur organizacji (decyzja właściciela) |
| wersja z 2026-12-03 tego dokumentu: typy projektów (projekt klienta, projekt handlowy) | szablony bez podziału na rodzaje; klient jako pole (decyzja właściciela 2026-12-05) |
| ta wersja założeń, §7.1 pierwotnie: Klient jako byt Projektów | Klient = firma z Kontaktów; Kontakty w core |
| plan CRM 15: etap `realization` i kopiowanie kosztów do tabel realizacyjnych | przekazanie do Projektów, budżet bazowy = zamrożona oferta |
| plany CRM: Activity, Documents, Email jako addony; przełącznik aplikacji; czat w pasku C11 | usługi core; sidebar i paleta; zakładka Asystent w panelu kontekstu |
| plan CRM 01 i 02: struktura i silnik reguł uprawnień | `ORG_STRUCTURE_PLAN.md` (w kodzie) oraz RBAC + ACL zasobów |
| Flow Builder: „Polityki SLA” | „Polityki limitów” |

## 21. Kolejność

1. PSIRT, procedury Podatność i Poważny incydent, CVD, punkt kontaktowy, ręczna wysyłka do ENISA
   (obowiązek prawny od 11.09.2026).
2. Moduły projektu i Dane jako tabela.
3. Zegar, klienci, umowy, plan SLA, zgłoszenia klienta i ich procedura, powiadomienia i e-mail.
4. Zadania jako instancje procedur; tablica i lista z rzutu.
5. Integracja GitHub i GitLab, wydania z liniami, backportami i instalacjami.
6. SBOM, znaleziska, VEX.
7. Zgodność CRA i SSDLC (przed 11.12.2027).
8. Roadmapa ze zobowiązaniami, sprinty, changelog, czas pracy, zasoby, plan z dokumentów.

## 22. Projekty w całości platformy: aplikacje, właściciele bytów, sprzedaż

> Nowsze ustalenia o strukturze organizacyjnej, kwalifikacji szansy, podziale na program i addony oraz o tym,
> kto zatwierdza (ustawiane w zadaniu BPMN), są w `KONCEPCJA_ORGANIZACJA_SPRZEDAZ_PROJEKTY.md`. Przy różnicy
> obowiązuje tamten dokument.

Szczegóły i uzasadnienia: `docs/robocze/projekty-analiza/crm-kontakty-projekty-integracja.md`.
Plany Sprzedaży: `tentaflow-core/addons/crm/plans/`. Gdy plany CRM różnią się od tego dokumentu,
wiąże ten dokument.

### 22.1 Co jest aplikacją, co modułem projektu, co usługą platformy

- **Aplikacja w menu** to miejsce, w którym ktoś spędza dzień pracy, z własnym pierwszym ekranem.
- **Moduł projektu** to część przestrzeni pracy zespołu, włączana w ustawieniach. Może pokazywać
  dane innej aplikacji.
- **Usługa platformy (core)** to coś, czego potrzebuje więcej niż jedna aplikacja.

| Menu (sidebar TentaFlow) | Zawartość | Rodzaj |
|---|---|---|
| Projekty | portfel, Moja praca, moduły projektu; Organizacja: Projekty, Umowy i SLA, SLA, PSIRT, Procedury, Integracje | natywna (core) |
| Sprzedaż | Na dziś, Lejek, Szanse, Leady, Oferty, Akceptacje, Umowy i odnowienia (część handlowa), Prognoza, Pulpity | natywna (nowy pakiet) |
| Kontakty | firmy, osoby, relacje, grupy kapitałowe, listy; karta firmy z sekcjami innych aplikacji | natywna w core (przeniesiona z addonu) |
| Notatki | bez zmian | addon WASM |
| Kalendarz | spotkania (Aktywności typu spotkanie), konektory Outlook i Google | natywna (widok) + konektory WASM |
| Rozliczenia | faktury, koszty, rozksięgowanie na projekty, szanse i umowy | natywna |
| Chat | rozmowa ogólna przez broker narzędzi | platforma |
| Skrzynka | powiadomienia wszystkich aplikacji | platforma (P27) |
| Zarządzanie | Użytkownicy, Struktura organizacyjna (z Katalogiem ról), Uprawnienia, Narzędzia AI, Serwisy | platforma |

Aplikacje Activity, Documents i Email z planów CRM nie powstają. Zastępują je usługi core:
**Aktywności**, **Pliki** (z rendererem PDF) i jedna **usługa e-mail**. Okno przełącznika
aplikacji z mockupu CRM też nie powstaje; jego rolę pełnią sidebar, liczniki i paleta.

### 22.2 Właściciele bytów (jedno źródło prawdy)

| Byt | Właściciel | Inni trzymają |
|---|---|---|
| Firma, osoba kontaktowa | Kontakty (core) | `company:`, `person:` |
| Użytkownik, jednostka organizacyjna | core (konta, struktura) | `user:`, `org_unit:` |
| Rola (katalog); funkcja = rola w danej pracy | core: katalog ról w Strukturze | funkcje Projektów to role systemowe katalogu |
| Szansa, lead, oferta (wersje) | Sprzedaż | `deal:`, `offer:@v` |
| Umowa z planem SLA | core: usługa Umów | `contract:` |
| Zgłoszenie klienta, instalacja, zadanie, wydanie | Projekty | |
| Faktura, koszt | Rozliczenia | rozliczane na `project:`, `deal:`, `contract:` |
| Aktywność, plik, kalendarz pracy, zegar, powiadomienie | core | |

Lejek i prognoza liczą po wszystkich szansach, więc dane handlowe żyją w bazie centralnej Sprzedaży,
nie w bazach projektów. Moduły Szanse i Oferty w projekcie są widokami tych danych.

### 22.3 Cykl klienta

| Krok | Gdzie |
|---|---|
| lead → szansa | Sprzedaż; firma i osoba w Kontaktach |
| oferta (wersje z kalkulacją) | Sprzedaż; moduł Oferty w projekcie handlowym albo projekcie klienta |
| akceptacja budżetu | procedura BPMN „Akceptacja budżetu”, zatwierdzenie w aplikacji (bez linku z tokenem) |
| wygrana | szkic umowy (część handlowa) z zaakceptowanej oferty |
| „Przekaż do realizacji” | jedno okno z podglądem zmian: zamraża ofertę jako budżet bazowy, w tym samym projekcie podpowiada podprojekty z szablonów Realizacja (i później Utrzymanie), zespół szansy staje się członkami z funkcjami, pliki szansy są dołączane do Danych |
| wdrożenie | podprojekt Wdrożenie: harmonogram z kamieniami odbioru z części wdrożeniowej umowy |
| utrzymanie | podprojekt Utrzymanie: część serwisowa umowy, zgłoszenia pod SLA, instalacje, raport SLA |
| odnowienie | 90 dni przed końcem umowy albo linii wsparcia powstaje szansa „Odnowienie” w projekcie klienta; wygrana to aneks |

Rekord handlowy zawsze nazywa się Szansa (Lead, Oferta). „Projekt” to przestrzeń pracy, także przed
wygraną. Etap „Realizacja” z planu CRM znika: realizacja to Projekty, a szansa pokazuje jej stan.

### 22.4 Nawigacja między aplikacjami

- **Karta firmy (Kontakty)** pokazuje sekcje dostarczane przez właścicieli: Osoby, Szanse, Umowy,
  Projekty, Zgłoszenia SLA, Instalacje, Faktury, Aktywności, Dokumenty. Sekcji bez uprawnień nie ma
  wcale.
- **W projekcie** firma w przełączniku projektu jest odnośnikiem: najechanie pokazuje skrót (umowa,
  plan SLA, kontakty umowy), a klik otwiera kartę firmy w panelu kontekstu z „Otwórz w Kontaktach”.
- **Szansa ↔ projekt**: szansa ma pole Projekt i sekcję Realizacja; moduł Szanse ma
  „Otwórz w Sprzedaży”.
- **Jedna paleta platformy** (Ctrl+K): firmy, osoby, szanse, projekty, zadania, zgłoszenia, umowy,
  komendy.
- Kontakty, Sprzedaż, Kalendarz i Rozliczenia dostają tę samą powłokę co Projekty i Notatki.

### 22.5 Uprawnienia

Jeden katalog ról. Silnika reguł z planu CRM 02 nie budujemy: warunki „moje”, „przypisane”, „mój
dział”, „poddrzewo przełożonego” mają odpowiedniki w istniejącym ACL zasobów. RBAC daje dostęp do
aplikacji, a macierz Projektów działa w projekcie. Członkostwo w projekcie z modułem Szanse daje odczyt
jego szans. Marża i kalkulacja są widoczne tylko funkcjom z dostępem do finansów.

### 22.6 Kolejność (uzupełnienie sekcji 21)

Przed krokiem 3 sekcji 21: Kontakty w core i usługa Umów. Po kroku 3: rejestr zasobów i karta firmy
z sekcjami Projektów. Sprzedaż (szanse, lejek, Na dziś, przekazanie do realizacji) po krokach 1-5.
Rozliczenia, Kalendarz, prognoza i pulpity później.
