# Pierwszy kontakt z makietą TentaFlow

[Otwórz poprawioną makietę](../../output/html/tentaflow-c1-c2.html) · [Przejdź przez wszystkie wymagania](przewodnik.md)

**Wniosek z dwóch niezależnych ocen.** Oba modele od razu zrozumiały, że oglądają trzy pytania w jednej rozmowie i kroki prowadzące do odpowiedzi. Najwięcej trudności sprawiało odróżnienie udanego ponowienia od utraty kontaktu z wykonawcą. Poza Zdarzeniami największe przeszkody pojawiły się podczas uzupełniania celu i czynności oraz w filtrach na telefonie.

## Jak wyglądała ocena

Po wspólnym planie Claude Code Opus 5.5 xhigh przygotował projekt w stylistyce TentaQuant. Do demonstracji dołączono przykłady i dodatkowe stany. Astra 6.3 i Gemini Neon dostały w osobnych, nowych kontekstach tę samą wersję interaktywną. Nie dostały wcześniejszych rozmów, analiz, planu, opisu pożądanych zmian ani opinii drugiego recenzenta. Najpierw obejrzały ekran startowy i zapisały pierwszą interpretację. Dopiero potem poznały zadania. Obie oceny obejmowały interakcje na komputerze i w widoku telefonu 390 × 844.

Zadania dotyczyły odnalezienia problemu w rozmowie Nordwind, sprawdzenia wykonawcy i wersji danych, uzupełnienia dwóch braków, zbadania omyłkowej wysyłki listy płac oraz znalezienia filtrów, eksportu i uprawnień. Polecenie celowo nie wskazywało numeru problematycznego pytania. Nie mierzono czasu i nie przyznawano sztucznych ocen punktowych. To przegląd przez dwa modele. Osobny test z użytkownikami docelowymi pozostaje potrzebny, zwłaszcza dla pracy inspektora i osoby analizującej awarie.

## Astra 6.3

> Najpierw kliknąłbym żółty „Nieznany” przy pytaniu 3, żeby sprawdzić, czy ktoś dostał pismo. Na wykresie nie rozumiem zakreskowanego kawałka i trudno mi odczytać urwane małe napisy w wierszach.

- **Zrozumienie przebiegu.** Po sprawdzeniu obu pytań Astra wskazała w pierwszym błąd pamięci i pomyślne ponowienie. Odszukała zapisaną odpowiedź o czterech godzinach i trafnie odróżniła zapisanie od przeczytania wiadomości. W trzecim pytaniu brakowało odpowiedzi. W drugim potrafiła oddzielić pracę agenta od pracy jego pomocnika.
- **Orientacja.** Z karty odczytała inicjatora, start, modele odpowiedzi, modele wyszukiwania i wersję zbioru. Szczególnie pomocny był powrót do oznaczonego pytania. W naruszeniu odróżniła zgłaszającą, osobę odpowiedzialną i opiekuna list płac. Z karty zasobu wróciła do obu rejestrów.
- **Trudności.** Po zapisie samego celu formularz się zamknął. Przy kolejnym zapisie przez chwilę było widać dwie sprzeczne informacje o obecności zadania na liście. Na telefonie filtry prawie wypierały wyniki. Astra znalazła cztery filtry i zrozumiała 39 wierszy CSV przy 19 zadaniach. Nie potwierdziła ich łącznego wyniku. Ten przypadek został sprawdzony oddzielnie.
- **Wygląd.** Spójny granat i czytelna struktura drzewa. Drobne, ucięte opisy i niewyjaśnione kreskowanie wymagały zbyt wiele uwagi.

## Gemini Neon

> Jako pierwsze kliknąłbym zapewne „Pytanie 3” z żółtym statusem „Nieznany” (żeby sprawdzić, co znaczy „1 bez wyniku”).

- **Zrozumienie przebiegu.** Gemini wskazało trzecie pytanie jako sprawę do wyjaśnienia. Odróżniło brak odpowiedzi w czacie od braku informacji o losie pliku. Znalazło też udaną drugą próbę w pytaniu pierwszym oraz podagenta, który w drugim pytaniu sięgnął do innego zbioru.
- **Orientacja.** Udało się sprawdzić obie karty zadań, zapisać sam cel, dodać numer z rejestru zewnętrznego, prześledzić naruszenie i zmienić powiązania. Podgląd CSV wyjaśniał jednostkę wiersza. W widoku telefonu przejście od rozmowy do szczegółów było zrozumiałe.
- **Trudności.** Rozwinięcie trzeciego pytania strzałką zostawiało oś czasu i szczegóły na pierwszym. Dwa podobne powroty prowadziły w różne miejsca. Na karcie modeli trudno było rozpoznać nieudaną próbę. W formularzu odwołania lista pokazywała tylko jedną pozycję i wybór źródła był niejednoznaczny.
- **Wygląd.** Bardzo dobrze ocenione karty, typografia i spójność między widokami. Słabsze były kontrast ostrzeżenia, oznaczenie klikalnych wierszy i sposób pokazania aktywnych źródeł.

