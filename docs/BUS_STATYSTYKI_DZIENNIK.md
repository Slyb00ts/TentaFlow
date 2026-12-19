# TentaBus: statystyki ruchu i dziennik komunikatów

Dokument dla administratorów. Opisuje dwie funkcje TentaBus z etapu TB-05:

1. **Statystyki ruchu** (zakładka „Statystyki” w konsoli TentaBus): co jest
   liczone, gdzie leży, jak długo, jak je czytać, eksportować i monitorować.
2. **Dziennik komunikatów**: wykaz przyjętych wiadomości (metadane, opcjonalnie
   treść) zapisywany poza TentaBus, w PostgreSQL albo w pliku SQLite.

Opisane jest to, co jest w kodzie i w interfejsie w dniu pisania; napisy z
ekranów są cytowane dosłownie. Tego, co już opisano w `docs/BUS_MOSTKI.md`
(schemat wspólnej bazy, skrypty SQL, odmowy `TFS01` - `TFS03`, aktualizacja
wersji mieszanych, szablon Zabbix), tu się nie powtarza, tylko wskazuje
właściwy rozdział. Dane osobowe w statystykach i w dzienniku, ich widoczność i
usuwanie opisuje osobna nota: `docs/BUS_RODO_STATYSTYKI_DZIENNIK.md`.

Spis:

