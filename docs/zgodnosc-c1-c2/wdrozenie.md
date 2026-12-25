# Wdrożenie ochrony danych, przewodnik administratora

Dokument opisuje kod rozwijany lokalnie od rewizji `4fc30a658`. Podane kontrole są do wykonania na własnej instalacji. Co sprawdzono na węźle testowym, podają [wyniki prób](wyniki-prob.md), a [CHANGELOG](../../CHANGELOG.md) zawiera pełną listę uwag do aktualizacji. Ekrany objaśnia [obsluga.md](obsluga.md).

## Co wiedzieć przed decyzją

- Po aktualizacji każde wywołanie modelu wymaga znanej wersji modelu. Usługi w kontenerach, przez HTTP i u zewnętrznych dostawców będą zablokowane do czasu przypisania wersji.
- Domyślny tryb to „Tylko lokalnie”. Model na innym węźle mesh też jest wtedy traktowany jako zdalny i zostanie odrzucony.
- W trybie domyślnym program sam nie sprawdza treści rozmów. Dane osobowe ukrywa blok „Filtr PII” albo „Ochrona danych” wstawiony do przepływu, albo jeden z dwóch ostrzejszych [trybów](#tryby-przetwarzania). Tam bez działającego detektora stają wszystkie wywołania, które wymagają kontroli tekstu.
- Baza nie ma migracji wstecz. Powrót do starszej wersji wymaga pełnej kopii sprzed aktualizacji.
- Próbki mowy zawierają głos i tekst bez ukrywania danych. Przeczytaj [warunki ich użycia](#próbki-mowy-i-rozpoznawanie-na-spotkaniach), zanim ktoś włączy zbieranie lub trening.
- Celu 99,5% w pełni chronionych wiadomości przy zerze zbędnych zmian nie potwierdzono dla żadnego detektora. [Badanie](research-pii.md) używało tekstów syntetycznych. Własny wynik uzyskasz przez [pomiar na własnym zbiorze](#pomiar-na-własnym-zbiorze).

## Kolejność wdrożenia

Najpierw przejdź całość na kopii testowej z fikcyjnymi danymi.

1. **Spisz stan.** Zanotuj wersje TentaFlow, węzły, organizacje, włączone usługi modeli, buckety S3, projekty ML Studio, przepływy wysyłające dane na zewnątrz oraz [zadania harmonogramu](#harmonogram) i osoby, które je założyły.
2. **Przygotuj wersje modeli.** Zbierz commity, skróty i oznaczenia dostawców dla wszystkich usług z punktu 1. Skróci to przerwę po starcie.
3. **Sprawdź miejsce na dysku.** Sposób opisuje [osobna sekcja](#miejsce-na-dysku).
4. **Wykonaj kopię.** Zatrzymaj węzły i skopiuj dane zgodnie z sekcją [Kopia i przywracanie](#kopia-i-przywracanie).
5. **Zaktualizuj węzły** po jednym albo wszystkie w oknie serwisowym. Wybór ułatwia sekcja [Aktualizacja węzłów](#aktualizacja-węzłów).
6. **Uruchom pierwszy zaktualizowany węzeł.** Poczekaj na migracje i sprawdź dziennik. Potem przejdź do kolejnych.
7. **Zainstaluj detektor na każdym węźle**, który przyjmuje pracę.
8. **Ustaw tryb i wersje modeli** w „Ochrona danych”, zakładka „Ustawienia”.
9. **Nadaj prawa.** Administrator organizacji i inspektor ochrony danych dostają prawa do rejestrów przy migracji. Ustawieniami ochrony zarządza administrator organizacji. Pozostałe osoby wymagają wskazania w „Dostęp do danych”. Role przydziela administrator platformy w „Organizacje”, także sobie, więc może uzyskać prawa do rejestrów bez udziału innej osoby. Zmiana roli nie rusza praw ustawionych osobno, dlatego po każdej sprawdź [„Dostęp do danych”](obsluga.md#prawa).
10. **Dodaj reguły celu**, a po nich profile dla TentaBus i treningu.
11. **Wykonaj [kontrole odbiorowe](#kontrole-odbiorowe)** i zapisz wynik wraz z wersją programu.
12. **Dopuść użytkowników**, zaczynając od małej grupy.

## Aktualizacja i migracje

### Aktualizacja węzłów

Węzły można aktualizować po jednym, także gdy mesh obsługuje organizacje inne niż domyślna. Nowa wersja używa protokołu 36, a węzły z protokołem 35 i 36 nie łączą się ze sobą, również przy parowaniu. Każdy pracuje dalej, ale do wyrównania wersji obowiązują ograniczenia:

- Zmiany dla węzła z inną wersją czekają w kolejce.
- Modele i dane dostępne tylko na takim węźle są nieosiągalne. Zapis do topiku TentaBus może stanąć, jeśli [wymaga potwierdzenia](../BUS_TRWALOSC_ZAPISU_ADMIN.md#dwa-nody) od tego węzła.
- Odebranie prawa, wyłączenie konta lub usunięcie z organizacji działa tylko na węzłach, do których ta zmiana dotarła.

Zaplanuj okno serwisowe, jeśli wszystkie węzły muszą być dostępne dla siebie nawzajem albo najnowsze uprawnienia mają obowiązywać wszędzie. Zatrzymaj wtedy wszystkie węzły i uruchom pierwszy dopiero po zaktualizowaniu każdego z nich.

Wcześniej poproś użytkowników o zapisanie pracy. Karty przeglądarki otwarte przed aktualizacją trzeba potem [odświeżyć](obsluga.md#po-aktualizacji-tentaflow), a niezapisane formularze przepadną. Gdy zmienił się protokół, okno „Wymagana aktualizacja” nie pozwala pracować dalej na starej karcie. Przy zmianie samych ekranów okno „Nowa wersja aplikacji” można odłożyć przyciskiem „Później”.

Dostępność wydania sprawdza `tentaflow update --check`. Wersję zbudowaną lokalnie podmień na wszystkich węzłach z tej samej rewizji.

Po aktualizacji ostatniego węzła sprawdź, czy wszystkie mają tę samą wersję i są połączone. Poczekaj na zaległe zmiany, a potem na każdym węźle porównaj listę organizacji, konta i prawa. Organizacja inna niż domyślna może pojawić się dopiero po połączeniu z zaktualizowanym węzłem, który ją ma. Komunikat „Lista niepełna” oznacza, że zmiany jeszcze nie dotarły.

### Co zmienia się w bazach

| Zakres | Skutek |
| --- | --- |
| Główna baza, 245 | Tabele Katalogu, rejestrów, ewidencji AI i ustawień oraz prawa ról |
| Główna baza, 246 | Prawa ustawiane osobno dla członka organizacji |
| Główna baza, 247 | Historia rozmów przypisana do konta i organizacji |
| Główna baza, 248 | Bezpośredni wykonawca przy każdym nowym wywołaniu modelu. Starsze próby nie są zmieniane i karta pokazuje przy nich „Nie zapisano przy tej próbie”. CSV zadań ma kolumny `performer_kind`, `performer_id` i `performer_name`, puste dla starszych prób. |
| Główna baza, 250 | Wyniki przebiegów agentów i zlecenia dla sub-agentów sprzed aktualizacji zostają w bazie, ale większości z nich nikt nie zobaczy, także administrator. Osoba, która pytała, zachowuje wgląd w odpowiedzi z czatu, które na pewno powstały z samej rozmowy. Zasady i sposób kontroli opisuje część [Wyniki agentów sprzed aktualizacji](#wyniki-agentów-sprzed-aktualizacji). |
| Główna baza, bez nowej migracji | Przy pierwszym starcie zapisane zadania dostają „Tak”, jeśli użytą w nich wersję oceniono później jako dane osobowe. Ręczne decyzje zostają. CSV zadań ma nową ostatnią kolumnę `personal_assessed_at` z datą takiej oceny. |
| Główna baza, oceny z wersji roboczych | Dotyczy tylko węzłów testowych. Dawne wykluczenia nie mają zapisanych kategorii, więc wersja z wcześniejszym wykryciem wróci do „Wykryto dane osobowe”. Osoba z prawem weryfikacji musi zapisać decyzję ponownie. |
| ML Studio, 9 | Wersje treści zbiorów i zatwierdzone kopie treningowe. Pierwszy start liczy skróty istniejących zbiorów. |
| ML Studio, 10 | Historia i wersje próbek mowy. Próbki sprzed aktualizacji same trafiają do Katalogu. |
| Baza każdego bucketu, 9 | Stała tożsamość obiektu. Starsza wersja programu nie otworzy tej bazy. Szczegóły są w [opisie S3](katalog-s3-tentanas.md#pierwsze-uruchomienie-po-aktualizacji). |

Przebieg migracji sprawdź na kopii własnych baz. [Próby](wyniki-prob.md) odbyły się na bazach testowych w wersjach 248, 249 i 250, w każdej z innym zakresem. Nie obejmowały danych produkcyjnych.

### Kto wykonał wywołanie

Karta zadania rozdziela dwie role. „Konto inicjujące” mówi, dla kogo wykonano pracę. „Bezpośredni wykonawca” mówi, kto wywołał model: użytkownik, klucz API, addon albo składnik systemu. Wykonawca niczego nie autoryzuje, a dostęp sprawdzany jest na koncie inicjującym.

- Prób sprzed migracji 248 nie da się uzupełnić, bo nikt tej informacji nie zapisał. Nie dopisuj jej w bazie i nie wnioskuj z konta inicjującego. Jeśli jest potrzebna, szukaj jej w dziennikach z tamtego czasu.
- Własne kontrole TentaFlow mają jako wykonawcę system.
- Dla ludzi karta pokazuje nazwy. Gdy konta, zasobu lub usługi już nie ma albo nie wolno ich zobaczyć, stoi opis taki jak „Konto niedostępne”. Identyfikatory są w zwiniętych „Danych technicznych” i w CSV.

### Wyniki sub-agentów

Razem z wynikiem przebiegu agenta zapisywane są konto, organizacja oraz identyfikatory projektów i dokumentów, które ten przebieg odczytał. Nie ma tam nazw, treści ani danych osobowych. Zlecenie dla sub-agenta dostaje taki zapis od razu, zanim sub-agent zacznie pracę. Prawo do każdego z tych źródeł jest sprawdzane przy każdym odczycie zlecenia i wyniku, także po ponownym uruchomieniu węzła.

- Zlecenie i wynik zostają wstrzymane w całości, gdy osoba straciła dostęp choć do jednego źródła, źródło usunięto albo prawa nie da się sprawdzić. Treść pozostaje w bazie i po przywróceniu dostępu znów ją widać.
- Zlecenie i wynik utworzone ze źródeł widzi tylko osoba, dla której powstały. Administrator widzi sam przebieg, jego status i powód odmowy.
- Lista przebiegów, jej wyszukiwarka i plik CSV stosują te same prawa co szczegóły. Wstrzymana treść nie trafia do przeglądarki, a błąd takiego przebiegu jest podany bez opisu.
- Polecenie, które osoba wpisała sama, nie jest zleceniem dla sub-agenta i pozostaje widoczne jak dotąd.
- Gdy przepływ sam złoży tekst dla bloku „Agent” z odczytanych źródeł, przebieg nie zapisuje tego tekstu.
- Jeśli węzeł uruchomiono ponownie, zanim wynik trafił do rozmowy, dane osobowe z tego wyniku będą w odpowiedzi ukryte.

### Wyniki agentów sprzed aktualizacji

Starsze przebiegi nie zapisywały, z czego korzystały. Migracja 250 sprawdza więc każdy stary wynik i zostawia go osobie, która pytała, tylko wtedy, gdy zgadza się wszystko naraz:

- To zakończona odpowiedź z czatu, a jej pytanie i pełna treść stoją w zapisanej rozmowie jedno za drugim.
- W tej rozmowie, od początku do tej odpowiedzi, nie ma użycia narzędzia, wyniku sub-agenta, dokumentu, pliku, luki ani odpowiedzi, której nie udało się potwierdzić.
- Przepływ i jego zapisane kroki mają wyłącznie bloki, które nie czytają źródeł. Przepływu nie zmieniono od czasu odpowiedzi.
- W czasie odpowiedzi nie działał inny przepływ tej samej osoby.

W każdym innym przypadku „Przebiegi” podają „Nie zapisano, z jakich źródeł to powstało”. Treść zostaje w bazie do końca okresu przechowywania. Nie dopisuj źródeł ręcznie, tylko uruchom zadanie ponownie. Migracja nie zmienia samych rozmów w czacie i nie przypisuje ich do kont.

- Dane przejęte z innego węzła, na przykład przy parowaniu, mogły podmienić przepływ. Wyniki sprzed przejęcia są więc ukryte. Jeśli węzeł znał inne węzły, a zapisu o przejęciu już nie ma, ukryte są wszystkie.
- Gdy odpowiadał model z innego węzła, baza nie mówi, co się tam działo. Tamten węzeł pracuje wtedy bez konta osoby, a źródła wiedzy bez konta odmawiają odczytu.

Skutki sprawdź przed aktualizacją na kopii bazy. To zapytanie niczego nie zmienia i podaje same liczby:

```sql
SELECT COUNT(*) AS wyniki,
       SUM(status = 'completed' AND origin = 'chat' AND actor_kind = 'user'
           AND parent_run_id IS NULL) AS najwyzej_widoczne
FROM agent_runs WHERE result <> '';
```

`najwyzej_widoczne` to górna granica, zwykle wyższa od wyniku. Dokładną liczbę da aktualizacja tej kopii na komputerze testowym odłączonym od sieci. Dziennik ma wtedy wpis `agent results from before their sources were recorded`: `kept_open` to wyniki pozostawione swoim osobom, a `closed` to ukryte wyniki i zlecenia. Ten sam wpis sprawdź po aktualizacji każdego węzła.

Poproś użytkowników, żeby przed aktualizacją skopiowali potrzebne wyniki z „Agenci”, zakładka „Przebiegi”. Migrację cofa tylko przywrócenie kopii bazy.

### Czynności przygotowane przez system

Nowa organizacja dostaje w rejestrze cztery szkice czynności. Organizacje istniejące przed aktualizacją zachowują swoje wpisy w dotychczasowym stanie, także aktywne, w których brakuje danych. Po aktualizacji otwórz „Czynności” z przełącznikiem „Tylko z brakami” i uzupełnij cel, aktywną osobę odpowiedzialną i zasoby. Do tego czasu takiej czynności nie da się wskazać w nowej regule ani zadaniu. Dotychczasowe odwołania działają dalej.

### Rozmowy bez potwierdzonego właściciela

Dawne rozmowy z czatu w panelu i z API nie zawsze wskazują konto. Takie wpisy zostają w bazie, ale program ich nie odczytuje. Użytkownik zobaczy nową, pustą rozmowę. Czaty projektów, sesje Code Studio i przebiegi agentów zachowują historię, jeśli zapisy na węźle zgodnie wskazują właściciela. Uprzedź o tym użytkowników. Ręczne dopisywanie właścicieli w bazie grozi pokazaniem rozmowy obcej osobie.

### Usługi treningowe

Zaktualizuj AutoGluon w „Serwisach”. Jeśli wersję potwierdzał skrót plików, po aktualizacji przypisz ją ponownie, bo skrót zmienia się razem ze źródłami usługi.

Przed każdym treningiem TentaFlow pyta AutoGluon na tym samym węźle o wersję i numer kontraktu, obecnie 3. Starsza usługa daje kod `service_outdated`, inna wersja `model_version_conflict`, a usługa poza węzłem `local_only`. W tych przypadkach zbiór nie jest wysyłany. W trakcie treningu usługa potwierdza skrót SHA-256 danych i wersję, a przy wyniku także kolumnę docelową. Przy niezgodności TentaFlow zatrzymuje trening, a zadanie kończy się błędem. Brak odpowiedzi po przekazaniu danych daje „Wynik nieznany”.

Każdy model AutoGluon zaczyna się uczyć dopiero po zapisaniu go w ewidencji. Usługa czeka na to do 60 sekund, a potem kończy trening. Nie wyłączaj więc TentaFlow w trakcie treningu. Jeśli w usłudze nie ma opcjonalnej biblioteki FastAI, ten model jest pomijany, a informacja trafia do dziennika usługi. [Mapa ścieżek ML](pokrycie-ml.md#treningi-danych-tabelarycznych) opisuje stany modeli i próby odbiorowe.

Dostrajanie LLM wymaga tych kroków:

1. Przed aktualizacją zakończ trwające treningi. Po restarcie ich stan pozostanie nieznany.
2. Zaktualizuj w „Serwisach” usługę „ML Training (HF)” na każdym węźle, który trenuje. Dotyczy to wersji Python i Docker.
3. W „Wersjach modeli” przypisz commit każdemu modelowi bazowemu i nauczycielowi, osobno dla usługi każdego węzła. Użyj źródła „Rewizja repozytorium”, bo skrót plików i wersja dostawcy tu nie wystarczą. Przy treningu na dwóch węzłach commit musi być na obu taki sam.
4. Zapewnij usłudze dostęp do Hugging Face albo gotową pamięć podręczną z tym commitem.

Modele dostrojone wcześniej działają dalej, ale nie da się ich wyeksportować, bo nie zapisano wersji modelu bazowego. Jeśli eksport jest potrzebny, wykonaj go przed aktualizacją albo wytrenuj model ponownie. Zakres potwierdzenia i próby odbiorowe podaje [mapa ścieżek ML](pokrycie-ml.md#dostrajanie-modeli-językowych).

AutoGluon i dostrajanie LLM sprawdzono dotąd [testami na macOS](wyniki-prob.md#trening-z-prawdziwymi-usługami), bez Dockera i bez panelu. Po wdrożeniu uruchom z panelu krótki trening każdej z tych usług na docelowym systemie.

| Silnik | Wersja | Zakres ewidencji |
| --- | --- | --- |
| Wbudowany, dane tabelaryczne | Ustalana przez program | Osobne wywołanie dla każdego modelu |
| AutoGluon | Przypisana i porównana z odpowiedzią usługi. Wersje bibliotek podaje usługa | Osobne wywołanie dla każdego modelu, także nieudanego |
| LLM | Commit przypisany i potwierdzony przez usługę | Osobne wywołanie dla modelu bazowego i nauczyciela na każdym węźle, który trenuje |
| Rozpoznawanie, klasyfikator, OCR | Przypisana w „Wersjach modeli” | Trening z wersją danych i modelem |
| Whisper LoRA | Commit przypisany albo ustalony przy zleceniu | Jeden trening z [listą użytych nagrań](#próbki-mowy-i-rozpoznawanie-na-spotkaniach) i ich wersji |

Trening zbioru na innym węźle i trening z modelem nauczycielem wymagają zatwierdzonej kopii. Pierwszy z nich wymaga też trybu „Lokalnie i chroniony tekst poza węzłem”. Kopie powstają tylko z CSV i JSONL do 16 MiB, więc zbiorów obrazów nie da się dziś trenować na innym węźle ani w trybie „Tylko lokalny tekst”. Szczegóły podaje [mapa ścieżek ML](pokrycie-ml.md#treningi-danych-tabelarycznych).

### Harmonogram

Zadanie uruchomione o swojej porze korzysta z konta osoby, która je założyła. Konto musi być aktywne i należeć do organizacji. W przeciwnym razie wywołanie modelu jest odrzucane z kodem `access_denied`, a przebieg ma „Błąd” w „Ostatnich uruchomieniach”.

- Ekran „Scheduler” nie pokazuje autora zadania. Ustal go przed aktualizacją z osobami, które z harmonogramu korzystają.
- Edycja i zapis nie zmieniają autora. Aby wznowić pracę, inny administrator zakłada zadanie od nowa, sprawdza je i usuwa stare.
- „Uruchom teraz” zapisuje jako inicjatora osobę, która kliknęła. Udana próba ręczna nie dowodzi, że zadanie ruszy o swojej porze na koncie autora.
- Przed wyłączeniem konta administratora przenieś jego zadania.

## Lokalny detektor

Detektorem jest [BardsAI EU PII v2](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v2) działający na procesorze przez ONNX Runtime. Rewizja i skróty SHA-256 trzech plików są zapisane w [kodzie](../../tentaflow-privacy/src/lib.rs). Program sprawdza je przy każdym załadowaniu.

### Instalacja z internetem

Otwórz „Ochrona danych”, „Ustawienia” i kliknij „Zainstaluj detektor”. Powtórz to na każdym węźle. Tekst pozostaje na węźle, a z Hugging Face pobierane są pliki modelu.

### Instalacja bez internetu

1. Na komputerze z dostępem do sieci pobierz z rewizji `07a9a69b0d75c551f5f9450b290f864bfc7dfb51` pliki `config.json`, `tokenizer.json` i `onnx/model_quantized.onnx`.
2. Porównaj ich SHA-256 z wartościami w kodzie.
3. Przenieś je do katalogu modeli węzła w poniższym układzie i daj usłudze TentaFlow prawo odczytu.
4. Kliknij „Zainstaluj detektor”. Gdy Hugging Face jest nieosiągalne, program użyje plików z dysku.

```text
<katalog modeli>/models--bardsai--eu-pii-anonimization-multilang-v2/
  snapshots/07a9a69b0d75c551f5f9450b290f864bfc7dfb51/
    config.json
    tokenizer.json
    onnx/model_quantized.onnx
```

Katalog modeli jest widoczny w „Ustawienia”, zakładka „Magazyn danych”. Przy wielu węzłach można wskazać wewnętrzny serwer lustrzany zmienną `HF_ENDPOINT`.

### Co rozpoznaje obecny zestaw reguł

Detektor to model i reguły dla polskich pism. Zestaw reguł ma własne oznaczenie, zapisane w stałej `PROFILE` w [kodzie](../../tentaflow-privacy/src/scan/mod.rs). Widać je w danych technicznych wersji pliku, w polu „Lokalny detektor danych osobowych”. Samo oznaczenie nie potwierdza jakości.

| Zakres | Zachowanie |
| --- | --- |
| Pola formularzy i tabel | O wartości decyduje też jej nagłówek, na przykład „Nr ewidencyjny pracownika” albo kolumna w tabeli o osobach. |
| Imiona i nazwiska | Wyraz odmieniony lub zapisany obcymi znakami jest sprawdzany jeszcze raz w formie podstawowej i bez tych znaków. |
| Granice ukrywania | Zakryta jest sama wartość. Etykieta, przecinek, nazwa kraju i „r.” po dacie zostają. |
| Telefony i numery | Numer wewnętrzny jest ukrywany razem z telefonem. Numery przesyłek, zamówień, sprzętu, pokoi i akt, kwoty oraz daty umów zostają, chyba że opis wiąże je z osobą. „PESEL odbiorcy przesyłki” jest ukrywany. |
| Wątpliwość | Nierozstrzygnięta wartość przy etykiecie osoby, hasło lub klucz, dane wrażliwe, na przykład o zdrowiu, i nieczytelne znaki dają wynik do sprawdzenia przez człowieka. |

To opis reguł i przykładów z ich testów, a nie miara skuteczności. Detektor nadal może przeoczyć dane i ukryć zwykły tekst. Sprawdź go na [własnych pismach](#pomiar-na-własnym-zbiorze).

### Aktualizacja i koszty

Detektor zmienia się razem z wydaniem TentaFlow. Są dwa przypadki:

- **Nowe reguły, ten sam model.** Zmienia się oznaczenie zestawu, a rewizja modelu pozostaje ta sama. Plików modelu nie trzeba pobierać.
- **Nowa rewizja modelu.** Zainstaluj detektor ponownie na każdym węźle.

W obu przypadkach bieżące wersje plików w Katalogu zostaną ocenione automatycznie jeszcze raz, a dawne oceny pozostaną w historii. Wersji ocenionych przez człowieka program nie czyta ponownie, a wynik „Nie wykryto” nigdy nie zastępuje jego decyzji. Pełna reguła jest w [opisie ewidencji](pokrycie-ml.md#5-operacja-i-domyślny-cel-zadania). Zaplanuj na to czas procesora. Wynik niektórych plików może się zmienić, więc po zakończeniu przejrzyj „Do sprawdzenia”.

Pobranie modelu nie wymaga płatnego konta. Kosztem są procesor, pamięć, dysk i czas odczytu. Jeden detektor na proces obsługuje wszystkie wywołania i używa czterech wątków. Długi dokument jest czytany częściami, a między nimi pierwszeństwo mają ci, którzy korzystali z modelu najkrócej. Krótka wiadomość nie czeka więc na koniec dużego pliku, ale przy dużym ruchu wszystko trwa dłużej. Licencję modelu sprawdź na jego stronie przed użyciem w firmie.

## Tryby przetwarzania

Tryb mówi, dokąd wolno wysłać tekst i czy program sam go wcześniej sprawdza. Sprawdzanie zamienia wykryte dane na znaczniki. Niezależnie od trybu każde zadanie ma swój zapis w ewidencji.

| Tryb | Dokąd trafia tekst | Czy program go sprawdza | Pliki, obrazy, dźwięk | Kiedy wybrać |
| --- | --- | --- | --- | --- |
| **Tylko lokalnie** | Modele na tym węźle | Nie, tylko bloki we flow | Modele na tym węźle | Ustawienie początkowe |
| **Lokalnie i chroniony tekst poza węzłem** | Również inny węzeł lub dostawca | Tak, gdy opuszcza węzeł | Modele na tym węźle | Po akceptacji ryzyka przeoczeń |
| **Tylko lokalny tekst** | Modele na tym węźle | Tak, zawsze | Zablokowane | Najwęższy zakres |

Żaden tryb ani blok nie gwarantuje wykrycia wszystkich danych osobowych. Dane przeoczone trafiają do modelu bez zmian. Tekst, w którym blok „Ochrona danych” zostawił znaczniki, jest sprawdzany w każdym trybie, bo dane muszą do niego wrócić.

W trzecim trybie trening wymaga zatwierdzonej kopii. Zmiana trybu w trakcie wywołania zatrzyma to wywołanie.

### Granice izolacji

Punkty o znacznikach i kontroli dotyczą tekstu, który jest sprawdzany.

- Lokalny detektor czyta pełny tekst, bo musi znaleźć w nim dane osobowe. Pracuje na węźle.
- Model tekstowy, lokalny lub zdalny, dostaje tekst ze znacznikami. Dane przeoczone przez detektor trafiają do niego bez zmian.
- Lokalny model obrazu, mowy lub OCR czyta cały materiał bez ukrywania. Detektor nie sprawdza obrazów ani nagrań. Wysłanie ich poza węzeł kończy się kodem `unapproved_binary`.
- Dane wykryte w wiadomościach rozmowy można przywrócić w odpowiedzi. W poleceniach systemowych, opisach i odpowiedziach narzędzi oraz w argumentach ich wywołań maska jest trwała.
- Wyjątkiem są fragmenty projektów i źródeł wiedzy, które rdzeń sam odczytał dla pytającej osoby. Model widzi w nich znaczniki, a osoba dostaje w odpowiedzi oryginał, jeśli w chwili jej pokazania nadal ma prawo do wszystkich źródeł użytych w zadaniu. Bez tego prawa cała odpowiedź kończy się kodem `access_denied`.
- Model może wpisać znacznik tylko do treści pytania w `core.knowledge_search` i `flow.knowledge_ask`. Prawdziwą wartość czyta wyłącznie wyszukiwanie po słowach na tym samym węźle. Wywołanie narzędzia, historia, zdarzenia i zapis przebiegu zawierają znacznik.
- Sprawdzana odpowiedź jest w trybie strumieniowym wydawana akapitami, a wywołania narzędzi na końcu. Odpowiedź, której nic nie sprawdza, przechodzi od razu. Dane wracają tylko w zwykłym tekście. W kodzie, JSON, znacznikach HTML, linkach, wywołaniach narzędzi i odpowiedziach o wymuszonym formacie zostaje `[ukryto]`. Znacznik w odwrotnych apostrofach wraca tylko wtedy, gdy jest jedyny w swoim wierszu.
- Wyjątkiem jest strona dokumentu odczytana z obrazu przez model na tym samym węźle. Jej tekst trafia do indeksu w oryginalnym brzmieniu, a ewidencja zapisuje wykryte rodzaje danych. Model tekstowy, który później dostanie ten tekst, zobaczy znaczniki.
- Konto, członkostwo i ustawienia ochrony są sprawdzane przed wysłaniem i jeszcze raz przed wydaniem odpowiedzi. Zmiana w trakcie zatrzymuje wywołanie.
- Wywołanie modelu na innym węźle może zawierać tylko tekst rozmowy, teksty do wyszukiwania i oceny trafności oraz tekst do syntezy mowy.
- W tekstach do wyszukiwania, oceny trafności i syntezy mowy maska jest trwała. Model tych zadań nie zobaczy na przykład nazwiska, co może pogorszyć wynik.
- Jedna kontrola przyjmuje do 32 MiB tekstu.
- Administrator systemu operacyjnego ma dostęp do plików i baz. Zaszyfruj dyski i kopie oraz ogranicz konta na serwerze.
- Katalog i eksporty zawierają nazwy plików, które same mogą być danymi osobowymi.
- Znaczniki pseudonimizacji są przechowywane wyłącznie w pamięci węzła, najwyżej 15 minut, i należą do jednego zadania, konta i modelu. Restart lub upływ czasu uniemożliwia przywrócenie wartości w trwającej odpowiedzi.
- Program zewnętrzny, który pobierze plik przez S3 i sam wywoła model, pozostaje poza ewidencją.

## Wersje modeli

W karcie „Wersje modeli” kliknij „Przypisz wersję” i wybierz usługę.

| Źródło wersji | Co wpisać |
| --- | --- |
| Rewizja repozytorium | Pełny commit, 40 znaków |
| Skrót SHA-256 | Skrót plików modelu lub obrazu kontenera, 64 znaki |
| Wersja dostawcy | Dokładne oznaczenie od dostawcy |

Nazwy takie jak `latest`, `main` i `default` są odrzucane. Silniki działające wewnątrz TentaFlow ustalają wersję same. Po wymianie modelu, obrazu lub usługi popraw przypisanie. Etykieta „Silnik zmienił wersję” oznacza rozbieżność do wyjaśnienia. Wersja podana ręcznie jest oświadczeniem administratora, więc zachowaj dowód jej pochodzenia.

## Code Studio i programy CLI

Kontrolę przechodzą Codex i Claude Code podłączone przez konto organizacji. W polu usługi wpisuje się `cli/codex` lub `cli/claude-code` z dokładną nazwą modelu i wersją. Potrzebny jest tryb dopuszczający chroniony tekst poza węzłem.

Przepuszczane są tekstowe żądania do modelu. Obrazy, pliki i inne adresy dostawcy są odrzucane. Bezpośrednie logowanie CLI nie pozwala sprawdzić wysyłanego tekstu, dlatego nie nadaje się do pracy objętej ewidencją. Obsługę kont opisują [zasady kont agentów](../agent-accounts-operations.md).

## Dane przekazane bez pliku

Listy tekstów z API, odpowiedzi narzędzi, obrazy i nagrania dostają w Katalogu jeden wpis na organizację, kanał i rodzaj danych. Każdy inny zestaw jest jego następną wersją. Zapis powstaje przed wywołaniem, a jego błąd zatrzymuje pracę. Przy dużym ruchu z API uwzględnij te wersje w planie miejsca.

- Katalog przechowuje liczbę elementów, łączny rozmiar oraz rozmiary i skróty pierwszych 256 elementów. Tekst krótszy niż 128 bajtów ma tylko rozmiar.
- Skrót całego zestawu złożonego z jednego krótkiego tekstu można potwierdzić przez zgadywanie. Dlatego prawo odczytu Katalogu nadawaj ostrożnie.
- Pojedyncza wiadomość, zapytanie do wyszukiwarki i tekst do syntezy mowy nie mają wersji. Zadanie jest w ewidencji, a karta pokazuje „Nie wskazano zbiorów danych.”
- Dokument wklejony do wiadomości przechodzi kontrolę, ale nie dostaje wersji. Gdy trzeba go rozliczyć, użytkownik powinien dodać plik do projektu albo dołączyć go w czacie.

Pełną listę dróg podaje [mapa ścieżek ML](pokrycie-ml.md#4-dane-przekazane-bezpośrednio-do-modelu).

### Pliki dołączone w czacie

Każdy plik tekstowy dołączony w czacie ma w Katalogu własny wpis, wersję i ocenę. Serwer przyjmuje najwyżej 5 plików po 256 KiB na wiadomość. Tych limitów nie zmienia się w ustawieniach.

- **Gdzie jest treść.** W historii rozmowy autora, w bazie węzła, oraz w pamięci jego przeglądarki dla danego konta i organizacji. Obejmij bazę tą samą ochroną i kopią co wiadomości. Katalog i dziennik nie mają treści ani nazwy pliku.
- **Serwer pośredniczący.** Wiadomość z kompletem plików ma około 1,3 MiB i idzie jedną ramką WebSocket. TentaFlow przyjmuje ramki do 2 MiB, więc serwer przed nim musi przepuszczać tyle samo.
- **Aktualizacja.** Pliki dostają wersje dopiero po odświeżeniu kart otwartych przed aktualizacją. Starsze rozmowy działają dalej, ale ich pliki pozostają zwykłym tekstem bez wersji.

Zakres i granice opisuje [mapa ścieżek ML](pokrycie-ml.md#4-dane-przekazane-bezpośrednio-do-modelu).

## Przepływy z ochroną danych

Po aktualizacji otwórz przepływy z blokiem ochrony i sprawdź ostrzeżenia edytora.

- Odmowa na niepodłączonym „do oceny” lub „blokada” zatrzymuje przebieg z błędem, a kod podaje jej powód. Podłącz te wyjścia tam, gdzie praca ma iść dalej inną gałęzią.
- Model w bloku pseudonimizacji musi być tym samym modelem, który odpowiada. Przy innym modelu dane nie wrócą do odpowiedzi.
- Instancja i temat w bloku publikacji TentaBus muszą zgadzać się z profilem. Serwer sprawdza je przy wysyłce, również gdy temat wylicza wyrażenie z zakładki „Mapowanie”.
- Lista tematów pokazuje te, które autor może czytać. Brak tematu na liście wymaga sprawdzenia nazwy i praw.

## Próbki mowy i rozpoznawanie na spotkaniach

Użytkownik może w swoich ustawieniach włączyć zapis próbek mowy do projektu ML Studio. Obejmuje on nagrania z czatu audio i ze spotkań z botem, razem z wypowiedziami innych uczestników.

| Zakres | Stan w obecnym kodzie |
| --- | --- |
| Rozpoznanie mowy przez usługę STT | Zadanie AI z modelem i wersją nagrania |
| Wykrywanie mowy przez Silero wewnątrz bota | Jedno zadanie AI na nieprzerwany odcinek nasłuchu, a nie na każdą ramkę. Po zakończeniu ma rozmiar i skrót dźwięku. |
| Rozpoznanie przez „Nemotron 3.5 Streaming · MLX” wewnątrz bota | Osobne zadanie AI dla każdej wypowiedzi, zapisane przed przekazaniem dźwięku modelowi. Odrzucony fragment też ma zadanie, ze stanem „Anulowano”. |
| Nazwa mówiącego | Pochodzi z Teams, bez modelu i bez zadania AI. [Zasady i ograniczenia](#kto-mówi-na-spotkaniu) |
| Próbki w projekcie | Osobny zasób w Katalogu dla każdego nagrania, z wersją i początkową oceną „Do sprawdzenia”. Historia podaje osobę, czas i tekst każdej poprawki. |
| Trening Whisper LoRA | Zadanie AI z osobą zlecającą, commitem modelu bazowego oraz wersją i oceną każdego użytego nagrania |
| Tryby ochrony | Trening działa wyłącznie na węźle, który ma nagrania. Tryb „Tylko lokalny tekst” zawsze go blokuje, bo usunięcie danych z transkrypcji nie zmienia głosu w nagraniu. |

Kod z wierszy o Silero, Nemotronie i nazwie mówiącego skompilowano, a jego [testy automatyczne](wyniki-prob.md#pozostałe-próby) przeszły. Bot nie dołączył jeszcze do prawdziwego spotkania w Teams. Do czasu odbioru używaj w pracy rozliczanej usługi STT z przypisaną wersją. Bot nadal korzysta wtedy z Silero.

### Zgoda na nasłuch bota

- Bot pyta węzeł o zgodę, zanim przekaże dźwięk modelowi, i odnawia ją co 2 sekundy. Zmiana zasad ochrony lub utrata członkostwa cofa ją przy najbliższym odnowieniu. Jeśli nowe zasady dopuszczają dźwięk, bot dostaje nową zgodę i nowe zadanie.
- Po zerwaniu połączenia z węzłem nasłuch ustaje od razu. Gdy połączenie trwa, a węzeł nie odpowiada, zgoda wygasa najpóźniej po 6 sekundach. Przerwana wypowiedź przepada.
- W trybie „Tylko lokalny tekst” bot nie rozpocznie spotkania, bo żaden model nie może wtedy przyjąć dźwięku.
- Węzeł mierzy pliki modeli przed startem bota i sprawdza je ponownie przy pierwszej prośbie o zgodę. Gdy się zmieniły, odmawia. Bez pliku Silero zgodnego z wydaniem bot nie wystartuje.
- Skrót i rozmiar dźwięku podaje bot. Węzeł porównuje je z nagraniem wypowiedzi, które od niego dostaje. Dla odrzuconych fragmentów i całego nasłuchu nie ma z czym ich porównać.
- Węzeł i bot muszą pochodzić z tego samego wydania. Zakończ trwające spotkania przed aktualizacją.

### Kto mówi na spotkaniu

Program nie porównuje głosów, nie tworzy ich wzorców i nie pobiera do tego modelu. Teams przekazuje botowi jedną wspólną ścieżkę dźwięku wszystkich uczestników i dwa sygnały:

- numer źródła dźwięku, dokładny w czasie, ale bez nazwy,
- podświetlenie kafelka z nazwą uczestnika, które zapala się z opóźnieniem i gaśnie dopiero po ponad sekundzie ciszy.

Bot łączy oba z dokładnie tym fragmentem dźwięku, którego dotyczą. Wypowiedź nazywa zawsze numer źródła. Podświetlenie służy tylko do ustalenia, czyj to numer, bo świeci się jeszcze, gdy mówi już ktoś inny. Wypowiedź dostaje nazwę tylko wtedy, gdy przez cały czas słychać w niej jedno źródło, a Teams pokazał wcześniej lub w jej trakcie, do kogo ono należy. Dowodem jest co najmniej półtorej sekundy mowy jednej osoby przy jednym podświetlonym kafelku.

| Sytuacja | Zapis w transkrypcji |
| --- | --- |
| Jedna osoba, której źródło ma już ustaloną nazwę | Nazwa z Teams |
| Kilka osób naraz albo krótkie wtrącenie z innego mikrofonu | „Nieustalony mówca” |
| Zmiana mówiącego | Nowy wpis. Granica jest dokładna do około 0,4 s. Fragment krótszy niż sekunda, w którym mieszają się dwie osoby, nie ma nazwy. |
| Pierwsze krótkie zdania osoby, która wcześniej się nie odzywała | „Nieustalony mówca”, dopóki Teams nie pokaże, czyje to źródło |
| Osoba bez kafelka lub bez czytelnej nazwy, brak sygnału | „Nieustalony mówca” |
| Połączenie, w którym Teams nie podaje numerów źródeł | „Nieustalony mówca” przy każdej wypowiedzi, a nowy wpis zaczyna się dopiero po pauzie lub po 15 sekundach mowy |
| Bardzo krótka wypowiedź i zaraz po niej następna osoba | „Nieustalony mówca”, gdy w tym fragmencie przeważa następna osoba |

- Ostatnia znana nazwa nigdy nie przechodzi na następną wypowiedź, a identyfikator konta nie zastępuje nazwy.
- Nie sprawdzono, jak często Teams nie podaje numerów źródeł. Transkrypcja takiego spotkania powstaje normalnie, tylko bez nazw. Samo podświetlenie nie wystarcza, bo osoba bez kafelka albo krótkie wtrącenie trafiłyby pod nazwisko poprzedniego mówcy.
- Do końca nazwanej wypowiedzi może trafić do około 0,4 s głosu następnej osoby.
- Kilka osób przy jednym mikrofonie sali to dla Teams jeden uczestnik. Dwie osoby o tej samej nazwie są nie do odróżnienia.
- Nazwa wyświetlana nie potwierdza tożsamości, bo gość wpisuje ją sam.

**Dane z wcześniejszych wersji.** Aktualizacja nie usuwa profili ani wzorców głosu zapisanych na węźle i nie zmienia dawnych transkrypcji. Profili i wzorców program już nie odczytuje ani nie uzupełnia. Nie ma też ekranu do ich przejrzenia i usunięcia, więc ujmij je w rejestrze czynności i ustal, kiedy i jak zostaną skasowane. Dawne wpisy z roboczą etykietą zamiast nazwiska są pokazywane jako „Nieustalony mówca”. Nazwy nadane kiedyś na podstawie głosu pozostają.

### Przed włączeniem próbek i treningu

1. Ustal podstawę, zgody, termin usunięcia i osobę odpowiedzialną, a potem dopisz tę czynność do rejestru. Próbki nie mają terminu usunięcia i zostają do ręcznego skasowania. Właściciel projektu może pobrać zatwierdzone nagrania jako ZIP.
2. Na węźle, który będzie trenował, otwórz „Wersje modeli” i przypisz commit wybranemu modelowi Whisper w pozycji „ML Studio · rozpoznawanie mowy”. Bez przypisania program użyje wersji zapisanej na węźle. Gdy jej nie ma, pobierze bieżącą i zapisze jej commit w zadaniu.
3. Zainstaluj program `uv`. Za pierwszym razem pobiera on Pythona i biblioteki. Wewnętrzny serwer lustrzany PyPI musi podawać czas publikacji pakietów, bo program przyjmuje tylko wydane przed 24 lutego 2026 r.
4. Na węźle bez internetu przygotuj wcześniej model i biblioteki. `HF_HUB_OFFLINE=1` wyłącza pytania do Hugging Face, a `UV_OFFLINE=1` pobieranie bibliotek.

### Co sprawdza program i czego nie obejmuje

- Zapytanie o model zawiera nazwę publicznego repozytorium i wersję. Nagrania i teksty zostają na węźle. Ewidencja z nazwą projektu i czasem nagrania trafia na inne węzły organizacji, tak jak reszta Katalogu.
- Pliki modelu są porównywane z identyfikatorami z Hugging Face. Każde nagranie i tekst program mierzy jeszcze raz tuż przed startem, a różnica zatrzymuje trening.
- Jeden trening przyjmuje do 4096 nagrań, każde do 30 sekund.
- Stałe ziarno losowości, wersje modelu i bibliotek pozwalają powtórzyć trening. Na GPU wyniki mogą się nieznacznie różnić, bo część operacji nie ma powtarzalnego wariantu.
- Kopie robocze nagrań znikają po treningu. Jeśli węzeł przerwał pracę, usuwa je przy kolejnym przeglądzie Katalogu.
- „Usuń” kasuje nagranie i wszystkie wersje tekstu z bazy węzła. Nie zmienia kopii zapasowych ani gotowych adapterów, które mogły zachować cechy głosu. Usuń je osobno, jeśli wymaga tego żądanie osoby.
- Po aktualizacji wcześniejsze próbki same trafią do Katalogu, co przy dużym zbiorze potrwa. Dat dawnych zatwierdzeń nie zapisywano, więc historia pokaże „nieznana data”. Dawne treningi nie dostaną zadań AI.

## Ocena plików i odczyt skanów

### Jak powstaje ocena pliku

Każdy węzeł sam wpisuje do Katalogu to, co przechowuje: pliki i załączniki projektów, strony dodane do projektu, zbiory ML Studio, próbki mowy i pliki z bucketów. Pliki projektów i zbiory przegląda po każdej zmianie i co 2 minuty, strony internetowe wpisuje podczas wczytywania, a buckety przegląda według [osobnych zasad](katalog-s3-tentanas.md#pliki-s3-w-katalogu). Nie ma tu przełącznika ani wyjątków według nazwy lub folderu.

1. Program liczy skrót treści. Nowy skrót to nowa wersja z własną oceną.
2. O sposobie czytania decyduje zawartość, a nie rozszerzenie. Obsługiwane są PDF, DOCX, XLSX, PPTX, obrazy i tekst w UTF-8.
3. Detektor czyta cały wydobyty tekst. Jeśli w dokumencie są obrazy, najpierw powstaje ocena samego tekstu z powodem „Obrazy czekają na odczyt tekstu”, a po OCR ocena całości.
4. „Nie wykryto” pojawia się tylko wtedy, gdy przeczytano cały tekst i nic nie budziło wątpliwości. Każda luka daje inny stan i powód.

Praca idzie czterema niezależnymi torami: krótkie pliki, długie teksty, PDF i obrazy. Duży skan nie wstrzymuje więc zwykłych dokumentów. Pojedynczego odczytu nie da się przerwać. Gdy trwa ponad 10 minut, w dzienniku jest ostrzeżenie `a document is taking unusually long to read`.

| Limit | Wartość | Co widać po przekroczeniu |
| --- | --- | --- |
| Rozmiar pliku | 50 MiB | „Nie odczytano”, limit rozmiaru |
| Wydobyty tekst | 28 MiB | Ocena przeczytanej części z powodem „Tekst przekracza limit odczytu” |
| Plik Office | 4096 części i 64 MiB po rozpakowaniu | „Nie odczytano”, limit rozmiaru dokumentu |
| PDF | 200 stron | Ocena przeczytanych stron z powodem „Niepełny odczyt PDF” |
| Obraz | 16384 piksele na bok i 40 milionów pikseli | „Nieczytelny obraz” lub „Za duży obraz” |
| OCR jednego dokumentu | 10 minut | Ocena przeczytanej części z powodem niepełnego odczytu |

**Ponowienia.** Program sam ponawia próbę, gdy zawiodło źródło, detektor albo OCR. Pierwsza przerwa trwa 2 minuty, każda następna jest cztery razy dłuższa, najwyżej około trzech miesięcy. Innych wyników nie powtarza dla tej samej treści, detektora i OCR. Gdy OCR nie widzi w obrazie słów, zostaje „Nie udało się odczytać obrazu”. Tak samo kończy się obraz, przy którym proces trzy razy przestał działać. Osoba może wymusić nową próbę, wczytując ponownie nieodczytany plik projektu.

**Czego ocena nie obejmuje.** Zbiorów COCO wskazanych ścieżką na dysku, udziałów TentaNas, treści nagrań i filmów oraz obiektów osadzonych w plikach Office. Plik z takim obiektem dostaje powód „Sprawdź obiekty osadzone w pliku”.

### Odczyt skanów

Na macOS i iOS używany jest systemowy odczyt tekstu. Na innych systemach zainstaluj w „Serwisach” lokalny silnik „ONNX OCR (PP-OCRv5)”. Gdy go brakuje, Katalog pokazuje „Odczyt tekstu z obrazu niedostępny”. Po uruchomieniu silnika pliki wracają do kolejki. Zmiana silnika lub jego wersji zleca ponowny odczyt plików z obrazami.

Obecne przygotowanie obrazu, oznaczone `picture/2`, czyta w PNG z przezroczystością zarówno kolory, jak i warstwę przezroczystości. Dzięki temu widać też napis zlewający się z tłem. Obrazy ocenione wcześniej zostaną po aktualizacji przeczytane jeszcze raz, jeśli detektor działa. Decyzje osób pozostają, a dokumenty z samym tekstem nie wracają z tego powodu do kolejki. Zaplanuj na to czas procesora.

Każdy wynik OCR trafia do sprawdzenia. Zaplanuj czas osób weryfikujących, szczególnie przed wgraniem archiwum skanów. Skan, w którym znaleziono dane osobowe, ma stan „Wykryto dane osobowe” i też pozostaje w „Do sprawdzenia”, bo OCR mógł coś pominąć.

Ten odczyt służy tylko ocenie. Tekst skanu do wiedzy projektu czyta osobno model z aliasu `rag-parse`. „Indeksuj ponownie” uruchamia go od nowa i od nowa liczy wektory, a gdy odczytany tekst się zmienił, powstaje też nowe streszczenie. Ocena tej samej treści pozostaje, chyba że pliku wcześniej nie udało się odczytać. Skany zaindeksowane z `[ukryto]` w miejscu danych trzeba zaindeksować ponownie.

Model może pomylić litery lub zgubić akcent, nawet gdy przeczyta stronę do końca. W [próbach na Macu](wyniki-prob.md#odczyt-skanu-na-macu) „wyłącznie” zmieniło się w „wytacznie”, a „Léo” straciło akcent. Ważne nazwiska, numery i kwoty porównaj z oryginałem. Plik zaindeksowany przed aktualizacją sam się nie poprawi, a ponowny odczyt też może zawierać błędy. [Porównanie modeli OCR](wyniki-prob.md#porównanie-modeli-ocr) na fikcyjnych stronach nie uzasadnia obecnie wymiany modelu.

## Zależności zewnętrzne

| Zależność | Do czego | Bez internetu |
| --- | --- | --- |
| Hugging Face | Pobranie detektora i części modeli | Pliki przeniesione ręcznie lub serwer lustrzany |
| ONNX Runtime | Uruchomienie detektora | Musi być częścią instalacji lub obecny w systemie |
| Rejestry obrazów i pakietów | Usługi w kontenerach, AutoGluon, OCR | Przygotować obrazy wcześniej |
| Dostawcy modeli i CLI | Wyłącznie w trybie z chronionym tekstem poza węzłem | Niedostępne |

## Retencja

| Dane | Zachowanie w kodzie |
| --- | --- |
| Ewidencja zadań AI, Katalog, oba rejestry, historia zmian i dziennik eksportów | Brak automatycznego usuwania według wieku |
| Zdarzenia | 30 dni |
| Polecenia i wyniki przebiegów agentów | Domyślnie 30 dni, potem treść jest usuwana, a wpis o przebiegu zostaje |
| Audyt AI | Co najmniej 183 dni |
| Dziennik dostępu S3 | Domyślnie 30 dni |
| Wiadomości TentaBus | Domyślnie 7 dni lub 10 GiB na partycję |
| Statystyki i dziennik TentaBus | Terminy podaje [osobny opis](../BUS_RODO_STATYSTYKI_DZIENNIK.md#gdzie-leżą-dane-i-jak-długo) |

Ustal z osobą odpowiedzialną, jak długo organizacja potrzebuje ewidencji. Dopóki nie ma mechanizmu usuwania według wieku, uwzględnij jej wzrost w planie pojemności. Ręczne kasowanie wierszy psuje historię i może rozjechać węzły. Kopie zapasowe i pobrane pliki CSV wymagają własnych terminów.

## Miejsce na dysku

Nie ma przelicznika, z którego da się wyliczyć przyszły przyrost. Tabele Katalogu i ewidencji zadań w bazie testowej zajmowały około 4,94 KiB na zadanie. To [proporcja z jednej chwili](wyniki-prob.md#zajęte-miejsce), bez rejestrów, plików, modeli, dziennika WAL i Sync Ledger, więc nie mnóż jej przez planowaną liczbę zadań. Zmierz przyrost na kopii testowej.

1. W „Ustawienia”, zakładka „Magazyn danych”, zapisz rozmiary kategorii „Baza danych”, „Sync Ledger” i „Modele”.
2. Wykonaj ruch odpowiadający zwykłemu dniowi, z wgrywaniem plików i przepływami wielomodelowymi.
3. Odczytaj rozmiary ponownie i pomnóż przyrost przez planowaną liczbę dni.
4. Zrób to dla każdego węzła, bo ewidencja się replikuje.
5. Dodaj zapas na kopię sprzed migracji, zatwierdzone kopie treningowe i pliki tymczasowe.

Liczba wywołań modelu znaczy więcej niż liczba pytań. Jedno pytanie może uruchomić wyszukiwanie, sortowanie, kontrolę i odpowiedź. Na trzy pliki detektora wystarczy 1 GiB, ponieważ kod przyjmuje najwyżej 320 MiB na plik.

Pierwsze porównanie bucketów czyta w całości każdy plik do 50 MiB. Przy dużych zbiorach uruchamiaj instancje S3 kolejno i obserwuj obciążenie dysku.

## Kontrole odbiorowe

Użyj fikcyjnych osób i dokumentów. Zapisz datę, wersję, węzeł i wynik. Część kontroli pokazano na [węźle testowym](wyniki-prob.md). Była to demonstracja, więc na swojej instalacji wykonaj wszystkie.

| Kontrola | Oczekiwany wynik |
| --- | --- |
| Wgraj plik bez danych, z danymi i skan | Trzy osobne oceny, skan w „Do sprawdzenia” |
| Podmień treść pliku | Nowa wersja z własną oceną, poprzednia w historii |
| Zadaj pytanie w czacie na podstawie dokumentu | Jedno zadanie z kontem, modelem, jego wersją i użytą wersją dokumentu |
| Przejdź z zadania do Zdarzeń i z powrotem | Ten sam przebieg pod właściwym pytaniem. Uruchomione narzędzie ma tu własny krok. Sam zapis polecenia w treści odpowiedzi nie potwierdza uruchomienia. |
| Zostaw zadanie z danymi osobowymi bez celu, a potem je uzupełnij | Wpis pojawia się w „Do uzupełnienia” i znika po podaniu celu i odwołania |
| Uruchom odczyt nowego skanu i przerwij go, zanim skończy się ocena pliku. Inne zadanie z oceną „Nie” wykonaj na pliku, który potem oznaczysz ręcznie jako dane osobowe. | Oba zadania mają „Tak”, źródło „Metadane użytej wersji” i datę oceny. Bez celu są w „Do uzupełnienia” i w CSV z tym filtrem. |
| Dodaj czynność i naruszenie, a potem zmień oba wpisy | Historia pokazuje osobę, czas i zmianę |
| Usuń dostęp osobie odpowiedzialnej za aktywną czynność | Wpis jest w „Tylko z brakami” i nie da się go wskazać w nowym zadaniu |
| Porównaj filtr z CSV | Plik obejmuje wszystkie strony wyniku |
| Zleć pracę przez addon, a potem otwórz zadanie sprzed aktualizacji | Pierwsze pokazuje osobę jako inicjatora i addon jako wykonawcę. Drugie ma „Nie zapisano przy tej próbie” i puste kolumny wykonawcy w CSV. |
| Usuń konto lub plik użyty w zadaniu i otwórz jego kartę | Nazwa albo opis „niedostępne”, bez identyfikatora poza danymi technicznymi |
| Znajdź w Zdarzeniach przepływ po nazwie i po nazwie jego bloku | Lista obejmuje przebiegi ze wszystkich stron, tylko z zakresu danego konta |
| Ustaw bardzo niski limit długości odpowiedzi i poproś o pismo do osoby z wiadomości | Jeśli odpowiedź urwie się w znaczniku, użytkownik nie widzi jej fragmentu, a działa [opisana reakcja](#urwany-znacznik-i-odmowa-bez-podanego-powodu) |
| Cofnij prawo osobie, która ma otwartą kartę, formularz i trwający eksport | Bez przeładowania strony znikają dane i formularz, eksport zostaje przerwany, a osoba widzi komunikat o ograniczeniu uprawnień. Następna operacja jest odrzucona. |
| Nadaj dodatkowe prawo osobie, która wypełnia formularz | Formularz zostaje, a widok proponuje „Odśwież” |
| Zadaj pytanie, przy którym agent zleca sub-agentowi pracę na projekcie. Uruchom węzeł ponownie, odbierz osobie dostęp do projektu, a potem go przywróć. | Bez dostępu lista i szczegóły przebiegu podają powód zamiast zlecenia i wyniku, a wyszukiwanie słowa ze zlecenia nic nie znajduje. Po przywróceniu treść wraca. Administrator nie widzi jej w żadnym z tych stanów. |
| Wyłącz konto osoby z otwartą sesją | Dane chronione znikają z ekranu |
| Zaloguj konto innej organizacji | Brak obcych wpisów i nazw |
| Usuń przypisanie wersji usługi testowej | Wywołanie zatrzymane przed wysłaniem treści |
| Podstaw testowego odbiorcę i wyślij tekst w trybie chronionym | Odbiorca zapisuje znaczniki w miejscu wykrytych danych |
| Powtórz to z modelem na tym samym węźle | Model dostaje znaczniki, a czat pokazuje przywrócone dane |
| Wyślij z API listę dwóch tekstów, powtórz ją i zamień kolejność | Dwa pierwsze wywołania mają jedną wersję, trzecie następną |
| Wklej dokument do wiadomości | Zadanie z oznaczeniem danych osobowych, bez wpisu w Katalogu |
| Dołącz w czacie plik bez danych i plik z danymi, a potem zadaj drugie pytanie bez plików | Dwa wpisy „Plik z czatu” z osobnymi ocenami. Oba zadania wskazują te same dwie wersje. |
| Na karcie „Plik z czatu” kliknij „Porównaj z plikiem” i wybierz ten sam plik, a potem kopię ze zmienionym znakiem | „Ta sama treść”, a potem „Inna treść”. Przeglądarka nie wysyła wybranego pliku. |
| Dołącz plik z nazwiskiem w nazwie | Nazwiska nie ma w Katalogu, w dzienniku ani w treści odebranej przez model |
| Dołącz 6 plików, plik większy niż 256 KB, pusty i binarny | Odmowa z powodem, model nieużyty |
| Wgraj przezroczysty PNG z napisem w kolorze tła | Odczytany tekst i wynik w „Do sprawdzenia” |
| Zatrzymaj model w połowie odczytu skanu PDF | Błąd całego pliku, bez tekstu ze stron już przeczytanych |
| Ustaw agentowi czytającemu strony limit 50 tokenów i dodaj skan gęstej strony | Błąd pliku i wywołanie modelu ze stanem „Błąd”. Po przywróceniu limitu cała strona. |
| Na Macu wdroż „PaddleOCR (MLX)”, wskaż go w aliasie `rag-parse` i dodaj skan PDF | Tekst wszystkich stron, z widocznymi nazwiskami i adresami zamiast `[ukryto]`. Porównaj go z oryginałem, bo pojedyncze litery mogą się różnić. Każde wywołanie „Odczyt dokumentu” ma model, skrót jego plików, wersję pliku i numer strony. |
| Użyj „Indeksuj ponownie” na skanie, którego tekst i streszczenie mają `[ukryto]` | Pełny tekst w indeksie, a po chwili nowe streszczenie w imieniu osoby, która zleciła indeksowanie |
| Powtórz „Indeksuj ponownie” na tym samym skanie | Nowe wywołania odczytu stron. Jeśli tekst wyszedł taki sam, brak nowego wywołania modelu do streszczenia. |
| Powtórz to w trybie „Tylko lokalny tekst” | Odmowa, zanim silnik dostanie obraz |
| Oceń obraz przed aktualizacją, a po niej poczekaj na kolejkę | Nowa ocena w historii, wcześniejsza decyzja osoby bez zmian |
| Skieruj treść do niepodłączonego „do oceny” i „blokada” | Przepływ zatrzymany, brak treści w dalszych blokach |
| Ustaw w publikacji temat spoza profilu | Ostrzeżenie w edytorze i odmowa przy wysyłce |
| Wyłącz konto autora zadania harmonogramu i poczekaj na jego porę | Przebieg z błędem, model nieużyty |
| Kliknij „Uruchom teraz” na innym aktywnym koncie | Inicjatorem jest osoba, która kliknęła |
| Uruchom trening ze starszą usługą AutoGluon i starszą usługą LLM | Trening zatrzymany, brak danych w dzienniku usługi |
| Wytrenuj ten sam zbiór silnikiem wbudowanym i AutoGluon | Osobne wywołania modeli w obu zadaniach. W AutoGluon także modele nieudane |
| Odłącz usługę AutoGluon w trakcie uczenia | „Wynik nieznany” dla otwartego modelu i całego treningu |
| Wyłącz regułę topiku | Publikacja wstrzymana, brak oryginału w topiku |
| Spróbuj trenować na oryginale mimo profilu | Trening zatrzymany z prośbą o wybór kopii |
| Zatrzymaj węzeł w trakcie zadania | Po starcie widoczny „Wynik nieznany”. Dostrajanie LLM, które prowadzi inny węzeł, pozostaje w toku i dostaje rzeczywisty wynik. |
| Rozłącz i połącz dwa węzły | Brak podwójnych zadań po synchronizacji |
| Odtwórz kopię na osobnej maszynie | Rejestry, historia i pliki są czytelne |

Dokładniejsze próby dla każdej drogi do modelu podaje [mapa ścieżek ML](pokrycie-ml.md#3-jak-rozliczyć-wynik), a dla ochrony treści [projekt ochrony](ochrona-ai-bus-trening.md#próby-które-muszą-przejść-przed-włączeniem).

**Usługi na GPU.** W obecnym środowisku nie da się wykazać, że ewidencja obejmuje wszystkie zadania usług wymagających GPU. Na docelowym sprzęcie porównaj identyfikatory prób zapisane przez usługę z identyfikatorami w ewidencji. Do tego czasu traktuj ten zakres jako niepotwierdzony.

**Jakość wykrywania.** Zmierz ją według sekcji [Pomiar na własnym zbiorze](#pomiar-na-własnym-zbiorze). Od wyniku uzależnij włączenie trybu wysyłającego tekst poza węzeł.

### Pomiar na własnym zbiorze

Program [measure.rs](../../tentaflow-privacy/examples/measure.rs) uruchamia ten sam detektor i te same podmiany co TentaFlow, a wynik porównuje z oznaczeniami przygotowanymi przez ludzi. Sprawdza oba [warunki odbioru](ochrona-ai-bus-trening.md#dwa-niezależne-warunki-odbioru), czyli co najmniej 99,5% w pełni chronionych wiadomości i zero zmian poza danymi osobowymi. Pomiar odbywa się lokalnie, a raport nie zawiera treści wiadomości.

**Przygotuj zbiór**

- Zbierz własne typy pism i wiadomości z fikcyjnymi danymi. Dodaj teksty bez danych osobowych, na przykład z numerami części, kwotami i datami umów.
- Nie używaj tekstów, na których dobierano reguły, ani przykładów z ich testów. Zbiór, na podstawie którego poprawiono reguły, przestaje być niezależny.
- Oznaczenia powinny przygotować dwie osoby, każda osobno. Spory rozstrzygnijcie przed uruchomieniem pomiaru.

Plik ma format JSONL w UTF-8, z jedną wiadomością w wierszu i bez pustych wierszy.

```jsonl
{"text":"Zgłoszenie złożyła Żaneta Próbna, tel. 600 100 200.","spans":[[19,32,"osoba"],[39,50,"telefon"]]}
{"text":"Łącznie dostarczono 12 krzeseł i 3 stoły.","spans":[]}
```

- `text` to cała wiadomość w postaci, w jakiej trafiłaby do kontroli, a nie wybrane zdanie.
- `spans` to lista fragmentów z danymi osobowymi. Każdy ma początek, koniec i opcjonalny opis, którego program nie ocenia. Wiadomość bez danych ma pustą listę.
- Pozycje liczą znaki Unicode od zera, a znak na pozycji końcowej już nie należy do fragmentu. W przykładzie zakres 19-32 to „Żaneta Próbna”, a 39-50 to „600 100 200”. W bajtach byłyby to 23-38 i 45-56, dlatego licznik bajtów da błędne oznaczenia. Zakres sprawdzisz w Pythonie wyrażeniem `text[19:32]`.
- Zakresy podaj w kolejności występowania, bez nakładania.
- Całą wartość obejmij jednym zakresem, razem ze spacjami i kreskami w środku. Etykietę, przecinek po wartości i „r.” po dacie zostaw poza nim.

**Uruchom pomiar**

Polecenie wydaj w głównym katalogu repozytorium.

```bash
DETEKTOR="/ścieżka/do/katalogu-modeli/models--bardsai--eu-pii-anonimization-multilang-v2/snapshots/07a9a69b0d75c551f5f9450b290f864bfc7dfb51"
ORT="native-libs/macos-arm64/lib-dynamic/libonnxruntime.dylib"
ZBIOR="/ścieżka/do/zbioru.jsonl"

cargo run --locked --quiet --release -p tentaflow-privacy --example measure -- "$DETEKTOR" "$ORT" "$ZBIOR"
echo "status $?"
```

Kolejność argumentów jest stała.

1. **Katalog detektora.** Wskaż katalog, w którym bezpośrednio leży `config.json`. Układ i miejsce opisuje [instalacja bez internetu](#instalacja-bez-internetu), a po instalacji przyciskiem są takie same.
2. **ONNX Runtime.** Podaj plik biblioteki, a nie jej katalog. Po zbudowaniu bibliotek natywnych znajdziesz ją w `native-libs/<platforma>/lib-dynamic/`. Na macOS jest to `libonnxruntime.dylib`, na Linuksie `libonnxruntime.so`, a w Windows `onnxruntime.dll`.
3. **Zbiór.** Wskaż plik JSONL.

**Odczytaj raport**

Raport to jeden wiersz JSON na standardowym wyjściu. Pola z tabeli podają liczbę wiadomości, a nie fragmentów. Ta sama wiadomość może wystąpić w kilku z nich. Każda jest sprawdzana w pseudonimizacji i anonimizacji, a problem w jednym trybie wystarczy, by ją policzyć.

| Pole | Co oznacza | Wpływ na wynik |
| --- | --- | --- |
| `complete_auto_positive` | Wszystkie oznaczone dane ukryto bez udziału człowieka | Tylko te wiadomości liczą się jako chronione |
| `missed` | W oznaczonym fragmencie został odsłonięty choć jeden znak. Liczy się też przecinek, kreska, ukośnik i nawias, a odstęp nie. | Błąd ochrony |
| `outside_pii` | Podmieniono coś poza oznaczeniami, choćby spację lub kropkę | Jedna taka wiadomość wyklucza zaliczenie |
| `actual_mismatch` | Naruszono integralność bajtową. Wynik różni się od źródła czymś więcej niż zgłoszonymi podmianami albo ma błędny znacznik. | Jedna taka wiadomość wyklucza zaliczenie, a przy danych osobowych jest też błędem ochrony |
| `review`, `blocked` | Wiadomość wstrzymano, bo wymaga oceny człowieka albo detektor zgłosił błąd. Podmian wtedy nie ma. | Zależy od obecności danych, jak w dwóch kolejnych wierszach |
| `positive_not_automatic` | Wstrzymane wiadomości z danymi | Każda jest błędem ochrony |
| `negative_not_automatic` | Wstrzymane wiadomości bez danych | Nie zmienia wyniku, więc oceń tę liczbę osobno |

Program oblicza warunek w ten sposób.

```text
failures                = positive - complete_auto_positive
allowed_failures        = positive / 200, zaokrąglone w dół
coverage_percent        = 100 * complete_auto_positive / positive
integrity_pass          = outside_pii == 0 i actual_mismatch == 0
observed_threshold_pass = positive > 0 i failures <= allowed_failures i integrity_pass
```

Przy mniej niż 200 wiadomościach z danymi nie może być ani jednego błędu. `coverage_percent` nie uwzględnia zbędnych zmian, dlatego 100% w tym polu nie oznacza jeszcze zaliczenia.

| Status procesu | Znaczenie |
| --- | --- |
| 0 | `observed_threshold_pass` ma wartość `true` |
| 1 z raportem | Pomiar się zakończył, ale warunek nie jest spełniony |
| 1 bez raportu | Błąd plików, detektora lub oznaczeń. Komunikat o oznaczeniach podaje numer rekordu bez jego treści. |
| Inny | Najczęściej błąd kompilacji zgłoszony przez Cargo |

**Uważaj na te pułapki**

- Dwa wiersze przykładu sprawdzają tylko format i uruchomienie. Niczego nie mówią o skuteczności.
- Wynik dotyczy użytego zbioru. Przy losowym doborze dopiero około 600 wiadomości z danymi bez żadnego błędu pozwala twierdzić z 95% ufnością, że skuteczność wynosi co najmniej 99,5%.
- Razem z raportem zapisz pola `profile` i `revision`. Po zmianie reguł lub modelu powtórz pomiar, bo wcześniejszy wynik nie przechodzi na nową wersję.
- Program czyta wyłącznie pole `text`. Nagłówki i klucze TentaBus, schematy JSON i XML, załączniki oraz odczyt skanów wymagają osobnych prób.

**Odpowiedź LLM nie jest miarą ochrony.** Jeśli model nie powtórzył nazwiska, mógł je mimo to otrzymać. Jeśli nazwisko widać w odpowiedzi, mógł je przywrócić węzeł w miejscu znacznika albo model mógł je wymyślić. Kompletność oceniaj więc na całej wiadomości po ukryciu danych, a przed wysłaniem do modelu. W czacie obejmuje to też wcześniejsze wypowiedzi, instrukcje i wyniki narzędzi. Wierność bajtowa również dotyczy tylko tej wiadomości, ponieważ model może dowolnie sformułować odpowiedź.

## Typowe blokady

| Objaw lub kod | Przyczyna | Co zrobić |
| --- | --- | --- |
| `model_version_required` | Usługa bez wersji | Przypisz wersję w „Wersje modeli” |
| `model_version_conflict` | Usługa podaje inną wersję niż przypisana albo dwa węzły jednego treningu mają różne commity | Ustal, co zmieniono, i popraw przypisanie |
| `local_only` | Model na innym węźle lub u dostawcy | Uruchom model lokalnie albo świadomie zmień tryb |
| `access_denied` | Konto wyłączone, brak członkostwa lub prawa | Sprawdź konto i organizację. Zadanie [harmonogramu](#harmonogram) załóż od nowa na innym koncie. |
| `classifier_unavailable`, `inspection_unavailable` | Detektor nie działa | Sprawdź pliki, prawa odczytu i ONNX Runtime, potem kliknij „Zainstaluj detektor” |
| `unsupported_format`, `binary_input` | Treści nie da się sprawdzić jako tekstu | Podaj tekst lub użyj modelu lokalnego w odpowiednim trybie |
| `chat attachment 2 refused (binary)` i podobne | Serwer odrzucił plik o podanym numerze: `too_big`, `binary`, `empty` albo `name`. `limit` oznacza więcej niż 5 plików. | Popraw plik i wyślij wiadomość ponownie |
| `unapproved_binary` | Obraz, nagranie lub strona miały trafić poza węzeł albo tryb ich nie dopuszcza | Użyj modelu na tym węźle i sprawdź tryb |
| `unhandled_refusal` | Odmowa w pętli przepływu nie doprowadziła do wyniku rundy | Doprowadź „do oceny” i „blokada” do końca pętli albo przenieś blok ochrony przed pętlę |
| `invalid_or_expired_marker` | Minął czas na przywrócenie danych lub odpowiada inny model | Ustaw ten sam model, sprawdź czas w bloku i powtórz operację |
| `malformed_marker` | W tekście jest niepełny znacznik ukrytych danych, najczęściej na końcu urwanej odpowiedzi | Powtórz z krótszą odpowiedzią, potem sprawdź [limit długości](#urwany-znacznik-i-odmowa-bez-podanego-powodu) |
| `unspecified_refusal` | Odmówił drugi węzeł, ale jego powodu nie przekazano | Odczytaj powód w [dzienniku tamtego węzła](#urwany-znacznik-i-odmowa-bez-podanego-powodu) |
| `release_target_mismatch` | Publikacja w inne miejsce niż w profilu | Wybierz zatwierdzoną instancję i temat |
| `release_not_approved` | Profil niezatwierdzony lub zmieniony | Sprawdź profil i zatwierdź go ponownie |
| `service_outdated` | Stara usługa treningowa | Zaktualizuj ją w „Serwisach” i przypisz wersję |
| `use_training_copy` | Trening wskazuje oryginał | Wybierz zatwierdzoną kopię |
| `training_review_expired` | Zmienił się zbiór lub ustawienia albo w trakcie treningu wyłączono profil ochrony kopii | Przygotuj kopię ponownie |
| `training_copy_unchecked` | Zatwierdzona kopia czeka na sprawdzenie treści | Poczekaj. Jeśli stan trwa, sprawdź detektor i obciążenie węzła. |
| `training_copy_undecided` | Sprawdzenie kopii nie dało pewnego wyniku: odczyt częściowy, wynik niejednoznaczny lub błąd | Sprawdź detektor i powód na karcie kopii w Katalogu. Osoba z prawem weryfikacji może wykluczyć dane osobowe. |
| `training_copy_detected` | Detektor znalazł w kopii dane osobowe, przed treningiem lub w jego trakcie | Popraw zbiór źródłowy lub profil i przygotuj nową kopię. Przy pomyłce detektora osoba z prawem weryfikacji może wykluczyć dane osobowe. |
| `training_copy_confirmed` | Osoba z prawem weryfikacji potwierdziła dane osobowe w kopii, przed treningiem lub w jego trakcie | Popraw zbiór źródłowy lub profil i przygotuj nową kopię. Potwierdzenie zapisane przez pomyłkę może zmienić tylko osoba z prawem weryfikacji. |
| `nobody could check whether the training data may still be used` | W trakcie dostrajania LLM nie dało się odczytać oceny kopii. Trening zatrzymano bez modelu. | Sprawdź w dzienniku węzła zlecającego błąd bazy danych i wolne miejsce, potem uruchom trening ponownie |
| `node treningowy nieosiągalny - trening przerwany` | Drugi węzeł nie odpowiadał przez 60 minut albo po restarcie nie zna tego treningu | Sprawdź połączenie mesh i usługę treningową na tamtym węźle, bo może jeszcze pracować. Potem uruchom trening ponownie. |
| Topik nie przyjmuje wiadomości | Wyłączona reguła, zły format lub brak detektora | Sprawdź kartę „Anonimizacja przed zapisem” |
| „Lista niepełna” | Brakuje zmian z innego węzła | Sprawdź połączenia mesh i wersje węzłów |
| Pliki długo mają stan „Oczekuje” | Kolejka lub brak detektora | Sprawdź detektor i obciążenie, a potem powód na karcie pliku |
| `the model did not read the whole page` | Model przerwał odczyt strony, a powód jest na końcu komunikatu. Najczęściej to limit tokenów (`it reached the token limit`). | Zwiększ „Maks. tokenów odpowiedzi” agenta czytającego strony albo limit w bloku „Parsowanie strony (VLM)”. Blok „Parsuj dokument (VLM)” i odczyt przez dodatek mają stały limit 8192 tokenów. Tam, i gdy większy limit nie pomaga, użyj innego modelu lub dodaj go jako kolejny w aliasie. Przy `it did not report that it finished` zaktualizuj usługę modelu. Nemotron Parse zgłasza limit także po przerwanym powtórzeniu lub niedomkniętym fragmencie; przyczyna jest w dzienniku usługi. |
| `document parser ... is not loaded` | Usługa „PaddleOCR (MLX)” jest zatrzymana, jeszcze się ładuje albo jej miejsce w pamięci zajęło drugie wdrożenie tego silnika. | Uruchom ją ponownie w „Serwisach”. Trzymaj jedno wdrożenie na węzeł. |
| „PDF ma więcej stron niż limit 200” | Przepływ, projekt lub dodatek miał przeczytać cały dokument, a ten jest za długi | Podziel plik. Jeśli wystarczy początek, wpisz mniejszą liczbę w polu „Maks. stron” bloku „Rasteryzacja PDF”. |
| Zapis ustawień odrzucony | Ktoś zmienił je w międzyczasie | Odśwież stronę i nanieś zmianę ponownie |

Wyłączenie ochrony tylko po to, by odblokować pracę, wymaga decyzji osoby odpowiedzialnej za dane.

### Gdzie znaleźć kod

Użytkownik panelu widzi zdanie, nie kod. Kod jest w dzienniku węzła, który odmówił: wpis `model call stopped by data protection` z polem `reason`. Program korzystający z API dostaje go w polu błędu jako `data_protection.<kod>`. Jeśli odpowiedź była strumieniowa, kod przychodzi jako błąd w strumieniu, bo status HTTP został wysłany wcześniej.

### Urwany znacznik i odmowa bez podanego powodu

**`malformed_marker`**

Znacznik ma postać `[[TF_RODZAJ_24 znaki]]`. Gdy model skończy odpowiedź w jego środku, program nie wie, co miało tam stać, i nie wydaje żadnej części odpowiedzi. To zatrzymanie, a nie wyciek.

| Kto | Co widzi |
| --- | --- |
| Użytkownik | „Ochrona danych zatrzymała operację, bo oznaczenie ukrytych danych w treści jest niepełne. Najczęściej model urwał odpowiedź w połowie. Spróbuj ponownie albo poproś o krótszą odpowiedź.” |
| Operator, urwana odpowiedź | W zadaniu AI „Kontrola odpowiedzi” ma „Zablokowano”, a wywołanie modelu „Błąd” |
| Operator, uszkodzony tekst wejściowy | „Ochrona wejścia” i wywołanie modelu mają „Zablokowano”. Model nie dostał treści. |
| Program przez API | HTTP 422 i `data_protection.malformed_marker` |

1. Poproś o powtórzenie z krótszą odpowiedzią albo podział zadania.
2. Jeśli problem wraca, zwiększ albo wyczyść limit długości. W agencie jest to „Maks. tokenów odpowiedzi”, w bloku modelu „Limit tokenów odpowiedzi”, a w API pole `max_tokens`. Puste pole oznacza pełny budżet modelu. Sprawdź też, czy usługa modelu nie ma własnego, niższego limitu.
3. Gdy zatrzymane zostało wejście, znajdź w nim niepełny fragment `[[TF_`, na przykład wklejony ze starej odpowiedzi, i usuń go.
4. Jeśli przy zapasie długości jeden model stale psuje znaczniki, użyj innego modelu i zgłoś problem z krokami na fikcyjnych danych.

**`unspecified_refusal`**

Kod pojawia się tylko wtedy, gdy model działa na innym węźle mesh. Tamten węzeł odmówił, ale jego powód nie należy do listy kodów, które węzły sobie przekazują, albo nie dotarł. TentaFlow nie przesyła wtedy kodu ani komunikatu, żeby nie ujawnić szczegółów tamtego węzła. Nie oznacza to awarii.

| Kto | Co widzi |
| --- | --- |
| Użytkownik | „Ochrona danych zatrzymała tę operację. O powód zapytaj osobę, która nią zarządza.” |
| Operator, węzeł zlecający | Wywołanie modelu ze stanem „Błąd”. Węzeł modelu jest w „Danych technicznych wywołania”. |
| Operator, węzeł z modelem | W dzienniku o tej samej porze wpis `model call stopped by data protection` z właściwym kodem w polu `reason` |
| Program przez API | HTTP 422 i `data_protection.unspecified_refusal` |

1. Zanotuj godzinę i węzeł z karty zadania.
2. Odczytaj `reason` w dzienniku tamtego węzła i postępuj według tabeli powyżej.
3. Jeśli wpisu nie ma, sprawdź, czy oba węzły pochodzą z tego samego wydania i mają zsynchronizowane konta, organizację, ustawienia ochrony i wersje modeli.
4. Nie ponawiaj w pętli i nie zmieniaj trybu ochrony, dopóki nie znasz powodu.

## Kopia i przywracanie

### Co kopiować

Zatrzymaj węzeł i skopiuj razem kategorie „Baza danych”, „Sync Ledger”, „Nagrania i bloby”, „Dane addonów” i „Klucze” z „Magazynu danych”. Dołącz konfigurację, katalogi projektów oraz wolumeny S3 i dane TentaBus, jeśli leżą osobno. Bez kluczy części zapisanych sekretów nie da się odczytać. Kopia zawiera dane osobowe i klucze, więc zaszyfruj ją i ogranicz dostęp. Modele można pobrać ponownie.

### Po awarii

| Sytuacja | Postępowanie |
| --- | --- |
| Nagłe wyłączenie węzła | Uruchom go ponownie. Otwarte próby dostaną „Wynik nieznany”, poza [dostrajaniem LLM na innym węźle](pokrycie-ml.md#treningi-danych-tabelarycznych), które jest dalej nadzorowane. Kolejka ocen odtworzy się z Katalogu. Przed powtórzeniem zadania sprawdź, czy odbiorca nie wykonał już pracy. |
| Przerwana migracja | Zachowaj dziennik i kopię uszkodzonego stanu. Uruchom tę samą wersję ponownie. Jeśli błąd wraca, odtwórz kopię. |
| Powrót do starszej wersji | Zatrzymaj wszystkie węzły i odtwórz komplet danych sprzed aktualizacji, w tym wolumeny S3. Dopiero potem uruchom stary program. |
| Uszkodzony detektor | Usuń z katalogu modeli cały folder `models--bardsai--eu-pii-anonimization-multilang-v2` i zainstaluj detektor ponownie. |
| Utrata jednego węzła mesh | Sprawdź, jakie dane mają pozostałe. Stary obraz TentaBus wymaga kroków z [poradnika trwałości](../BUS_TRWALOSC_ZAPISU_ADMIN.md#node-przywrócony-ze-starego-obrazu-dysku). |
| Pełny dysk | Zwolnij miejsce poza katalogami danych albo przenieś kategorię w „Magazynie danych”. Plików baz nie kasuj. |

Po odtworzeniu powtórz kontrolę logowania, praw, jednego zadania AI, eksportu i oceny nowego pliku. Zadania wykonane po dacie kopii trzeba ustalić z innych źródeł.

## Co przygotować do zgłoszenia problemu

Podaj wersję programu, system, rolę węzła, godzinę, kod blokady i kroki powtórzone na fikcyjnych danych. Usuń z załączników treść dokumentów, nazwiska, klucze i adresy wewnętrzne. Nie włączaj szczegółowych dzienników HTTP na produkcji, bo mogą zapisać tokeny z adresów.

## Zakres otwarty

- Pliki udostępniane przez TentaNas nie trafiają do Katalogu. Możliwości opisuje [analiza TentaNas](katalog-s3-tentanas.md#tentanas-co-można-objąć-odpowiedzialnie).
- Zadania sprzed aktualizacji nie są odtwarzane w ewidencji, a próby sprzed migracji 248 nie mają wykonawcy.
- PDF dłuższy niż 200 stron nie trafi do modelu ani do wiedzy projektu w całości. TentaFlow odrzuca taki plik, więc trzeba go podzielić.
- Zbiory COCO wskazane ścieżką na dysku nie mają oceny w Katalogu.
- [Zgoda na nasłuch i ewidencja modeli bota spotkań](#zgoda-na-nasłuch-bota) wymagają próby na prawdziwym spotkaniu.
- [Ustalanie mówiącego](#kto-mówi-na-spotkaniu) wymaga próby na spotkaniu, osobno z numerami źródeł i bez nich.
- Profile głosu zapisane przez wcześniejsze wersje nie mają terminu ani ekranu usunięcia.
- Trening Whisper LoRA na GPU i ponowny trening z tymi samymi danymi wymagają próby odbiorowej.
- Dokument wklejony do wiadomości nie ma wersji w Katalogu.
- Po zmianie wersji detektora przebudowa grafu wiedzy może odmówić dla pliku z danymi osobowymi z komunikatem o wektorach z innego modelu. Zindeksuj wtedy plik ponownie.
- [Pliki dołączone w czacie](#pliki-dołączone-w-czacie) sprawdzono w przeglądarce na [dwóch małych dokumentach](wyniki-prob.md#czat-z-dwoma-plikami). Limity, odmowy i nazwy z danymi osobowymi wymagają kontroli odbiorowej.
- Detektor nie ocenia obrazów ani nagrań przekazanych wprost do modelu.
- AutoGluon i dostrajanie LLM wymagają próby z panelu na docelowym systemie, także w Dockerze, jeśli będzie używany. Dotąd wykonano tylko [testy na macOS](wyniki-prob.md#trening-z-prawdziwymi-usługami).
- Kreator kopii treningowej nie obsługuje zbiorów obrazów.
- Migracje na bazach produkcyjnych, kompletność na GPU i jakość detektora na rzeczywistych pismach wymagają osobnych prób. Dotyczy to każdego zestawu reguł, także obecnego.
- Spełnienie całej SWZ wymaga oceny pełnych dokumentów i odbioru na docelowej instalacji.
