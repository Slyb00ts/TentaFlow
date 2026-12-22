# Jak sprawdzić w makiecie każdy punkt C.1 i C.2

[Otwórz interaktywną makietę TentaFlow](../../output/html/tentaflow-c1-c2.html) · [Przejdź do scenariuszy](../../output/html/tentaflow-c1-c2.html#/scenariusze) · [Pobierz kartę odbioru](../../output/pdf/tentaflow-c1-c2.pdf)

Wystarczy pojedynczy plik HTML otwarty w przeglądarce z włączonym JavaScriptem. Działa lokalnie. Dane, nazwy osób, wersje, treści rozmów i dokumenty są przykładowe. Możesz dodawać wpisy, zmieniać je, wysyłać pytania demonstracyjne i pobierać pliki. **Zmiany w aplikacji trwają do odświeżenia karty lub wybrania „Przywróć dane”.** Pobrane pliki zostają na dysku.

## Jak katalog powstaje sam

1. Wejdź do [pustego folderu w projekcie Umowy](../../output/html/tentaflow-c1-c2.html#/projekt/umowy). Drugą drogą jest **Katalog danych → Wypróbuj dodanie plików**. Wybierz **Dodaj 3 przykłady do projektu**. Karta zbioru powstanie automatycznie. Wybierz **Pokaż import w Zdarzeniach**. Pod jednym importem są trzy osobne analizy. Rozwiń drugą, sprawdź wersję modelu i wróć do projektu.
2. Przy drugiej notatce kliknij **Zadanie analizy**. Zobacz, kto dodał plik, jaką wersję odczytano i jaki lokalny model ją ocenił. Wróć do projektu i wybierz **Zapytaj o filtr w czacie**. Wyślij gotowe pytanie i otwórz **zadanie AI**. Na liście wejść znajdziesz pierwszą notatkę. Notatka o wypłacie pozostaje poza tym pytaniem.
3. W tej samej karcie przejdź do **Katalog danych → Materiały z przeglądu → Notatka-2.txt**. Wybierz **Nowa wersja → Instrukcja → Zapisz wersję**. Nazwa pliku pozostanie taka sama. Otwórz wersję 1 i porównaj oba wyniki oraz wpisy analizy. Jeśli właśnie otwierasz makietę od początku, utwórz najpierw trzy przykłady z kroku 1.
4. W **Katalog danych → Do sprawdzenia** ogranicz wyniki do zbioru „Materiały z przeglądu”. Otwórz trzecią notatkę. Uprawniona osoba może zapisać decyzję i jej uzasadnienie. W [przykładzie nieczytelnego skanu](../../output/html/tentaflow-c1-c2.html#/katalog/ZAS-0012?widok=pliki&plik=PL-0012-06) dostarcz tekst jako nową wersję. Wcześniejszy stan braku odczytu pozostaje w historii.
5. Aby przetestować inny tekst, wybierz **Dodaj pliki**. Możesz skorzystać z gotowych treści, wpisać własny przykład lub użyć zakładki **Z urządzenia**. Obsługiwane są TXT, CSV, TSV i MD zapisane w UTF-8. Limit to 10 plików do 32 KiB każdy. Korzystaj z fikcyjnych danych.

[Osiem scenariuszy analizy plików](../../output/html/tentaflow-c1-c2.html#/scenariusze/pliki) obejmuje także różnice między wejściem modelu oceniającego trafność i modelu tworzącego odpowiedź. [Plan klasyfikacji](klasyfikacja-plikow.md) opisuje wersję docelową.

## Jak odczytać rozmowę w Zdarzeniach

1. W **Zdarzeniach** rozwiń „Umowa serwisowa Nordwind”. To jedna rozmowa z trzema pytaniami. Pierwsze otwiera się od razu na większym ekranie. Na telefonie dotknij rozmowy, a potem pytania.
2. W pierwszym pytaniu rozwiń **Odpowiedź**. Próba 1 zakończyła się błędem pamięci na Gemma 3 27B r005. Po ponowieniu odpowiedział Bielik 11B v2.6. Wybierz próbę i otwórz **zadanie AI**. Na karcie są zlecająca Katarzyna Lis, godzina 12:41:08, użyte modele i „Umowy serwisowe 2026” w wersji 14. Możesz sprawdzić tę wersję w katalogu i wrócić do wybranej próby.
3. Rozwiń pytanie 2. Prześledź działanie agenta, jego narzędzi i podagenta. W pytaniu 3 utracono połączenie z wykonawcą. W czacie brakuje odpowiedzi. Wynik pracy na drugim węźle pozostaje nieznany. Niepołączony zapis o pliku nie dowodzi doręczenia pisma.
4. Wybierz **Scenariusze makiety** na dole paska bocznego lub **Makieta** na węższym ekranie. Jest tam 58 przykładów w pięciu grupach. Wyszukiwarka obejmuje wszystkie grupy. Wpisz np. `C.1.3`, `C.2.4`, `kamera`, `CSV` albo `dwie osoby`. Wybierz **Otwórz**. Makieta ustawi właściwe konto, widok i filtry.

Numer `IMP-` oznacza import, `ROZ-` rozmowę, `ZAD-` zadanie, `W-` wywołanie, a `P-` konkretną próbę. Wyszukaj w Zdarzeniach `P-20489-04`, żeby zobaczyć drogę od rozmowy do pierwszej próby. Strzałki góra i dół przenoszą wybór, lewo zwija gałąź lub wraca do rodzica, prawo rozwija ją lub wybiera dziecko. Możesz też wybrać ten sam krok na osi czasu.

## Dziesięć prób na początkowym zestawie danych

Po każdej zmianie możesz przywrócić początkowy stan z poziomu scenariuszy lub menu konta. Liczby poniżej dotyczą pełnego dostępu i niezmienionych danych. Ćwiczenia oznaczone jako „Osobna kopia danych” kończysz przyciskiem „Zakończ ćwiczenie”.

| Punkt | Co zrobić | Po czym poznać wynik |
| --- | --- | --- |
| **C.1.1** | Wejdź w [Czynności](../../output/html/tentaflow-c1-c2.html#/ochrona/czynnosci) i [Naruszenia](../../output/html/tentaflow-c1-c2.html#/ochrona/naruszenia). Utwórz i zmień po jednym wpisie. W przykładzie „Pierwszy wpis w organizacji” oba rejestry są puste. | Widzisz dwa niezależne rejestry. Czynność opisuje sposób przetwarzania danych. Naruszenie opisuje konkretne zdarzenie, źródło zgłoszenia i podjęte działania. |
| **C.1.2** | Otwórz [czynność płacową](../../output/html/tentaflow-c1-c2.html#/ochrona/czynnosci/CP-2026-001). Z „List płac 2026” przejdź do **Ochrony danych**. Otwórz `NR-2026-003` i dodaj drugi zbiór „Urlopy i zastępstwa”. | Jeden wpis wskazuje wiele zasobów. Po zapisie z kart obu zbiorów można ponownie znaleźć ten wpis. |
| **C.1.3** | Porównaj [Listy płac 2026](../../output/html/tentaflow-c1-c2.html#/katalog/ZAS-0021) na koncie z pełnym dostępem i jako **Opiekun zasobu**. Wybierz też „Wejście bez uprawnień”. | Opiekun widzi zbiór i wersje. Nie dostaje nazw, liczników ani linków do chronionych wpisów. Próba otwarcia chronionego adresu pokazuje odmowę. |
| **C.1.4** | W [zgłoszeniu `NR-2026-003`](../../output/html/tentaflow-c1-c2.html#/ochrona/naruszenia/NR-2026-003) sprawdź źródło, zmień status i osobę odpowiedzialną, zapisz, otwórz historię. Powtórz dla czynności. | Zgłoszenie przekazała Ewa Dąbrowska, sprawę początkowo prowadzi Marta Wilk, opiekunem zbioru jest Tomasz Zieliński. Historia pokazuje kto, kiedy i co zmienił, w tym poprzednie i nowe wartości. |
| **C.1.5** | Wybierz „CSV czynności” i „CSV naruszeń”. Sprawdź podgląd, pobierz oba pliki i porównaj z widokiem **Odczyt bez eksportu**. | Każdy wiersz odpowiada wpisowi, a `asset_ids` zawiera identyfikatory jego zasobów. Początkowo jest 7 czynności i 4 naruszenia. Konto odczytowe nie może pobierać plików. |
| **C.2.1** | W [Czacie](../../output/html/tentaflow-c1-c2.html#/czat) wyślij sugerowane pytanie. Od razu otwórz jego kartę. Wybierz też „Praca spoza czatu”, „Kamera i dwie operacje na strumieniu” oraz „Ewidencja chwilowo niedostępna”. | Najpierw widać nowe zadanie. Kolejne próby dopisują użyte modele i wejścia. Przy wyłączonym zapisie pytanie pozostaje w polu, zadanie nie startuje. Po przywróceniu zapisu możesz je wysłać. |
| **C.2.2** | Na [karcie `ZAD-20489`](../../output/html/tentaflow-c1-c2.html#/ochrona/zadania/ZAD-20489) odczytaj konto, rodzaj operacji, start, identyfikatory i wersje. Rozwiń źródło modelu. Porównaj z ćwiczeniem „Szczegóły wygasły, karta zadania pozostała”. | Jedna karta pokazuje wszystkie próby i odpowiadające im dane. Cztery wywołania modeli mają łącznie pięć prób. Wygaszenie szczegółów technicznych nie usuwa zapisu zadania. |
| **C.2.3** | W [`ZAD-20471`](../../output/html/tentaflow-c1-c2.html#/ochrona/zadania/ZAD-20471) zapisz sam cel, potem wybierz czynność. W przykładzie „Tylko C.2, rejestr zewnętrzny” wpisz numer czynności z innego systemu. | Widać, co zapisano i czego brakuje. Wariant zewnętrzny działa bez wewnętrznych rejestrów. W ćwiczeniu „Dwie reguły wskazują różne cele” można wybrać właściwą propozycję i sprawdzić historię. |
| **C.2.4** | W [Do uzupełnienia](../../output/html/tentaflow-c1-c2.html#/ochrona/braki) sprawdź brak celu, odwołania i obu pól. Uzupełniaj `ZAD-20471` etapami. W [`ZAD-20472`](../../output/html/tentaflow-c1-c2.html#/ochrona/zadania/ZAD-20472) oznacz dane osobowe ręcznie. Porównaj [pliki z jednego folderu](../../output/html/tentaflow-c1-c2.html#/katalog/ZAS-0012?widok=pliki) z oznaczeniem [zbioru uczącego](../../output/html/tentaflow-c1-c2.html#/katalog/ZAS-0024). | Po samym celu zadanie zostaje w ogólnym wykazie pięciu braków. Po dopisaniu odwołania licznik spada do czterech. Zadania bez rozstrzygniętej klasyfikacji są oddzielnie. Późniejsza zmiana metadanych nie nadpisuje dawnej klasyfikacji zadania. |
| **C.2.5** | W [Zadaniach AI](../../output/html/tentaflow-c1-c2.html#/ochrona/zadania) ustaw daty od i do 21.12.2026, Katarzynę Lis, „Umowy serwisowe 2026” i Gemma 3 27B r005. W scenariuszach ten sam zestaw otwiera „Cztery filtry i eksport prób”. | Wynik to `ZAD-20491` i `ZAD-20489`. CSV ma dwie pasujące próby, `P-20491-03` i `P-20489-04`. Bez filtrów jest 19 zadań i 39 prób. Zbiór i wersja modelu muszą wystąpić razem w tej samej próbie. |

## Co jeszcze można sprawdzić

- **Dostęp** zmienisz, klikając inicjały konta i „Pokaż ten widok”. Oprócz pełnego dostępu są inspektor bez treści cudzych rozmów, odczyt bez eksportu, własne zadania AI, opiekun zasobu oraz wariant z rejestrem poza TentaFlow.
- **Katalog danych → Umowy serwisowe 2026 → Zadania AI** pozwala skonfigurować cel i czynność dla pytań o zbiór, przepływu czatu i samej analizy plików. Rozpoznawanie danych osobowych odbywa się niezależnie od tych ustawień. Użyj „Wypróbuj w czacie”, aby zobaczyć efekt na kolejnym zadaniu.
- **Pozostałe stany** obejmują równoczesną edycję, niedostępny węzeł, brak wersji modelu, brak wyników wyszukiwania, usunięty zasób i pustą kolejkę. Przy niepełnej synchronizacji widoczny jest ostatni potwierdzony stan. Przywrócenie łączności zmienia liczbę zadań z 16 do 19 i przywraca eksport.
- **Dokumenty RODO** pokazują podgląd, pobranie przykładowych PDF i unieważnienie. To zachowana funkcja towarzysząca. Dokumenty demonstracyjne nie służą do zgłoszeń ani do potwierdzania zgodności.

## Granice demonstracji

Ocenę tekstów dodanych w trakcie sesji oblicza mały model działający w przeglądarce z dodatkowymi regułami. Pierwotne dokumenty i wyniki odczytu skanów to przykłady. Nie działa tu OCR ani import z projektów użytkownika. Przy analizie nowego tekstu do ewidencji trafiają kategorie i identyfikatory, bez treści dokumentu. Wynik może być błędny.

Makieta symuluje odpowiedzi, czas, zmianę uprawnień, synchronizację i awarie na danych w pamięci. CSV powstaje w przeglądarce. Przed pierwszą próbą zadanie ma w eksporcie wiersz ze stanem „przed pierwszą próbą”, bez domyślnie przypisanego modelu. Odcisk modelu tekstowego obliczono z jego parametrów i kodu klasyfikacji. Wersje i skróty pozostałych modeli ilustrują format przyszłej ewidencji. Nie wpisuj danych osobowych do demonstracji.

Odbiór produktu wymaga odrębnego sprawdzenia trwałości danych, wszystkich ścieżek ML, uprawnień serwera, izolacji organizacji, migracji i współpracy węzłów. Zobacz [wspólny plan](plan.md), [wykaz ścieżek ML](pokrycie-ml.md) i [wyniki oceny interfejsu](ocena-makiet.md).

## Źródła makiety

[Wersja modułowa](../../mockups/ochrona-danych-20261221/index.html) używa kontrolek TentaFlow. Z katalogu głównego repozytorium polecenie `bun mockups/ochrona-danych-20261221/shared/build.mjs` odświeża pakiet kontrolek i [jednoplikowy HTML](../../output/html/tentaflow-c1-c2.html). [Skrypt przygotowania](../../mockups/ochrona-danych-20261221/shared/build.mjs) pobiera komponenty, polskie etykiety, ikony i fonty z lokalnego dashboardu. Do oglądania gotowej makiety nie trzeba uruchamiać kompilacji, serwera ani TentaFlow.