- [Statystyki ruchu](#statystyki-ruchu)
- [Dziennik komunikatów](#dziennik-komunikatów)
- [Monitorowanie w Zabbix](#monitorowanie-w-zabbix)
- [Aktualizacja klastra](#aktualizacja-klastra)
- [Znane ograniczenia](#znane-ograniczenia)

---

# Statystyki ruchu

## Co jest liczone

Każdy node liczy ruch, który sam obsłużył, w pamięci procesu, w koszykach
minutowych. Licznik nie czyta treści wiadomości: zapisuje liczby i nazwy
(tematów, odbiorców, przepływów, kroków, mostków). Wyniki to:

- **liczba wywołań**, **rekordów** i **błędów**,
- **bajty** (rozmiar samej treści, bez klucza i nagłówków),
- **rozkład rozmiarów** i **rozkład czasu** w postaci histogramów, które da się
  sumować między nodami i minutami. Dzięki temu p50, p95 i p99 po złączeniu
  nodów i godzin są liczone z rozkładu, a nie uśredniane.

Rodzaje ruchu (zakładki w ekranie „Statystyki”):

| Zakładka | Co oznacza jedna pozycja | Czas liczony od - do |
| --- | --- | --- |
| Topiki | wywołanie = jedna przyjęta paczka rekordów | przyjęcie żądania - potwierdzenie zapisu |
| Subskrypcje | dostarczenie = jedna paczka wydana odbiorcy | wydanie - potwierdzenie |
| Odczyt pull | odczyt przez REST albo przez dodatek | cały odczyt |
| Przepływy | uruchomienie = jedno wykonanie przepływu | całe trwanie |
| Kroki przepływu | wykonanie = jeden przebieg jednego kroku | trwanie samego kroku |
| Mostki | przeniesienie = jedna paczka wysłana na zewnątrz albo odebrana | wysyłka lub odbiór |

Pomiar jest liczony na nodzie, który przyjął ruch (publikacja) albo wykonał
pracę (dostarczenie, przepływ, krok, mostek). Przy temacie z kilkoma nodami
suma jest więc dopiero w konsoli, która pyta wszystkie nody (patrz niżej).

**Dokładność.** Histogram czasu to skala logarytmiczno-liniowa w mikrosekundach
(241 przedziałów, błąd względny najwyżej 6,25%). Histogram rozmiaru ma 33
przedziały będące potęgami dwójki, więc percentyle rozmiaru to oszacowanie
górą przedziału, obcięte do zmierzonego maksimum. Percentyle czasu też są
obcinane do zmierzonego maksimum.

**Koszt.** Bramka kosztu: około 570 instrukcji na rekord (+0,25%) w pomiarze
instrukcji. Pomiar czasu zegarowego na maszynie testowej był zaszumiony i jest
na liście dalszych prac (rozdział „Znane ograniczenia”).

**Limit cech.** Licznik trzyma najwyżej 10 000 osobnych kluczy (temat,
odbiorca, przepływ, krok, mostek). Nadmiar jest liczony pod nazwą „Pozostałe”
(`__other`), żeby nikt nie zapełnił pamięci nazwami; rośnie wtedy licznik
`tentaflow_traffic_stats_overflowed_total` (Zabbix).

## Gdzie to leży

Każdy node zapisuje statystyki najpierw w **swoim pliku** `traffic-stats.db`
(SQLite, tryb WAL, tabele `traffic_minute` i `traffic_hour`). Dalej są dwa
tryby; wybiera się go w „Statystyki” → „Ustawienia” (klucz `stats.storage`):

| Tryb | Gdzie leży historia | Co widać, gdy node jest wyłączony |
| --- | --- | --- |
| „Lokalnie na każdym nodzie (plik SQLite)” (domyślnie) | w pliku każdego noda; konsola łączy je przy odczycie | dane wyłączonego noda są niedostępne, dopóki nie wróci |
| „Wspólna baza PostgreSQL” | w jednej bazie, w schemacie wybranego mostka dziennika; plik noda jest 48-godzinnym buforem | cała historia, także nodów, które teraz nie działają |

W trybie PostgreSQL wysyłka (shipper) przenosi **pełne** koszyki co kilka
sekund (po 5 s od zamknięcia koszyka) i zapisuje je jako `ON CONFLICT DO NOTHING`
z zapisanym postępem, więc powtórzenie niczego nie podwaja. Gdy baza nie
odpowiada, wiersze czekają w pliku; po powrocie bazy idą dalej. Bufor mieści
48 godzin minut: dłuższa przerwa kończy się utratą najstarszych minut
(alarm `buffer_overrun`), godziny zostają.

Połączenie to **ten sam mostek dziennika komunikatów**, który ma PostgreSQL:
szyfrowanie TLS i hasło są już w nim zapisane. W oknie ustawień wybiera się
„Połączenie PostgreSQL”; kto nie ma takiego mostka, najpierw dodaje go w
zakładce „Mostki” (rodzaj „Dziennik komunikatów”, PostgreSQL). Statystyki
trafiają wtedy do tabel `<schemat>.traffic_minute` i `<schemat>.traffic_hour`
(partycje dzienne). Szczegóły schematu, trybów `managed` i `external`, skryptu
SQL i odmów: [Statystyki ruchu we wspólnym PostgreSQL](BUS_MOSTKI.md#statystyki-ruchu-we-wspólnym-postgresql)
i [Skrypt trybu zewnętrznego](BUS_MOSTKI.md#skrypt-trybu-zewnętrznego).

Ustawienie dotyczy wszystkich nodów. Przełączenie na PostgreSQL wysyła też
wiersze, które nody mają już w plikach, więc historia jest ciągła. Powrót na
SQLite zostawia dane w bazie (nic się nie kasuje), ale konsola przestaje je
czytać.

## Retencja

| Klucz | Znaczenie | Domyślnie | Zakres |
| --- | --- | --- | --- |
| `stats.retention_minute_hours` | jak długo leżą dane minutowe (plik albo baza) | 48 godz. | 6 - 168 godz. |
| `stats.retention_hour_days` | jak długo leżą dane godzinowe | 90 dni | 7 - 400 dni |
| `stats.enabled` | zbieranie statystyk | włączone | |

Okresy „15 min”, „1 h”, „6 h” i „24 h” czytają dane minutowe (do liczby godzin
retencji wstecz), „7 dni”, „30 dni” i „Zakres” czytają godzinowe. Gdy wybrany
okres jest starszy niż to, co jest przechowywane, ekran mówi to wprost
(„Dane są przechowywane od ...”, „Wybrany okres jest starszy niż przechowywane
dane”), a liczby obejmują tylko czas od tej chwili.

W trybie PostgreSQL retencję w trybie `managed` prowadzi node (usuwa całe
partycje dzienne). W trybie `external` robi to administrator bazy (cron albo
pg_partman); skrypt z „Pokaż skrypt SQL statystyk” mówi, jak.

Retencja dziennika komunikatów jest osobna (patrz niżej).

## Ekrany konsoli

„TentaBus” → „Statystyki”.

- **Filtry:** „Okres” (15 min, 1 h, 6 h, 24 h, 7 dni, 30 dni, „Zakres” z polami
  „Od” i „Do”), „Rodzaj” (zakładki), „Node” (wszystkie albo jeden),
  „Rozbij na nody” oraz „Na żywo”.
- **Na żywo:** konsola otwiera strumień (`StatsSubscribe`) i odświeża liczby
  w miejscu, bez przeładowania. Przy zbyt wielu różnych widokach naraz
  instancja odmawia („Ta instancja ma już otwarte zbyt wiele różnych widoków na
  żywo”). Wykres jest dostępny w pełni dopiero kilka sekund po otwarciu
  (patrz „Znane ograniczenia”).
- **Kafelki tempa** na Przeglądzie to **suma po nodach klastra**. Gdy któryś
  node nie odpowiada, Przegląd mówi, ilu brakuje.
- **Tabela:** nazwa (zależna od zakładki: „Topik”, „Topik i odbiorca”, „Topik i
  czytający”, „Przepływ”, „Krok”, „Mostek i trasa”), liczba wywołań (nazwa
  kolumny zależy od zakładki), „Rekordy”, „Błędy”, „Rozmiar śr. / maks.”,
  „Czas p50”, „Czas p95” i „Czas maks.”. Bajty, rozmiar p95 i czas p99 nie mają
  kolumn, są w eksporcie CSV. Wiersz „Razem” sumuje pokazane wiersze. Pole
  „Szukaj w tabeli” zawęża wiersze. Kolumna „Wykres” wybiera najwyżej 8 wierszy
  na wykres; domyślnie wykres pokazuje najczęściej wywoływane.
- **Kroki przepływu** pokazuje się dla jednego przepływu naraz („Wybierz
  przepływ”). Przy rozbiciu na nody wiersz węzła ma własną linię.
- **Stopka zakładki** wyjaśnia, co oznacza jedna pozycja (tabela wyżej).
- **Ustawienia:** przycisk „Ustawienia” otwiera okno „Ustawienia statystyk”
  (wybór miejsca zapisu, połączenia, retencji, „Przywróć domyślne”, stan wysyłki
  nodów w trybie PostgreSQL: „Wysłano do”, „Czeka na wysłanie”, „Stan”: „na
  bieżąco” / „zaległości” / „nie wysyła” / „błąd”, zajęte miejsce w pliku,
  „Pokaż skrypt SQL statystyk”). Okno pokazuje, co zmieni zapis, przed zapisem.
  Zapis zapisuje się w audycie jako `bus.stats.settings_update`.

### Czego brakuje w danych (nody, retencja)

Konsola pyta wszystkie nody klastra (ramka mesh `StatsQuery`). Node, który nie
odpowiedział, jest wymieniony w ostrzeżeniu „Brak danych z N nodów”, a liczby
są oznaczone jako niepełne („niepełne”). Powody: „Node ma starszą wersję i nie
podaje statystyk.”, „Node jest nieosiągalny.”, „Node nie odpowiedział na
czas.” (limit 3 s na node), „Node odmówił odpowiedzi.” (w tym node innej
wersji formatu mesh), „Nie udało się odczytać odpowiedzi node.”, „Nie udało
się ustalić listy nodów, więc widać tylko dane z tego noda.”. Node dopisze się
sam, gdy znów odpowie. W trybie PostgreSQL konsola czyta historię ze wspólnej
bazy, więc nie brakuje w niej danych nodu, który zdążył je wysłać; przy
niedostępnej bazie komunikat „Wspólna baza niedostępna, dane z nodów.” mówi, że
liczby pochodzą z nodów.

## Kto co widzi

- Czytanie statystyk wymaga uprawnienia `bus.read`.
- Wiersze są pokazywane **tylko dla tematów, które czytający może czytać**
  (i dla przepływów oraz mostków, które z nich korzystają). Ekran mówi:
  „Widzisz statystyki N z M topików”. Tematy techniczne (grupy `tf-*`) są
  ukryte. Wiersze „Pozostałe” (nadmiar cech) i tematów usuniętych widzi tylko
  administrator organizacji czytający wszystko.
- **Nazwy przepływów i kroków** widzi tylko ten, kto może zobaczyć **bieżącą**
  definicję przepływu. Pozostali widzą identyfikatory (także w CSV).
  Widoczność przepływu wynika z definicji, która faktycznie się wykonała.
- Ustawienia statystyk: odczyt wymaga `bus.admin` i roli administratora
  organizacji; zapis także sesji administratora platformy. Skrypt SQL statystyk
  wymaga `bus.bridge` i roli administratora organizacji.

Szczegóły i konsekwencje dla danych osobowych: nota RODO.

## Eksport CSV

Przycisk „Eksport CSV” otwiera okno z podglądem. Plik **powstaje w
przeglądarce** z liczb widocznych na ekranie, nic nie jest wysyłane na serwer.

- Zakres: „Bieżący widok” albo „Wszystkie rodzaje” (ten sam okres i te same
  nody, wszystkie zakładki w jednym pliku).
- Separator: średnik albo przecinek (przy średniku liczby mają przecinek
  dziesiętny). Kodowanie: „UTF-8 ze znacznikiem (Excel)” albo „UTF-8”. Końce
  wierszy CRLF.
- Nazwa pliku: `tentabus-statystyki-<instancja>-<od>-<do>.csv`.
- Czasy w milisekundach, rozmiary w KB (kolumna `bytes` w bajtach).
- Plik nie obejmuje danych z nodów, które nie odpowiedziały, i tylko okresu,
  który zachowała retencja; okno mówi o jednym i drugim.

**Kolumny (23):** `from`, `to`, `node`, `kind`, `subject`, `detail`,
`flow_id`, `step_id`, `calls`, `records`, `errors`, `bytes`, `size_avg_kb`,
`size_max_kb`, `size_p50_kb`, `size_p95_kb`, `time_avg_ms`, `time_p50_ms`,
`time_p95_ms`, `time_p99_ms`, `time_max_ms`, `nodes_answered`, `nodes_total`.
Nagłówki w pliku są po polsku, np. „Rozmiar średni KB”, „Czas p95 ms”, „id
przepływu”, „nody z danymi”, „nody razem”.

### Co obejmują średnia, maksimum i percentyle

To jedyna rzecz w statystykach, którą łatwo źle odczytać:

- **Średni rozmiar** (`size_avg_kb`) to bajty podzielone przez rekordy
  **każdej policzonej publikacji, także odrzuconej** (np. za dużej). Paczka jest
  liczona przed sprawdzeniem limitu.
- **Maksimum, p50 i p95 rozmiaru** dotyczą tylko **przyjętych** rekordów.
- Dlatego średnia **może być większa od maksimum**. Wiersz z taką średnią ma
  gwiazdkę „*” i legendę „Średnia powyżej maksimum: wiersz ma odrzucone
  publikacje większe od przyjętych, więc średnia nie jest błędem.”
- Gwiazdka porównuje bajty przed zaokrągleniem do KB. Wiersz z 3073 B średniej
  i 3072 B maksimum pokazuje „3,0 / 3,0 KB *”. To nie błąd (lista dalszych
  prac).
- Czas (średni, p50, p95, p99, maks.) dotyczy wykonań, które policzono.
  Percentyle czasu są obcinane do maksimum.
- Przykład liczbowy i uzasadnienie: [Statystyki ruchu we wspólnym PostgreSQL](BUS_MOSTKI.md#statystyki-ruchu-we-wspólnym-postgresql).

## Alarmy zapisu do wspólnej bazy

Widzi je tylko administrator organizacji, w ramce „Zapis do wspólnej bazy
wymaga uwagi” na ekranie statystyk i w oknie ustawień. Kod alarmu odpowiada
przyczynie:

| Grupa | Kody | Co zrobić |
| --- | --- | --- |
| Wybór połączenia | `pg_bridge_not_set`, `pg_bridge_missing`, `pg_bridge_unusable`, `pg_bridge_disabled`, `pg_bridge_environment_mismatch` | wybrać (albo włączyć) mostek dziennika z PostgreSQL w tym samym środowisku (dev i prod nie mieszają się) |
| Hasło | `pg_secret_missing`, `pg_secret_unreadable` | ustawić hasło mostka na tym nodzie |
| Połączenie | `address_unresolved`, `address_not_allowed`, `tls_invalid`, `auth_refused`, `timeout`, `network` | sprawdzić adres, certyfikaty, konto; wysyłka sama ponowi |
| Schemat | `table_missing`, `stats_schema_newer`, `stats_schema_conflict`, `stats_name_taken`, `partition_missing`, `stats_maintenance_failed` | skrypt SQL z ustawień; odmowy `TFS01`/`TFS02`/`TFS03`: [Odmowy](BUS_MOSTKI.md#odmowy) |
| Dane | `buffer_overrun`, `file_error`, `late_rows`, `rows_conflicted`, `environment_unreadable` | `buffer_overrun`: baza niedostępna dłużej niż 48 godz., najstarsze minuty przepadły; `rows_conflicted`: dwa nody mają ten sam identyfikator |

Alarm utraty (`buffer_overrun`) nie ma ręcznego potwierdzenia w konsoli
(lista dalszych prac).

---

# Dziennik komunikatów

Dziennik to **wykaz wiadomości** przyjętych przez wybrane tematy, zapisywany
poza TentaBus. Domyślnie to **same metadane**; treść wiadomości trafia do
dziennika tylko wtedy, gdy administrator to jawnie włączy dla tematu, i zawsze
pod zasadami opisanymi niżej.

## Mostek dziennika i trasy

Dziennik prowadzi mostek rodzaju **„Dziennik komunikatów”** (`message_log`,
migracja bazy rdzenia **222**, `bus_bridges_message_log_kind`). Tworzy się go w
zakładce „Mostki” (kreator „Gdzie zapisywać dziennik”):

- **PostgreSQL 13+** (`endpoint.backend=postgres`): jedna wspólna tabela w
  bazie klienta. Wszystko w jednym miejscu, łatwe do raportów. Sprawdzone na
  PostgreSQL 17.
- **Plik SQLite na nodzie**: każdy node zapisuje w swoim pliku
  `<katalog danych noda>/bus-log/<id mostka>.db` (katalog 0700, plik 0600),
  osobnym od głównej bazy. Bez serwera i bez konfiguracji połączenia. Dziennik
  jest rozłożony na nody, a konsola łączy go przy podglądzie.

Mostek dziennika **nie ma tras do definiowania ręcznie**. Trasy powstają, gdy
na karcie tematu włączy się sekcję **„Dziennik w bazie”** („Zapisuj dziennik
tego topiku”). Zasady:

- tylko trasy **„na zewnątrz”** (`out`), **jedna trasa na temat**;
- mostek ma własny klucz API „Mostek: <nazwa>” bez żadnych praw; prawo
  czytania danego tematu dostaje dopiero w chwili włączenia dziennika na jego
  karcie;
- zmiana mostka na karcie tematu **nie przenosi starych wierszy**;
- po przerwie w dzienniku mostek nadrabia zaległość z tematu, dopóki temat
  trzyma wiadomości (retencja tematu);
- bezpieczeństwo połączenia PostgreSQL: TLS wymagany (mostek Prod wymaga
  potwierdzenia połączenia bez szyfrowania), filtr adresów (Prod odrzuca adresy
  loopback, link-local i metadanych chmury), SCRAM, opcjonalnie mTLS. Hasło jest
  zapisane tak, że odczyta je tylko mostek (rozdział „Bezpieczeństwo i RODO”
  w `docs/BUS_MOSTKI.md`).

**PgBouncer w trybie transakcyjnym** psuje przygotowane zapytania: łącz się
bezpośrednio albo przez pulę w trybie sesyjnym. W CloudNativePG używaj usługi
`rw`; po przełączeniu awaryjnym połączenie do repliki w trybie tylko do
odczytu kończy się błędem 25006, a mostek ponawia połączenie.

## Co trafia do wiersza

Jeden wiersz na wiadomość. Klucz wiersza to (źródło, organizacja, temat,
generacja tematu, partycja, offset, czas publikacji); zapis jest idempotentny
(`ON CONFLICT DO NOTHING`), więc przejęcie prowadzenia partycji, restart albo
powtórzenie nie dają duplikatów.

Zawsze zapisywane (metadane): czas przyjęcia, temat, partycja, numer wiadomości
(offset), **skrót klucza**, identyfikator korelacji, nadawca, node, rozmiar,
typ treści i tylko nagłówki `tf.*`.

- **Skrót klucza** to hasz blake3 z kluczem organizacji. Oryginalnej wartości
  klucza w dzienniku nie ma, więc wyszukać po kluczu da się tylko podając
  dokładną wartość (konsola haszuje ją po stronie serwera). Klucz skrótów
  powstaje, gdy administrator doda w „Ukrywaniu danych” tematu pierwszą zasadę
  „Zahaszuj”; wiersze zapisane wcześniej nie mają skrótu.
- **Nagłówki użytkownika nie są zapisywane nigdy.**
- **Treść** tylko w trybach niżej. Domyślny limit zapisywanej treści 256 KiB
  (zakres od 1 do 8192 KB na trasie); dłuższa jest obcinana i oznaczona.

Stan treści w wierszu (`payload_state`):

| Stan | Napis w konsoli | Znaczenie |
| --- | --- | --- |
| `none` | „tylko metadane” | treści nie zapisano |
| `masked` | „treść po maskowaniu” | treść po zasadach ukrywania klucza mostka |
| `full` | „pełna treść bez maskowania” | cała treść, także dane osobowe |
| `truncated` | „treść obcięta” | tylko początek, bo przekroczono limit |
| `omitted_binary` | „binarna, treści nie zapisujemy” | temat binarny: nigdy treści |
| `omitted_error` | „treść pominięta (nie udało się jej zamaskować)” | błąd maskowania: lepiej bez treści niż bez maski |

## Zasady dla treści

Tryby trasy (karta tematu, „Co zapisujemy”):

1. **Metadane (domyślnie).** Treść nie opuszcza busa.
2. **Treść po maskowaniu** (`content_masked`). Do dziennika idzie treść po
   zasadach ukrywania danych dla **klucza mostka** („Mostek: <nazwa>”).
   Pola ukryte lub zahaszowane są w dzienniku ukryte, oryginału nie da się
   odtworzyć. Warunek (decyzja 12): zasada klucza mostka musi **ukrywać,
   maskować albo haszować co najmniej jedno pole**. Zasada, która niczego nie
   ukrywa, nie wystarcza i ekran mówi, co dodać.
3. **Pełna treść bez maskowania.** Wyjątek dla tematów bez danych osobowych
   (np. telemetria) albo świadoma decyzja. Wymaga **wpisania nazwy tematu**
   (potwierdzenie `external.store_full_content_topic`), zapisuje się w audycie
   (`bus.bridge.full_content_confirmed`, a cofnięcie jako
   `bus.bridge.full_content_withdrawn`) i oznacza trasę znacznikiem „z danymi
   osobowymi”. Gdy zasada klucza zacznie później coś ukrywać, trasa zapisuje
   treść po maskowaniu mimo potwierdzenia, a ekran to mówi.
4. Zmiana trybu: audyt `bus.bridge.content_mode`.

Doprecyzowania:

- **Tematy z JSON Schema** (decyzja 12a): liczą się tylko pola najwyższego
  poziomu (`properties`) zadeklarowane w schemacie; pole maskowane lub
  haszowane musi być w schemacie, a zasada wymieniająca wszystkie pola bez
  maski i hasza niczego nie ukrywa. **Tematy bez schematu** (XML, HL7, tekst):
  wystarcza zadeklarowana zasada, która ukrywa, maskuje lub haszuje co najmniej
  jedno pole.
- **Temat binarny** (decyzja 13): zawsze tylko metadane i `omitted_binary`.
- **Zapis stoi**, gdy tryb wymaga zasady, a jej brak: ostrzeżenie „Zapis do
  dziennika stoi” podaje powód (brak zasady, zasada niczego nie ukrywa, temat
  odrzuca klucz mostka). Nic z tematu nie trafia wtedy do dziennika, a mostek
  nadrabia zaległość po naprawie, dopóki temat trzyma wiadomości.
- Treść jest maskowana na serwerze przy zapisie. Podgląd w konsoli stosuje na
  wierzch **zasady ukrywania czytającego**, więc czytający może zobaczyć mniej
  niż zapisano, nigdy więcej.

## PostgreSQL: tabela, partycje, role

Tabela dziennika (domyślna nazwa podaje kreator; do 40 znaków: małe litery,
cyfry i podkreślnik, nie od cyfry) jest partycjonowana po dniu publikacji.
Wersja schematu dziennika to 2 (wiersz w `<schemat>.schema_version`, tej samej
tabeli, w której statystyki trzymają wersję `-2`). Powstaje też widok
`<tabela>_json` (treść jako JSON). Zawsze istnieje partycja `DEFAULT`, a
kolejne dni są zakładane z wyprzedzeniem 3 dni.

**Tryb `managed` („TentaBus (zalecane)”).** TentaBus zakłada tabelę i
partycje, dodaje nowe i usuwa starsze niż retencja. Utrzymanie działa co
godzinę, pod blokadą doradczą (`pg_try_advisory_lock`) i z `lock_timeout` 5 s,
więc kilka nodów nie utrzymuje równocześnie. Rola mostka potrzebuje:

- `CREATE` w schemacie (albo w bazie, gdy schematu jeszcze nie ma),
- być **właścicielem** tabeli,
- `INSERT` i `SELECT` na niej.

Najprostsza droga: `CREATE SCHEMA tentabus AUTHORIZATION <rola>;`.
Usunięcie partycji zapisuje się w audycie jako `bus.log.maintenance`.

**Tryb `external` („Ja, po stronie bazy”).** Administrator bazy uruchamia
skrypt z „Pokaż skrypt SQL” (przycisk w kreatorze mostka i w ustawieniach
tabeli); skrypt nadaje `USAGE` na schemacie oraz `INSERT` i `SELECT` na tabeli,
więc konto mostka może mieć same te prawa. **Partycje i usuwanie starych danych
prowadzi wtedy administrator bazy** (cron albo pg_partman). Mostek tylko
dopisuje i zgłasza brak jutrzejszej partycji (`partition_missing`).

Uwaga: tekst „Domyślnie 30 dni. Starsze dni są usuwane zaraz po zapisaniu
ustawień, a potem co godzinę” w kreatorze dotyczy trybu `managed`. W trybie
`external` pole retencji jest tylko informacją, a **usuwa DBA**; ekran nie
mówi tego jeszcze wprost (lista dalszych prac).

Statystyki we wspólnej bazie używają tego samego schematu i mostka. Skrypt
statystyk dodatkowo wymaga `SELECT (version)` na `schema_version`: patrz
[Skrypt trybu zewnętrznego](BUS_MOSTKI.md#skrypt-trybu-zewnętrznego). Nazwy
tabel statystyk są zarezerwowane (mostek dziennika ich nie przyjmie);
sprawdzenie kolizji: [Nazwa statystyk zajęta przez inną tabelę](BUS_MOSTKI.md#nazwa-statystyk-zajęta-przez-inną-tabelę).

Alarmy dziennika: `journal_maintenance_failed`, `partition_missing`,
`maintenance_permission_denied` (rola nie ma praw do utrzymania),
`journal_schema_newer` (tabelę utworzyła nowsza wersja; w klastrze z wersjami
mieszanymi pojawia się też, gdy część nodów jest starsza), `table_missing`.

## SQLite

Plik `<katalog danych>/bus-log/<id mostka>.db`, osobny na każdym nodzie.
Retencja jest liczona **całymi dniami UTC** i usuwa dni partiami z
`incremental_vacuum`. Pole „Próg rozmiaru pliku na nodzie” (`max_file_mb`,
domyślnie 1024) **jest tylko progiem alarmu** i nie ucina zapisu ani nie
usuwa danych.

Gdy przywództwo nad partycją przechodzi na inny node, ta sama wiadomość może
być w dwóch plikach; podgląd w konsoli łączy je i liczy „Usunięte duplikaty z
dwóch nodów”.

## Retencja

| | PostgreSQL `managed` | PostgreSQL `external` | SQLite |
| --- | --- | --- | --- |
| Domyślnie | 30 dni | 30 dni (informacja) | 30 dni |
| Zakres | 1 - 3650 dni | j.w. | 1 - 3650 dni |
| Kto usuwa | TentaBus, co godzinę, całe partycje | administrator bazy | TentaBus, całe dni UTC |

Krótsza retencja usuwa starsze dni **zaraz po zapisaniu ustawień** i tego nie
da się cofnąć; okno ustawień pokazuje to przed zapisem. Retencja **nie dotyczy
tabel poza dziennikiem**: usunięcie mostka **nie usuwa** tabeli w PostgreSQL ani
pliku SQLite (żaden kod ich nie kasuje); sprzątanie to zadanie administratora
(nota RODO, rozdział „Jak usunąć dane”).

## Przeglądanie i wyszukiwanie

„TentaBus” → zakładka **„Dziennik”** (albo „Otwórz dziennik tego topiku” z karty
tematu).

- **Uprawnienie `bus.log`** („Dziennik: podgląd”, kolumna „LOG” w macierzy
  uprawnień TentaBus; ryzyko średnie; domyślnie odmowne). **Rola
  administratora organizacji go nie nadaje**: trzeba nadać je grupie jawnie.
  Samo oglądanie TentaBus nie wystarcza.
- Dodatkowo czytający widzi **tylko wiersze tematów, które sam może czytać**,
  a treść przechodzi przez **jego zasady ukrywania**.
- **Filtry:** „Okres” (15 min, 1 h, 24 h, 7 dni, „Zakres”), „Mostek”, „Topik”,
  „Partycja”, „Numer wiadomości (offset)”, „Id korelacji”, „Klucz wiadomości”
  (dokładna wartość, porównywana jako skrót) i stan treści.
- **Strony** po 25 wierszy (najwyżej 100), czytane metodą keyset od
  najnowszego w dół, więc nowe wiadomości nie przesuwają listy. Limit czasu
  zapytania do bazy: 5 s.
- **Wiersz:** „Szczegóły” otwiera okno „Wiadomość z dziennika” (czas, temat,
  partycja, offset, skrót klucza, node, rozmiar, typ treści, tryb zapisu,
  nagłówki). Treść jest ucinana przy wyświetleniu do pierwszych **64 KB** i da
  się skopiować.
- **Ślad korelacji:** chip „Ślad: N wierszy w M tematach” pokazuje wszystkie
  wiersze o tym samym identyfikatorze (do znalezienia komunikatu przez
  correlation id, także między tematami).
- **Nody:** konsola pyta wszystkie nody hostujące dziennik. Brakujące są
  wymienione („Brak danych z nodów: ...”, „Wiersze nie zginęły, wrócą do podglądu
  razem z nodem”). Node starszej wersji bez odczytu dziennika
  (`BUS_FEATURE_JOURNAL_BROWSE`, bit `1<<8`) jest pominięty z komunikatem.
- Brak CSV i wyboru kolumn w dzienniku (lista dalszych prac).

**Audyt.** Każde przeglądanie zapisuje wpis `bus.log.browse`: kto, kiedy, z
jakimi filtrami; wyświetlenie treści też jest zapisane. Wpis powstaje **na
każdym nodzie, który odpowiedział** (przy zapytaniu przekazanym z innego noda
ma pole `via=`). Utrzymanie partycji: `bus.log.maintenance`.

---

# Monitorowanie w Zabbix

Szablon i jego instalacja (import do Zabbix 6.0, makra, trigger, przejście ze
starego szablonu): [Monitorowanie (Zabbix)](BUS_MOSTKI.md#monitorowanie-zabbix)
i [Przejście ze starego szablonu](BUS_MOSTKI.md#przejście-ze-starego-szablonu-pozycje-bez-instancji).
Tu tylko to, co dotyczy statystyk i dziennika.

- Szablon „TentaFlow Node”, `tentaflow-core/assets/zabbix-template.xml`, format
  6.0, importowany na 6.0.49. Reguła wykrywania `tentaflow_bus_instance_discovery`
  (makro LLD `{#BUS_INSTANCE}` z etykiety `bus_instance`) tworzy 32
  prototypy pozycji na instancję busa.
- **Pozycje statystyk (opóźnienia, p95):**
  - `tentaflow_bus_publish_latency_p95_us[<instancja>]`,
  - `tentaflow_bus_consume_latency_p95_us[<instancja>]`
    (ostatnie 5 pełnych minut i bieżąca; 0, gdy nic nie zmierzono),
  - `tentaflow_flow_latency_p95_us` (na hoście),
  - `tentaflow_traffic_stats_overflowed_total` (licznik nadmiaru cech, patrz
    „Co jest liczone”).
- **Pozycje mostków (dotyczą także dziennika):** `bridges_configured`,
  `bridges_running`, `bridges_failing`, wysyłka i odbiór (wiadomości, bajty),
  `delivery_errors`, `reconnects`, `dlq`, `loop_dropped`,
  `out_lag_max`, `out_lag_seconds_max`, `in_inflight_bytes`.
- **Trigger mostków** to prototyp „TentaBus {#BUS_INSTANCE}: bridge
  not running for more than {$TENTAFLOW.BUS.BRIDGE_FAILING_FOR}” (wysoki):
  `min(/TentaFlow Node/tentaflow_bus_bridges_failing[{#BUS_INSTANCE}],{$TENTAFLOW.BUS.BRIDGE_FAILING_FOR})>0`.
- **Triggery usuwania danych** (na hoście): `tentaflow_erasures_failing` i
  `tentaflow_erasure_databases_waiting`, opisane w
  [Monitorowanie (Zabbix)](BUS_MOSTKI.md#monitorowanie-zabbix).
- **Makra:** `{$TENTAFLOW.BUS.BRIDGE_FAILING_FOR}` (domyślnie `5m`; przy
  dzienniku ustaw na hoście `1m`: pozycje są czytane raz na minutę, więc krótszy
  czas to jedna próbka), `{$TENTAFLOW.METRICS.URL}`, `{$TENTAFLOW.METRICS.TOKEN}`.
  Okno przerwy mostka z etapu T to właśnie to makro: w scenariuszu pokazu
  przerwa 2 minuty przy `1m` zapala trigger po około minucie.
- **Alarm przerwy w bazie dziennika:** używaj `bridges_failing`. Mostek, który
  nie ma połączenia z PostgreSQL, przechodzi w stan „Ponawia połączenie” i jest
  liczony jako niedziałający.
- **Uwaga o zaległości.** Zaległość trasy (`out_lag_max`, `out_lag_seconds_max`,
  „Zaległość” na ekranie mostka) **w czasie awarii PostgreSQL była zerowa**
  (znana wada O-1: pompa bez połączenia nie liczyła zaległości). Poprawka jest
  prowadzona osobno od TB-05; dopóki jej nie wdrożono na wszystkich nodach, nie
  buduj alarmu na zaległości, tylko na `bridges_failing`.
- Statystyki ruchu **nie mają wyzwalaczy** w szablonie; Zabbix służy do
  monitoringu, a eksport CSV do analizy ręcznej („Do monitoringu użyj Zabbix”).

---

# Aktualizacja klastra

Wszystkie nody klastra aktualizuj **razem**:

- **Format mesh statystyk `WIRE_VERSION = 5`.** Nody wymieniają statystyki i
  odczyt dziennika tylko w tej samej wersji i **odmawiają sobie w obie strony**
  z nodem każdej innej wersji. Konsola pokazuje taki node w ostrzeżeniu o
  braku danych z powodem „Node odmówił odpowiedzi.” (bez numeru wersji).
  Bity funkcji replikacji: `BUS_FEATURE_MESSAGE_LOG` (`1<<6`),
  `BUS_FEATURE_STATS_QUERY` (`1<<7`), `BUS_FEATURE_JOURNAL_BROWSE` (`1<<8`).
- **Migracje bazy rdzenia:** **222** (rodzaj mostka `message_log`) i wcześniejsze
  z etapów TB-04. Tabele statystyk i dziennika w PostgreSQL zakłada skrypt albo
  pierwszy node nowej wersji (`managed`).
- **Starszy kod nie pokaże nowych danych.** Format danych statystyk (plik noda i
  schemat PostgreSQL) ma podniesioną wersję; starszy kod odmawia odczytu
  nowszych danych (kody `TFS01`, `TFS02`), zamiast pokazać błędne nazwy.
- **Decyzja 15: z jakich wersji aktualizujemy.** **Tylko z wersji sprzed TB-05.**
  Wersje pośrednie z ostatnich dni prac nigdy nie zostały wydane i działały
  wyłącznie na maszynach testowych: nie ma przepisów naprawy schematów, które
  zostawiły w połowie, ani wsparcia klastrów mieszanych z nimi. Gdy skrypt trafi
  na taki stan, **odmawia z jasnym komunikatem** (`TFS02`). Procedura: zatrzymać
  nody, usunąć schemat statystyk, uruchomić skrypt ponownie
  ([Odmowa TFS02](BUS_MOSTKI.md#odmowa-tfs02)). Reszta: [Aktualizacja i wersje
  mieszane](BUS_MOSTKI.md#aktualizacja-i-wersje-mieszane).
- **Okno 48 godzin** (tryb PostgreSQL): skrypt i aktualizacje wszystkich nodów
  trzeba zamknąć w 48 godzinach, dłużej minuty ginące z bufora pliku
  (`buffer_overrun`).
- **Przeglądarka:** po aktualizacji odśwież stronę (F5); starsza strona może
  liczyć powtórzony Przegląd jako nową próbkę tempa.

---

# Znane ograniczenia

Pełna lista prac odłożonych po TB-05 (decyzja 16) jest w planie
(„Dalsze prace po TB-05”) i będzie poprawiana razem z TB-08. Istotne dla
administratora:

- Ekran retencji dziennika w trybie `external` mówi o automatycznym usuwaniu, a
  usuwa DBA.
- W kreatorze statystyk brak ostrzeżenia o kolizji nazw tabel przy wyborze
  mostka (widoczna dopiero jako alarm `stats_name_taken`).
- Wykresy statystyk są puste około 4 - 6 s po otwarciu (strumień czeka na
  pierwszy odczyt).
- Tabela statystyk nie ma kolumn bajtów, p95 rozmiaru i p99 czasu (są w CSV).
- W dzienniku kolumna „Node” pokazuje nazwę hosta, więc dwa nody na jednej
  maszynie wyglądają tak samo.
- Mostek z utraconą bazą pokazuje stan „Ponawia połączenie” zamiast „Brak
  połączenia”.
- W klastrze z mieszanymi wersjami dziennik zgłasza `journal_schema_newer`.
- Testowane tylko na PostgreSQL 17.