## Co zmieniło się po recenzjach

| Obserwacja | Zmiana w przekazanej wersji | Jak ją zobaczyć |
| --- | --- | --- |
| Dwie różne awarie w jednej rozmowie | Nagłówek wymienia numery pytań i osobne wyniki. Po rozwinięciu gałęzi zaznaczenie, oś i szczegóły dotyczą tego samego kroku. | Rozwiń pytanie 3 strzałką, wróć do 1 i wybierz drugą próbę na osi. |
| Niepewny wynik i niepowiązany plik | Ostrzeżenie ma czytelniejszy kontrast. Czat mówi o braku odpowiedzi. Zdarzenie o nieustalonym rodzicu pozostaje oddzielne. | Otwórz `ZAD-20491` i porównaj z czatem. |
| Urwane opisy i przeciążony ekran | Pytania zawijają się. Pomocnicze kroki wyszukiwania są zwinięte. Dodano legendę osi, wyraźny stan źródeł, podpisy na wąskim pasku i zwijane filtry na telefonie. | Rozwiń wyszukiwanie i zmień źródło. Na telefonie otwórz filtry w Zadaniach AI. |
| Trudno odróżnić wywołanie od próby | Modele mają wyniki, karta rozdziela liczbę wywołań, prób i ponowień, a tabela pokazuje identyfikatory obu poziomów. | Porównaj Gemma i Bielik w `ZAD-20489`. |
| Dwa możliwe powroty i słabo widoczne odnośniki | Zachowano powrót do wybranego kroku, usunięto konkurujący skrót w tym kontekście. Są nazwane odnośniki do szczegółów i do właściwej wiadomości w czacie, jeśli wolno ją zobaczyć. | Wejdź w konkretną próbę, kartę i wiadomość, następnie wróć dwa razy. |
| Sprzeczne potwierdzenia zapisu | Aktualny komunikat zastępuje poprzedni. Filtr „Brak obu” rozróżnia częściowy zapis od wyjścia z całej kolejki. | Zapisz cel w `ZAD-20471`. Otwórz ponownie z „Brak czynności” i wskaż czynność. |
| Lista czynności i wybór źródła | Rozwijana lista ma przestrzeń w formularzu. Zaznaczenie odpowiada aktualnemu źródłu. Sprawdzono numer zewnętrzny, własną czynność i odrzucenie tekstu bez wyboru wpisu. | Wybierz naprzemiennie oba źródła, następnie użyj klawiatury do wskazania czynności. |
| Niejasna rola „Tylko zasoby” | Widoczna nazwa to „Opiekun zasobu”. Przełączenie usuwa poprzednie powiadomienia i przywraca odpowiednie dla konta widoki. | Otwórz listy płac, zmień widok na Tomasza Zielińskiego i porównaj zakładki. |

Projekt i pierwszą wersję przygotował Opus 5.5 xhigh z konta Gmail. Dodatkowa sesja poprawek w Claude Code zwróciła błąd subskrypcji. Poprawki i weryfikację końcową wykonała Astra w tym samym projekcie. Powyższe opinie dotyczą wersji sprzed poprawek. Nie przypisujemy recenzentom akceptacji późniejszych zmian.

## Sprawdzenie pierwszej wersji po poprawkach

- **Nawigacja.** Otworzono wszystkie 50 przykładów w szerokościach 1440, 728, 390 i 320 px. Osobno sprawdzono 10 podstawowych widoków na 10 szerokościach od 320 do 1440 px. W sprawdzanych stanach nie wykryto wyjścia strony poza szerokość okna. Przejścia do szczegółów, powroty i interakcje z formularzami sprawdzano także przez faktyczne kliknięcia i wpisywanie z klawiatury.
- **Drzewo.** W zestawie początkowym sprawdzono unikalność 85 identyfikatorów w rozwiniętym drzewie, wybór próby z osi, dojście do rodzica, wyszukanie próby wraz ze ścieżką i wyczyszczenie wyników. Po wybraniu `P-20489-05` drzewo, oś oraz szczegóły wskazują tę samą próbę. Na telefonie sprawdzono przejście poziomami i powrót do próby.
- **Dostępy i zapis.** Na komputerze oraz telefonie sprawdzono 34 warunki dotyczące wpisów, uprawnień, relacji, historii, listy braków i stanów wyjątkowych. Osobno sprawdzono dziedziczenie celu, rozbieżne ustawienia oraz pozostawienie dawnego oznaczenia po zmianie metadanych. W symulacji niedostępności zapisu pytanie pozostało w edytorze i powstało jedno zadanie dopiero po przywróceniu zapisu.
- **Pliki.** Sprawdzono zawartość przygotowaną do pobrania. Po połączeniu czterech filtrów zostały dwa zadania i dwie prawidłowe próby. Bez filtrów uzyskano 39 prób dla 19 zadań. Eksporty obu rejestrów objęły odpowiednio 7 i 4 wpisy z kolumną `asset_ids`. Sprawdzono też polskie znaki, cudzysłów, średnik, nową linię, zapis przed pierwszą próbą, odwołanie uprawnienia przed pobraniem i trzy przykładowe PDF.
- **Zakres techniczny.** 54 istniejące testy kodeka zdarzeń i komponentów dashboardu przeszły. Sprawdzenia makiety wykonano w Chromium na lokalnej, samowystarczalnej treści HTML. Nie testowano uruchomienia dwuklikiem z Findera ani działania w Safari. Próby dotyczą danych demonstracyjnych. Realną autoryzację, pokrycie wszystkich modeli i zachowanie na wielu węzłach trzeba potwierdzić po wdrożeniu według [planu odbioru](plan.md).

## Automatyczna analiza plików po doprecyzowaniu zakresu

Astra uzupełniła [plan](klasyfikacja-plikow.md) i makietę po uwadze o mieszanej zawartości projektów. Opinie z pierwszego kontaktu zebrano wcześniej. Poniższe wyniki dotyczą późniejszych prób funkcjonalnych w Chromium.

- **Zakres.** Otworzono [58 scenariuszy](../../output/html/tentaflow-c1-c2.html#/scenariusze), w tym [osiem dotyczących plików](../../output/html/tentaflow-c1-c2.html#/scenariusze/pliki), w szerokościach 1440, 728, 390 i 320 px. Sprawdzono 16 widoków na dziesięciu szerokościach od 320 do 1440 px. W badanych widokach nie wykryto wyjścia poza szerokość okna ani uciętych kontrolek.
- **Import.** W [pustym folderze](../../output/html/tentaflow-c1-c2.html#/projekt/umowy) jeden zapis utworzył jeden zbiór, trzy pliki i trzy zadania klasyfikacji. Przed każdym wywołaniem modelu istniała już próba z ID odpowiedniego pliku. Zestaw danych wzrósł z 19 do 22 zadań. W Zdarzeniach sprawdzono drzewo importu, ponowne dodanie tych samych nazw w osobnej gałęzi, przejścia do prób i powrót. Osoba bez dostępu nie widziała tego importu.
- **Treść i wersje.** Zamieniono miejscami nazwy instrukcji i informacji o wypłacie, następnie zmieniono treść bez zmiany nazwy. Na decyzję wpływała treść. Pozostałe pliki zachowały swoje zadania. Poprzedni zapis i wynik odczytano po zmianie wersji oraz po ręcznej weryfikacji. Zmiana wersji między podpięciem pliku i wysłaniem pytania powstrzymała wysyłkę.
- **Próby graniczne.** Sprawdzono pliki UTF-8 z czterema rozszerzeniami, przekroczenie limitów, pusty i nieczytelny plik, dane osobowe na końcu długiego tekstu, przerwę w zapisie i ponowienie. Odczyt bez tekstu nie spowodował fikcyjnego wywołania. Sprawdzono ograniczenie kolejki do jednego zbioru, korektę wymagającą uzasadnienia, eksport z ID oraz brak wartości odczytanych z przykładowego dokumentu w CSV.
- **Pomyłki modelu.** Pierwsza próba potraktowała numer części jak telefon, a opis zasad wynagradzania jak informację o pracowniku. Po doprecyzowaniu reguł oba przykłady pozostają nieustalone z wyjaśnieniem. Numer opisany jako telefon i konkretną wypłatę nadal wykryto. Te przypadki nie są pomiarem skuteczności modelu na nowych danych.
- **Wersja osadzona.** W obu rozmiarach 728 i 360 px sprawdzono dodanie przykładów, przejście do drzewa, powrót do projektu i wysłanie pytania o filtr. Użyto pliku `PL-0042-01`, a zadanie dostało oznaczenie „Nie”. W tej ścieżce nie zaobserwowano żądań HTTP do zewnętrznych usług. Odpowiedź czatu jest demonstracyjna. Model tekstowy rzeczywiście oblicza ocenę po dodaniu pliku.

Próby nie obejmowały rzeczywistych dokumentów użytkownika, automatycznego odczytu PDF i Office, OCR ani pracy węzłów TentaFlow. Zakres ich przyszłego sprawdzenia opisuje [plan wdrożenia](klasyfikacja-plikow.md#wdrożenie-i-jakość).
