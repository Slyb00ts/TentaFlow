# TentaBus: mostki do zewnętrznych brokerów

Dokument dla administratorów, którzy łączą topiki TentaBus z systemem poza
TentaFlow. Dziś działają mostki **MQTT** (3.1.1 i 5) i **RabbitMQ** (AMQP
0-9-1) oraz mostek **„Dziennik komunikatów”**, który nie łączy z brokerem, tylko
zapisuje wykaz wiadomości w PostgreSQL albo SQLite (opis w osobnym dokumencie:
`docs/BUS_STATYSTYKI_DZIENNIK.md`; dane osobowe: `docs/BUS_RODO_STATYSTYKI_DZIENNIK.md`).
Mostek **HL7 v2 (MLLP)** łączy topik wprost z systemem szpitala, bez brokera, i jako
jedyny otwiera własny port. Ma krótszy kreator i inne ustawienia, opisane w
`docs/DANE_MEDYCZNE.md`, rozdział „Połączenie z systemem szpitala (MLLP)”.
Mostek Kafka jest planowany (ostatni rozdział). Opisane jest to, co jest
w kodzie i w interfejsie w dniu pisania; liczby i nazwy z ekranów są cytowane
dosłownie. Zakres wspólny dla obu rodzajów opisują rozdziały ogólne, a to, co
dotyczy tylko jednego z nich, jest oznaczone („MQTT”, „RabbitMQ”) albo ma
własny podrozdział. Integracja klientów przez REST jest w osobnym dokumencie:
`docs/BUS_REST_INTEGRACJA.md`.

## Czym jest mostek

Mostek to połączenie TentaBus z zewnętrznym serwerem wiadomości (adres albo
kilka adresów, szyfrowanie, logowanie) oraz lista **tras**. Trasa łączy jeden topik TentaBus
z jednym miejscem po drugiej stronie (dla MQTT: nazwą tematu albo filtrami
tematów; dla RabbitMQ: giełdą i kluczem trasowania albo kolejką) i ma jeden
kierunek:

- „Na zewnątrz” (`out`): mostek czyta topik jak odbiorca i wysyła wiadomości
  do zewnętrznego serwera,
- „Z zewnątrz” (`in`): mostek odbiera wiadomości od zewnętrznego serwera i
  zapisuje je do topiku jak producent,
- „W obie strony”: kreator zakłada dwie trasy (jedną na zewnątrz i jedną
  z zewnątrz) dla tego samego topiku.

Jeden mostek ma do 64 tras.

Mostek **nie jest brokerem MQTT ani AMQP**: TentaBus nie nasłuchuje na porcie
MQTT ani AMQP. Łączy się jako klient z brokerem, który już masz (Mosquitto,
EMQX, RabbitMQ i podobne). Mostek przenosi bajty, klucz, nagłówki i typ treści.
Nie zamienia formatów
(JSON na XML, HL7 i tym podobne): do tego służą bloki `bus_transform` w
przepływach, na topiku pośrednim.

### Dedykowany klucz mostka

Razem z mostkiem powstaje jego własny klucz API o nazwie „Mostek: <nazwa>”.
Klucz:

- **nie ma tokenu**: nie da się nim zalogować z zewnątrz, używa go tylko mostek,
- nie da się go obrócić ani usunąć osobno (`bus.bridge_key_protected`: „Tego
  klucza nie da się obrócić ani usunąć: należy do mostka. Usuń mostek albo
  wyłącz klucz.”). Można go **wyłączyć** (rozdział „Wstrzymanie, wyłączenie
  klucza i usunięcie”),
- ma prawa wynikające wyłącznie z tras: trasa „na zewnątrz” daje prawo
  czytania topiku, trasa „z zewnątrz” prawo zapisu. Ręczna zmiana praw tego
  klucza jest odrzucana z kodem `bus.bridge_key_managed` („Tym kluczem zarządza
  mostek. Jego uprawnienia zmieniają się razem z trasami.”). Dotyczy to
  każdego rodzaju prawa i każdej drogi (ekran kluczy, ACL topiku, role),
- znika razem z mostkiem, razem z jego prawami i regułami ukrywania pól.

Uid klucza (`key_id`) widać w sekcji „Dane i dostęp” mostka, w karcie „Klucz
mostka”, w wierszu „Identyfikator klucza”.

## Wymagania i uprawnienia

Mostki widzi i zmienia tylko użytkownik, który ma **oba** warunki:

1. rolę „Administrator organizacji”,
2. uprawnienie „Mostki TentaBus (`bus.bridge`)” w macierzy uprawnień addonu.
   Uprawnienie jest krytyczne i domyślnie odmowne; nadaje je administrator
   serwera. Po nadaniu odśwież stronę.

Bez tego zakładka „Mostki” pokazuje ekran „Mostki są dla administratorów” z
opisem, jak uzyskać dostęp. Dodatkowo każda trasa wymaga, żeby autor zmiany
był administratorem topiku tej trasy (to on nadaje kluczowi mostka dostęp do
topiku) i żeby topik istniał. Topiki systemowe (nazwy zaczynające się od `__`)
nie mogą mieć trasy.

Mostek działa na **każdym nodzie instancji**, więc wszystkie nody muszą mieć
wersję, która go zna (rozdział „Wiele nodów i aktualizacja”).

## Tworzenie mostka w interfejsie

Otwórz TentaBus, wybierz instancję (przełącznik „Instancja”) i aplikację
(organizację) w sekcji „Moje aplikacje”, potem zakładkę **Mostki**. Lista ma
kolumny „Mostek”, „Kierunek”, „Trasy”, „Stan”, „Wiadomości/s”, „Zaległość”,
„Ostatni błąd”, filtry „Wszystkie”, „Z problemami”, „Wstrzymane” i pole
wyszukiwania. Pusta lista pokazuje „Nie ma jeszcze żadnych mostków”.

Kliknij **Dodaj mostek**. Przycisk jest nieaktywny, gdy żaden rodzaj mostka nie
jest dostępny na tym nodzie („Ten node nie obsługuje żadnego rodzaju mostka”)
albo gdy któryś node instancji jest za stary („Nie można teraz dodać mostka”,
z listą nodów: „Najpierw zaktualizuj wskazane nody”).

Kreator „Nowy mostek” ma sześć kroków: „Rodzaj i nazwa”, „Połączenie”, „Trasy”,
„Dane i dostęp”, „Podsumowanie”, „Utworzono”. Przyciski: „Anuluj”, „Wstecz”,
„Dalej”, w ostatnim kroku „Utwórz mostek”. Nic nie jest zapisane przed
„Utwórz mostek”.

### Krok 1: „Z czym łączysz TentaFlow?”

- Wybierz rodzaj systemu. Dostępne są **MQTT** („Czujniki, urządzenia i
  systemy przemysłowe. Najczęstszy wybór.”) i **RabbitMQ** („Kolejki RabbitMQ
  i inne brokery AMQP.”). Kafelek rodzaju jest aktywny tylko wtedy, gdy ten node
  ma jego sterownik; Kafka jest widoczna jako nieaktywny kafelek z napisem
  „wkrótce”.
- „Nazwa mostka”: małe litery, cyfry i myślniki, 1-48 znaków, bez myślnika na
  początku i na końcu (na przykład `mqtt-szpital`). **Nazwy i rodzaju nie da
  się potem zmienić.** Nazwa musi być unikalna w instancji i organizacji.

### Krok 2: „Jak połączyć się z serwerem?”

| Pole | Wartości i znaczenie |
| --- | --- |
| „Adres serwera” | Sama nazwa lub adres IP, bez `mqtt://` (RabbitMQ: `amqp://`), loginu, ścieżki i znaku `@`. Kolejne serwery dodaje się przyciskiem „Dodaj serwer” (patrz „Kilka serwerów”). |
| „Port” | 1-65535. Kreator podpowiada 8883 (MQTT) albo 5671 (RabbitMQ); przy „Bez szyfrowania” podpowiada 1883 albo 5672, o ile port nie został wpisany ręcznie. |
| „Host wirtualny” | Tylko RabbitMQ. Domyślnie `/`; 1-255 bajtów, bez znaków sterujących. |
| „Wersja protokołu” | Tylko MQTT: „Automatycznie” (`auto`), „MQTT 5” (`v5`), „MQTT 3.1.1” (`v3`). RabbitMQ mówi wyłącznie AMQP 0-9-1 i nie ma tego pola. |
| „Zabezpieczenie połączenia” | „Bez szyfrowania” (`off`), „Szyfrowane” (`server`), „Szyfrowane z certyfikatem klienta” (`mutual`). |
| „Logowanie” | MQTT: „Bez logowania” (`none`), „Login i hasło” (`plain`), „Certyfikat klienta” (`external`). RabbitMQ: tylko „Login i hasło” (`plain`) albo „Certyfikat klienta” (`external`); logowania anonimowego nie ma. |

**Kilka serwerów.** Pod „Adres serwera” i „Port” przycisk „Dodaj serwer” dodaje
wiersze „Serwer zapasowy 2”, „Serwer zapasowy 3” i dalej, każdy z przyciskiem
„Usuń”. Wiersz przyjmuje sam adres, opcjonalnie z portem (`host:1883`,
`[::1]:1883`); bez portu obowiązuje „Port” z formularza (jeśli każdy adres ma
własny port, pole „Port” może zostać puste). Lista ma najwyżej **16** serwerów
łącznie z pierwszym; przy 16 przycisk „Dodaj serwer” jest nieaktywny.

- Kolejność listy jest kolejnością prób: mostek rozwiązuje wszystkie adresy,
  zachowuje kolejność z listy i przy każdym nowym połączeniu próbuje ich od
  początku, aż któryś odpowie. Zaczyna więc od pierwszego serwera, także
  wtedy, gdy poprzednie połączenie szło przez zapasowy.
- Wszystkie serwery dostają to samo logowanie, te same ustawienia
  szyfrowania i (RabbitMQ) ten sam host wirtualny, więc powinny być węzłami
  tego samego systemu (klastra, pary HA), a nie różnymi systemami. Bez pola „Nazwa
  serwera w certyfikacie” każdy serwer jest weryfikowany względem własnego
  adresu.
- **Zmiana listy serwerów usuwa zapisane hasło i klucz** (zasada jak dla
  zmiany adresu, rozdział „Strona mostka”). Zmianą jest dodanie, usunięcie lub
  podmiana serwera albo zmiana portu; sama zmiana kolejności jej nie jest
  (porównywane są pary `host:port`, bez wielkości liter i bez kolejności). W
  oknie „Zmień połączenie” okno ostrzega „Zmienił się adres serwera, więc zapisane
  hasło i klucz zostaną usunięte. Ustawisz je ponownie.” (gdy coś było zapisane)
  i prosi o ponowne podanie hasła (przy „Szyfrowane z certyfikatem klienta”
  także klucza prywatnego klienta): bez tego zapis nie jest możliwy.
- Test połączenia sprawdza adresy wszystkich serwerów (krok „Adres”: „Znaleziono
  <n> adresów dla <m> serwerów.”), a cały test nadal mieści się w 30 s.

**Wersja protokołu.** „Automatycznie” łączy się najpierw przez MQTT 5 i wraca
do 3.1.1 tylko wtedy, gdy serwer pokazuje, że nie zna MQTT 5 (odrzuca wersję
protokołu albo zamyka połączenie zaraz po CONNECT). Nie wraca po odmowie
logowania, odmowie TCP ani po ciszy. Serwer, który raz odpowiedział na MQTT 5,
nie jest już cofany do 3.1.1 do końca życia procesu. Wybrana wersja zostaje w
konfiguracji jako `auto`; faktycznie użyty protokół („mqtt 5” albo „mqtt 3.1.1”)
widać w sekcji „Stan” i „Połączenie” („Teraz działa jako …”). Dla RabbitMQ
protokół to zawsze „AMQP 0-9-1”, a sekcja „Połączenie” pokazuje dodatkowo
wiersz „Host wirtualny”.

**Zabezpieczenie połączenia.**

- „Bez szyfrowania”: dane i hasło idą jawnym tekstem. W środowisku Prod kreator
  wymaga zaznaczenia „Rozumiem i zgadzam się na połączenie bez szyfrowania”;
  zgoda trafia do audytu (`bus.bridge.unencrypted_confirmed`).
- „Szyfrowane”: bez odcisku serwer jest weryfikowany (łańcuch i nazwa)
  względem podanego CA, a bez niego względem urzędów systemu. Z odciskiem i bez
  CA mostek sprawdza wyłącznie klucz publiczny serwera - łańcuch i nazwa nie są
  wtedy sprawdzane. Z odciskiem i CA sprawdzane jest jedno i drugie. Pola
  opcjonalne: „Certyfikat urzędu (CA)” (plik PEM), „Nazwa serwera w
  certyfikacie” (tylko gdy różni się od adresu), „Odcisk certyfikatu serwera
  (SHA-256)” (64 znaki szesnastkowe; mostek przyjmuje tylko certyfikat o tym
  kluczu publicznym).
- „Szyfrowane z certyfikatem klienta”: jak wyżej, plus „Certyfikat klienta”
  (PEM) i „Klucz prywatny klienta” (PEM). Klucz musi być **bez hasła**
  (`openssl pkcs8 -topk8 -nocrypt`); zaszyfrowany klucz jest odrzucany.
- Nie ma opcji „nie weryfikuj certyfikatu”. „Najniższa wersja TLS” (w
  „Zaawansowane ustawienia połączenia”, widoczna tylko przy szyfrowaniu) ma trzy
  wartości: „Domyślnie (TLS 1.2 lub 1.3)”, „TLS 1.2 lub nowszy” (to samo co
  domyślnie, zapisane wprost, `tls.min_version` = `1.2`) i „Tylko TLS 1.3”
  (`1.3`), która odrzuca serwery nieznające TLS 1.3. Niżej niż 1.2 nie da się
  zejść. Ustawienie dotyczy MQTT i RabbitMQ, także połączeń z przypiętym
  odciskiem.
- Dla RabbitMQ obowiązują te same trzy tryby, te same pola (CA, nazwa
  serwera, odcisk SHA-256) i ta sama weryfikacja co dla MQTT. Różnica: mostek
  RabbitMQ **wysyła SNI** (nazwa z pola „Nazwa serwera w certyfikacie”, a gdy
  puste, adres z konfiguracji; adres IP nie daje SNI i jest sprawdzany względem
  IP SAN certyfikatu), a połączenia IPv6 z TLS działają.

**Logowanie.** „Login i hasło” wymaga pól „Login” i „Hasło”. „Certyfikat
klienta” (serwer rozpoznaje mostek po certyfikacie) wymaga zabezpieczenia
„Szyfrowane z certyfikatem klienta”; w RabbitMQ to mechanizm SASL EXTERNAL, więc
broker musi mieć włączony mechanizm uwierzytelniania po certyfikacie
(w testowym brokerze repozytorium: wtyczka `rabbitmq_auth_mechanism_ssl`), a
użytkownik odpowiadający certyfikatowi musi istnieć. Login z hasłem w RabbitMQ
nie może zaczynać się ani kończyć spacją (zapis jest odrzucany, żeby nie
zalogować się jako inny użytkownik niż wpisany). Hasło i klucz są zapisywane
**tylko do zapisu**: po zapisaniu nie da się ich odczytać ani z interfejsu, ani
z żadnej odpowiedzi serwera.

**Zaawansowane ustawienia połączenia** (zwinięte). MQTT: „Sprawdzanie
połączenia (s)”, „Czas pamiętania sesji (s)”, „Czas na połączenie (ms)”, „Czas
na odpowiedź (ms)”, „Wiadomości w drodze”, „Wiadomości w jednej porcji”, „Bajty w
drodze”, „Największa wiadomość (bajty)”. RabbitMQ: „Sprawdzanie połączenia
(s)” (to jest heartbeat AMQP, klucz `heartbeat_s`), „Czas na połączenie (ms)”,
„Czas na odpowiedź (ms)”, „Wiadomości w jednej porcji”, „Bajty w drodze”,
„Największa wiadomość (bajty)”. RabbitMQ nie ma pól „Czas pamiętania sesji
(s)” ani „Wiadomości w drodze”. Przy szyfrowaniu obie sekcje (MQTT i RabbitMQ)
mają dodatkowo „Nazwa serwera w certyfikacie”, „Odcisk certyfikatu serwera
(SHA-256)” i „Najniższa wersja TLS”. Zakresy i wartości domyślne są w rozdziale
„Wartości domyślne i limity”.

**„Sprawdź połączenie”.** Przycisk uruchamia test z tego noda, krok po kroku.
Test niczego nie zmienia i nie wysyła żadnej wiadomości. Kroki: „Ustawienia”,
„Obsługa rodzaju”, „Adres”, „Certyfikaty”, „Połączenie” (połączenie i logowanie
do serwera) i „Miejsca tras” (szósty, patrz niżej). Cały test ma limit 30 s.
Wynik pokazuje dla kroku: „w porządku”, „błąd” albo „pominięto” (gdy poprzedni
krok się nie udał), czas i podpowiedź (na przykład „Sprawdź login i hasło.”).
Nieudany test nie blokuje „Dalej”: mostek i tak powstanie wstrzymany, a obok
przycisku pojawia się ostrzeżenie.

**Szósty krok, „Miejsca tras”.** Po udanym połączeniu test sprawdza w drugim
systemie, czy miejsca tras istnieją. Dla RabbitMQ jest to deklaracja pasywna
(nic nie powstaje i nic się nie zmienia). Sprawdzane są **tylko włączone trasy**
(trasa wyłączona przełącznikiem „Trasa włączona” nie może oblać testu). Co jest
sprawdzane:

- trasa „na zewnątrz” z nazwaną giełdą: giełda,
- trasa „na zewnątrz” z giełdą domyślną (puste pole „Giełda (exchange)”) i
  kluczem trasowania: **kolejka, którą nazywa ten klucz**. Sama giełda domyślna
  istnieje zawsze, ale wiadomość dla nieistniejącej kolejki byłaby
  niedostarczalna, więc test to wyłapuje. Kolejki nie tworzy,
- trasa „z zewnątrz”: kolejka z pola „Kolejka”,
- trasa „na zewnątrz” z „Wyrażeniem miejsca docelowego”: jej statyczny klucz
  trasowania nie jest sprawdzany, bo wyrażenie go zastępuje. Przy giełdzie
  domyślnej nie zostaje więc nic do sprawdzenia, przy nazwanej giełdzie
  sprawdzana jest sama giełda.

Wyniki:

- „Wszystkie miejsca tras istnieją.” - każde miejsce jest na serwerze,
- „Miejsca tras są gotowe. Brakującą kolejkę mostek utworzy przy pierwszym
  uruchomieniu trasy.” - brakuje kolejki trasy z włączonym „Utwórz kolejkę,
  jeśli jej nie ma (trwała)”, to nie jest błąd,
- „Nie ma miejsc do sprawdzenia.” - brak tras do sprawdzenia; tak kończy się
  zawsze test mostka MQTT (tematy MQTT nie muszą wcześniej istnieć) oraz test
  w kroku „Połączenie” kreatora, który idzie bez tras,
- kod `place_missing`: „Brakuje miejsca trasy w drugim systemie.” (giełda albo
  kolejka nie istnieje), podpowiedź „Utwórz brakującą giełdę lub kolejkę albo
  popraw trasę.”,
- kod `place_refused`: „Serwer nie pozwala na miejsce trasy.” (login nie ma
  prawa do tej giełdy lub kolejki), z **własną podpowiedzią o prawach**: „Sprawdź
  w RabbitMQ, czy login ma prawo zapisu do giełdy lub odczytu kolejki
  (uprawnienia hosta wirtualnego).” RabbitMQ sprawdza uprawnienia także przy
  deklaracji pasywnej (sprawdzone na RabbitMQ 4.4.1: login bez żadnych praw w
  vhoście dostaje `place_refused` i dla giełdy, i dla kolejki); patrz
  „Uprawnienia w RabbitMQ”,
- kod `queue_locked`: „Kolejkę trzyma na wyłączność inne połączenie.” (RabbitMQ
  odpowiada 405: kolejka jest wyłączna, `exclusive`, i należy do innego
  połączenia), podpowiedź jak przy `place_missing` („Utwórz brakującą giełdę lub
  kolejkę albo popraw trasę.”). Ten kod wynika z mapowania odpowiedzi 405 w
  kodzie i z testów jednostkowych; nie był wywołany na prawdziwym brokerze,
- w szczegółach błędu jest `route=<identyfikator trasy>` pierwszej trasy, która
  nie przeszła; test zatrzymuje się na niej. **Okno wyniku nazywa tę trasę**
  słowami, nie identyfikatorem: do tekstu błędu dopisuje „Trasa: ↑ <topik> →
  <miejsce>” dla trasy „na zewnątrz” albo „Trasa: ↓ <topik> ← <miejsce>” dla
  trasy „z zewnątrz”. Trasa z
  nieprawidłowymi ustawieniami daje „Ustawienia są błędne.”, a inny błąd
  sprawdzenia (na przykład przerwane połączenie) „Nie udało się połączyć.”; przy
  przekroczeniu czasu kroku do tego tekstu dochodzi „Przekroczono czas.”.

W kreatorze test w kroku „Połączenie” idzie bez tras, więc szósty krok mówi
„Nie ma miejsc do sprawdzenia.”. W kroku „Trasy” kreator RabbitMQ ma dodatkowy
przycisk **„Sprawdź miejsca docelowe”**, który uruchamia ten sam test z trasami
dodanymi do tej pory. Na stronie mostka „Sprawdź połączenie” sprawdza zapisane
trasy.

Adresy podlegają regułom bezpieczeństwa: adres usługi metadanych chmury i
adresy lokalne łącza (`169.254.0.0/16`, `fe80::/10`) są zawsze odrzucane,
adresy loopback i `localhost` tylko w środowisku Dev („Adresy loopback i
localhost są dozwolone tylko w środowisku Dev.”). Adresy sieci prywatnych są
dozwolone. Nazwa jest rozwiązywana przy każdym połączeniu - adresy są sprawdzane regułami,
a połączenie idzie po adresie IP.

#### RabbitMQ: połączenie, czasy i dwa połączenia mostka

- **Host wirtualny.** Giełdy, kolejki i uprawnienia RabbitMQ leżą w hoście
  wirtualnym (vhost). Użytkownik mostka musi mieć do niego dostęp; gdy
  vhost nie istnieje albo użytkownik nie ma do niego prawa, broker odmawia już
  przy otwieraniu połączenia, a mostek zgłasza `vhost_not_allowed` (patrz
  „Błędy trasy”). Hasło zostało przy tym przyjęte, więc to nie jest „Odmowa
  logowania” i nie liczy się do trzech odmów z rzędu.
- **Heartbeat** („Sprawdzanie połączenia (s)”, domyślnie 30, zakres 5-1200;
  0 jest odrzucane, bo heartbeat to jedyny sposób wykrycia martwego serwera).
  Wartość jest proponowana brokerowi przy otwieraniu połączenia; jak broker
  uzgodni ją z własnym ustawieniem, zależy od brokera i nie było sprawdzane.
  Zamrożony broker (proces zatrzymany, połączenie TCP nadal otwarte) mostek
  wykrywa w ciągu około dwóch heartbeatów (test chaosu: granica 2 × heartbeat
  plus 3 s). Trasy zgłaszają wtedy `timeout` („Serwer nie odpowiedział na
  czas”), stan „Ponawia połączenie”, a po odmrożeniu brokera wracają same.
- **Czasy.** „Czas na połączenie (ms)” (domyślnie 10000, 1000-120000) obejmuje
  całe nawiązanie: TCP, TLS, logowanie i otwarcie vhosta. „Czas na odpowiedź
  (ms)” (domyślnie 30000, 1000-300000) to limit na jedną partię wysyłki
  (czekanie na potwierdzenia brokera), na jedną deklarację, subskrypcję lub
  otwarcie kanału i na potwierdzenie odebranych wiadomości. Partia wysłana, ale
  niepotwierdzona w tym czasie, jest ponawiana, a mostek otwiera nowe
  połączenie (ostatni błąd „Nie udało się wysłać wiadomości”).
- **Dwa połączenia na mostek i node.** Mostek RabbitMQ otwiera na każdym
  nodzie, który go obsługuje, do dwóch połączeń AMQP. W panelu RabbitMQ mają
  nazwy `tf-<8 znaków id instancji>-<8 znaków id mostka>-ctl` i `-pub`:
  - `-ctl` (sterujące) otwiera się od razu. Niesie kanały tras „z zewnątrz”
    (po jednym na trasę: odbiór i potwierdzenia), deklaracje pasywne i
    tworzenie kolejek. Nigdy nie publikuje.
  - `-pub` (publikujące) otwiera się dopiero przy pierwszej wysyłce, więc mostek
    tylko z trasami „z zewnątrz” trzyma jedno połączenie. Niesie po jednym
    kanale z potwierdzeniami wydawcy na trasę „na zewnątrz”.
  - Powód podziału: gdy RabbitMQ ma alarm pamięci albo dysku, blokuje
    połączenia, które publikują, i przestaje z nich czytać. Gdyby trasy „z
    zewnątrz” siedziały na tym samym połączeniu, ich potwierdzenia przestałyby
    płynąć. Dzięki osobnemu połączeniu sterującemu potwierdzenia odbioru idą
    dalej, gdy publikowanie jest zablokowane.
- **Zablokowany serwer (`broker_blocked`).** Mostek zna stan blokady
  połączenia publikującego (RabbitMQ wysyła `connection.blocked` przy alarmie
  pamięci lub dysku i `connection.unblocked` po jego zdjęciu). Dopóki blokada
  trwa, trasy „na zewnątrz” niczego nie publikują i zgłaszają `broker_blocked`
  („Serwer wstrzymał przyjmowanie (mało pamięci lub dysku)”). Połączenie
  zostaje, nie ma pętli rozłączeń; stan trasy to „Ponawia połączenie”, a
  wysyłka rusza sama po zdjęciu alarmu. Wiadomości z topiku czekają w TentaBus
  (zaległość rośnie, pamiętaj o retencji). Jeśli blokada pojawi się w trakcie
  wysyłki partii, niepotwierdzone wiadomości są ponawiane z tym samym kodem. Trasy „z
  zewnątrz” nie są dotknięte. Co zrobić: zdjąć alarm w RabbitMQ (zwolnić
  pamięć lub miejsce na dysku); po stronie mostka nic nie trzeba zmieniać.

### Krok 3: „Którędy płyną wiadomości?”

Dodaj co najmniej jedną trasę (opis pól w rozdziale „Trasy”). Kreator odrzuca
trasę, która razem z inną trasą tego mostka tworzy pętlę („Ta trasa zrobiłaby
pętlę”).

### Krok 4: „Co zobaczy mostek”

Tabela „Topik / Czytanie / Zapis / Co widzi mostek” pokazuje prawa, które klucz
mostka dostanie z tras. Wybierz, jak mostek widzi dane wysyłane na zewnątrz:

- „Tak jak „Wszyscy” (zalecane)”: mostek widzi dane według reguły ukrywania pól
  dla „Wszyscy”, osobno w każdym topiku,
- „Własna zasada tylko dla tego mostka”: po utworzeniu mostka kreator
  proponuje edytor „Ukrywanie danych” z kluczem mostka jako podmiotem.

Mostek powstaje wstrzymany niezależnie od wyboru. Kreator nie blokuje
włączenia, więc włącz mostek dopiero po ustawieniu reguły. Bez niej mostek widzi
dane według reguły „Wszyscy”, a jeśli topik ma reguły tylko dla osób, grup lub
addonów, odczyt jest odrzucany.

Opcja „pełne dane” (mostek widzący wszystkie pola mimo reguł ukrywania) **nie
jest zaimplementowana**: nie ma jej w kreatorze, na stronie mostka ani w
serwerze. Dostępne są wyłącznie dwa wybory powyżej, więc to, co wychodzi na
zewnątrz, zawsze podlega regułom ukrywania pól.

### Krok 5: „Sprawdź i utwórz”

Podsumowanie: nazwa, rodzaj, adres, logowanie, trasy, klucz („Mostek: <nazwa>,
bez tokenu”), prawa klucza, widoczność danych, „Stan po utworzeniu: wstrzymany”.
Dla tras na zewnątrz pojawia się ostrzeżenie „Dane opuszczą system”: po
włączeniu mostka wiadomości z wymienionych topików będą wysyłane do wskazanego
serwera, a tego, co już wyszło, nie da się cofnąć po stronie zewnętrznego
systemu. Utworzenie mostka, klucza i praw zapisuje się w audycie osobnymi
wpisami.

### Krok 6: „Mostek <nazwa> jest gotowy”

Mostek jest **wstrzymany** i niczego jeszcze nie przenosi. Przyciski: „Włącz
mostek”, „Otwórz mostek”, „Zamknij” (oraz „Ustaw zasadę ukrywania”, jeśli
wybrano własną zasadę). Jeśli hasła lub klucza nie udało się zapisać, kreator
mówi „Nie udało się zapisać hasła lub klucza”; mostek istnieje i hasło ustawia
się na jego stronie w sekcji „Połączenie”.

Po „Włącz mostek” stan przez kilkanaście sekund może mówić „Uruchamia się…”,
zanim nody zgłoszą pierwszy raport.

## Strona mostka

Kliknięcie mostka na liście otwiera jego stronę z menu sekcji: „Stan”,
„Połączenie”, „Trasy”, „Dane i dostęp”, „Nieprzetworzone”, „Dziennik”,
„Zaawansowane”. Na górze są przyciski „Sprawdź połączenie” oraz „Wstrzymaj”
albo „Włącz”.

- „Stan”: „Wymaga uwagi” (ostrzeżenia i przyciski naprawcze), kafle („Wiadomości
  na sekundę”, „Czeka na wysłanie”, „Nieprzetworzone”, „Połączenie”), tabela
  „Gdzie działa” (node, stan, protokół, data ważności certyfikatu), tabela
  „Trasy” (stan, wiadomości, zaległość, ostatni błąd, odrzucone) i wykres
  „Ostatnie 24 godziny”. Wykres pokazuje wiadomości w kwadransach i **tylko z
  tego noda**; raporty starsze niż minuta są oznaczone jako nieaktualne.
- „Połączenie”: wartości tylko do odczytu oraz przyciski „Zmień połączenie”,
  „Zmień…” przy haśle („Zmień hasło”) i przy certyfikacie („Zmień
  certyfikat”). Przy kilku serwerach wiersz nazywa się „Adresy” i wylicza je w
  kolejności prób („Serwery w kolejności, w jakiej mostek je próbuje: kolejny
  jest używany, gdy wcześniejsze nie odpowiadają.”); przy jednym to „Adres”.
  Ustawiona „Najniższa wersja TLS” ma własny wiersz. Hasła i klucze pokazują
  wyłącznie „ustawione <data> przez <kto>” albo „nie ustawiono”.
- „Trasy”: tabela z kolumnami „Trasa”, „Potwierdzanie”, „Nagłówki”, „Włączona”
  („tak” albo „nie”) i „Wiadomości”, z przyciskami „Dodaj trasę”, „Zmień”,
  „Usuń”. Pod linią trasy „na zewnątrz” widać to, co ustawia ponad miejscem:
  „Miejsce docelowe: <wyrażenie>”, „Dodane nagłówki: <nazwy>” i „Wysyła
  nagłówki pochodzenia”; trasa z wyrażeniem miejsca docelowego zamiast
  stałego miejsca pokazuje „(wg wyrażenia miejsca docelowego)”.
- „Dane i dostęp”: karta „Klucz mostka”, tabela „Prawa do topików” z przyciskami
  „Podgląd jak widzi mostek” i „Reguły”.
- „Nieprzetworzone”: topiki tras z liczbą wiadomości i przyciskiem „Otwórz”.
- „Dziennik”: 50 najnowszych zmian i zdarzeń mostka.
- „Zaawansowane”: identyfikator, środowisko, daty, „Wersja konfiguracji” oraz
  „Strefa zagrożenia” z przyciskiem „Usuń mostek”. Pod nimi jest podpowiedź:
  „Miejsce, od którego trasy na zewnątrz czytają topik, zmienisz w zakładce
  Odbiorcy, w grupie tego mostka.” Ta sekcja sama niczego nie przesuwa; jak to
  zrobić, opisuje rozdział „Od czego startuje trasa „na zewnątrz””.

Zmiana połączenia: **zmiana adresu lub portu serwera, a także dodanie,
usunięcie lub podmiana serwera na liście usuwa zapisane hasło i klucz**
(„Zmienił się adres serwera, więc zapisane hasło i klucz zostaną usunięte.
Ustawisz je ponownie.”; sama zmiana kolejności serwerów ich nie usuwa). To
zabezpieczenie przed wysłaniem sekretu do obcego serwera. Zapis oparty na starej kopii konfiguracji (ktoś zmienił mostek
w międzyczasie) jest odrzucany z komunikatem „Ktoś zmienił ten mostek w
międzyczasie” (`bus.bridge_changed`); strona odświeża się.

## Trasy

Okno „Dodaj trasę do <nazwa>” (w kreatorze: „Nowa trasa”) ma pola wspólne i
pola zależne od rodzaju mostka. Pola wspólne:

| Pole | Dla kierunku | Wartości |
| --- | --- | --- |
| „Kierunek” | wszystkie | „Na zewnątrz”, „Z zewnątrz”, „W obie strony” |
| „Topik” | wszystkie | topik tej instancji |
| „Klucz wiadomości” | z zewnątrz | MQTT: „Bez klucza” (domyślnie), „Wyliczony z wiadomości (wyrażenie)”. RabbitMQ: „Identyfikator wiadomości” (domyślnie), „Bez klucza”, „Wyliczony z wiadomości (wyrażenie)”. Przy wyrażeniu pojawia się pole „Wyrażenie klucza”, np. `payload.patient`; wynik musi być tekstem albo liczbą |
| „Nagłówki wiadomości” | wszystkie | „Wszystkie”, „Tylko wskazane” (pole „Nazwy nagłówków”, jedna w linii), „Żadne” |
| „Gdy topik odrzuci wiadomość” | z zewnątrz | „Odłóż do Nieprzetworzonych” (domyślnie), „Porzuć” |

Pola MQTT:

| Pole | Dla kierunku | Wartości |
| --- | --- | --- |
| „Miejsce w drugim systemie” | na zewnątrz | nazwa tematu MQTT, np. `szpital/wyniki`; bez `+`, `#` i bez `$` na początku; może być puste, gdy trasa ma „Wyrażenie miejsca docelowego” |
| „Filtry tematów” | z zewnątrz | jeden w linii, 1-32; wolno `+` i `#`; `$share/` jest odrzucane |
| „Potwierdzanie dostarczenia” | na zewnątrz | „Bez potwierdzania”, „Co najmniej raz”, „Dokładnie raz” |
| „Wiadomości zapamiętywane przez serwer” | na zewnątrz | „Nie zapamiętuj”, „Zawsze zapamiętuj”, „Według nagłówka wiadomości” |
| „Potwierdzanie zapisu” | z zewnątrz | „Bez potwierdzania”, „Po zapisie w topiku” |
| „Wiadomości zapamiętane na serwerze” | z zewnątrz | „Przyjmuj”, „Pomijaj” |

Pola RabbitMQ:

| Pole | Dla kierunku | Wartości |
| --- | --- | --- |
| „Giełda (exchange)” | na zewnątrz | nazwa giełdy; puste = giełda domyślna, która kieruje do kolejki o nazwie równej kluczowi trasowania; do 255 bajtów |
| „Klucz trasowania (routing key)” | na zewnątrz | do 255 bajtów; przy pustej giełdzie wymagany (albo wyrażenie miejsca docelowego), przy nazwanej może być pusty |
| „Odkładaj wiadomość, której żadna kolejka nie przyjmie” | na zewnątrz | pole wyboru, domyślnie zaznaczone (`mandatory`) |
| „Kolejka” | z zewnątrz | nazwa kolejki, z której mostek odbiera; do 255 bajtów; jedna kolejka na jedną trasę „z zewnątrz” w mostku („Inna trasa tego mostka odbiera już z tej kolejki.”) |
| „Utwórz kolejkę, jeśli jej nie ma (trwała)” | z zewnątrz | pole wyboru, domyślnie wyłączone; nazwy zaczynające się od `amq.` nie mogą być tworzone |
| „Rodzaj tworzonej kolejki” | z zewnątrz, tylko z „Utwórz kolejkę…” | „Replikowana (quorum)” (domyślnie), „Klasyczna” |
| „Ile wiadomości mostek pobiera naraz” | z zewnątrz | 1-2000, domyślnie 500 (prefetch) |

Trasa RabbitMQ nie ma wyboru potwierdzania (QoS): trasa „na zewnątrz” zawsze
publikuje z potwierdzeniami brokera, a trasa „z zewnątrz” potwierdza „Po zapisie
w topiku” (kreator pokazuje to jako tekst, nie jako pole).

W „Zaawansowane ustawienia trasy” (zwinięte; rozwijają się same, gdy trasa
„na zewnątrz” ma któreś z trzech pierwszych pól):

| Pole | Dla kierunku | Wartości |
| --- | --- | --- |
| „Wyrażenie miejsca docelowego” | na zewnątrz | opcjonalne wyrażenie CEL; MQTT: temat każdej wiadomości, RabbitMQ: jej klucz trasowania; ma pierwszeństwo przed polem miejsca (rozdział „Mapowanie i wyrażenia”) |
| „Dodane nagłówki” | na zewnątrz | opcjonalnie, jeden w linii: `nazwa = wyrażenie CEL`, np. `zrodlo = 'tentaflow'` |
| „Wysyłaj nagłówki pochodzenia” | na zewnątrz | pole wyboru, domyślnie wyłączone |
| „Typ treści” | na zewnątrz | „Taki jak w topiku” albo „Stały” z polem „Stały typ treści” |
| „Największa liczba przejść” | wszystkie | 1-32, domyślnie 3 |
| „Zezwól na echo” | wszystkie | pole wyboru, domyślnie wyłączone |

Poza tą sekcją, na końcu okna „Zmień trasę w <nazwa>” (tylko dla zapisanej
trasy; nowa trasa jest zawsze włączona), jest pole wyboru „Trasa włączona”
(podpowiedź: „Wyłączona trasa nie przesyła wiadomości, a pozostałe trasy mostka
działają dalej.”). Opisuje je podrozdział „Włączanie i wyłączanie trasy”.

### Trasa „na zewnątrz”

- **Miejsce.** Wiadomość jest publikowana na wskazany temat MQTT. Jeśli trasa
  ma „Wyrażenie miejsca docelowego”, temat każdej wiadomości wylicza to wyrażenie
  (ma pierwszeństwo przed polem „Miejsce w drugim systemie”; gdy pole jest
  puste, wyrażenie jest jedynym źródłem tematu). Wynik, który nie jest
  poprawnym tematem (znaki `+`, `#`, `$` na początku, pusty), jest błędem
  trwałym tej jednej wiadomości.
- **Potwierdzanie** to poziom QoS MQTT: „Bez potwierdzania” = QoS 0, „Co
  najmniej raz” = QoS 1 (domyślnie), „Dokładnie raz” = QoS 2. Mostek przesuwa
  offset odbiorcy w TentaBus dopiero po potwierdzeniu przez serwer: dla QoS 1
  po PUBACK, dla QoS 2 po PUBCOMP, dla QoS 0 od razu po zapisie do gniazda
  (bez żadnego potwierdzenia). „Dokładnie raz” dotyczy odcinka mostek - serwer
  MQTT; gwarancja całości zostaje „co najmniej raz” (rozdział „Gwarancje
  dostarczania i duplikaty”).
- **Zapamiętywanie** (flaga retain): „Według nagłówka wiadomości” czyta nagłówek
  `mqtt.retain` rekordu (wartości `1`, `true`, `yes`). Sam nagłówek nie jest
  wysyłany dalej.
- **Wiadomość** jest wysyłana z kluczem pomijanym (MQTT nie ma klucza wiadomości)
  i z nagłówkami według wyboru. Nagłówki w MQTT 5 idą jako właściwości
  użytkownika (tekst; bajty nie będące UTF-8 jako `base64:<base64>`), typ
  treści jako „content type”, `correlation-id` jako „correlation data”. **W MQTT
  3.1.1 nagłówków nie ma w ogóle** (ani `tf-msg-id`, ani typu treści).
- Nagłówki proweniencji `tf.*` (kto, organizacja, pochodzenie) **domyślnie** nie
  wychodzą na zewnątrz; wychodzą tylko z włączonym polem „Wysyłaj nagłówki
  pochodzenia” (rozdział „Mapowanie i wyrażenia”). Mostek zawsze dopisuje
  własne: `tf-msg-id`, `tf-bridge-origin`, `tf-hops`. „Dodane nagłówki” też
  idą jako właściwości użytkownika MQTT 5.

### Trasa „z zewnątrz”

- **Filtry** są subskrybowane na serwerze. Subskrypcje współdzielone (`$share/`)
  nie są obsługiwane.
- **Potwierdzanie zapisu**: „Po zapisie w topiku” (QoS 1) to potwierdzenie dla
  serwera dopiero po zapisaniu wiadomości do topiku (możliwe powtórki).
  „Bez potwierdzania” (QoS 0) jest najszybsze, ale wiadomość może zginąć. QoS 2
  dla tras „z zewnątrz” nie jest oferowany (`in_qos2_unsupported`: „Trasa z
  zewnątrz nie obsługuje potwierdzania „dokładnie raz”.”).
- **Sesja.** Każda trasa „z zewnątrz” ma własnego klienta MQTT i trwałą sesję
  (stały identyfikator klienta, `clean start` wyłączone). Serwer kolejkuje
  wiadomości QoS 1 podczas przerwy. W MQTT 5 serwer trzyma sesję przez „Czas
  pamiętania sesji (s)” (domyślnie 3600 s, liczone od rozłączenia). W MQTT 3.1.1
  protokół nie przenosi tego czasu - jak długo serwer trzyma sesję, zależy od
  ustawień serwera (np. `persistent_client_expiration` w Mosquitto). Po tym
  czasie serwer może sesję usunąć razem z kolejką.
- **Wiadomości zapamiętane przez serwer** (retained): „Przyjmuj” dostarcza je
  z nagłówkiem `mqtt.retained`; „Pomijaj” potwierdza je i odrzuca.
- Wiadomość z zewnątrz dostaje nagłówki: zewnętrzne (te, których nazwa
  zaczyna się od `tf`, z przedrostkiem `ext.`), `ext.source` (np.
  `mqtt://<serwer>/<temat>`), `ext.src_id`, a z MQTT 5 także `correlation-id`.
  Nagłówki `tf.*` (kto zapisał, pochodzenie) **stempluje TentaBus** i nie da
  się ich podrobić przez mostek: rekord ma `tf.actor_kind=api_key`,
  `tf.actor=<uid klucza mostka>`, `tf.origin=bridge`.
- Zapis idzie zwykłą ścieżką publikacji, więc obowiązują: wzór wiadomości
  topiku (sprawdzanie `off`/`warn`/`dlq`), limit rozmiaru, kwoty, klucz
  idempotencji topiku i reguły ukrywania pól dla zapisu.
- Trasa „z zewnątrz” działa na **jednym** nodzie: tym, który prowadzi partycję 0
  topiku (od co najmniej sekundy stabilnej roli). Na pozostałych nodach ma stan
  „Gotowy”. Trasa „na zewnątrz” działa na każdym nodzie, który prowadzi
  jakąkolwiek partycję topiku, i czyta tylko te partycje.
- **Klucz wiadomości** (pole „Klucz wiadomości”, także dla MQTT): wiadomość z
  MQTT nie ma klucza, więc domyślnie („Bez klucza”) trafia do topiku bez klucza.
  „Wyliczony z wiadomości (wyrażenie)” wylicza klucz wyrażeniem CEL nad
  `{payload, key, headers, topic, partition, offset}`; wynik musi być tekstem
  albo liczbą, a wyrażenie, którego wynik nie jest ani jednym, ani drugim (na
  przykład brakujące pole), jest błędem mapowania tej wiadomości
  (`dlq.bridge_reason=mapping`).

### Trasa RabbitMQ „na zewnątrz”

- **Miejsce.** Wiadomość jest publikowana na giełdę z „Giełda (exchange)” z
  kluczem trasowania z „Klucz trasowania (routing key)”. Puste pole giełdy to
  giełda domyślna (`""`): RabbitMQ kieruje wtedy wiadomość do kolejki o nazwie
  równej kluczowi trasowania, więc klucz jest wymagany („Przy giełdzie domyślnej
  podaj klucz trasowania (nazwę kolejki) albo wyrażenie miejsca docelowego.”).
  „Wyrażenie miejsca docelowego” (zaawansowane ustawienia trasy), jeśli jest
  ustawione, wylicza klucz trasowania każdej wiadomości i ma pierwszeństwo
  przed polem „Klucz trasowania (routing key)”; giełda zostaje ta z pola.
  Wynik dłuższy niż 255 bajtów albo z bajtem NUL jest błędem trwałym tej jednej
  wiadomości. Giełdy mostek nie tworzy i z niczym nie wiąże.
- **Potwierdzenia wydawcy.** Kanał trasy działa w trybie potwierdzeń: mostek
  przesuwa offset odbiorcy w TentaBus dopiero po potwierdzeniu (`basic.ack`) od
  brokera. Wiadomości są trwałe (`delivery_mode=2`). Partia idzie jednym
  przebiegiem w kolejności topiku, a wynik jest oceniany dla każdej wiadomości:
  - **ack bez zwrotu** - dostarczona, offset może iść dalej,
  - **nack** od brokera (np. wewnętrzny błąd brokera albo kolejka z
    przepełnieniem `reject-publish`) - **ponowienie**: wiadomość i wszystkie
    po niej w tej partycji czekają, mostek ponawia z odstępem w pierwotnej
    kolejności, połączenie zostaje, trasa pokazuje stan „Ponawia połączenie”
    i ostatni błąd „Nie udało się wysłać wiadomości” (`send`), nic nie trafia
    do „Nieprzetworzonych”,
  - **zwrot (unroutable)** - patrz „Odkładaj wiadomość…” niżej,
  - brak potwierdzenia w „Czasie na odpowiedź” albo zamknięcie kanału -
    ponowienie z nowym kanałem; zamknięcie kanału przez błąd trasy
    (`exchange_not_found`, `topic_not_authorized` i podobne) dotyczy tylko tej
    trasy, a nie połączenia ani innych tras.
- **„Odkładaj wiadomość, której żadna kolejka nie przyjmie”** (`mandatory`,
  domyślnie włączone). Wiadomość, do której giełda nie znalazła żadnej kolejki
  (zła nazwa kolejki przy giełdzie domyślnej, brak powiązania giełdy z
  kolejką), broker zwraca nadawcy (`basic.return`, kod 312). Mostek traktuje to
  jako błąd trwały tej wiadomości: liczy próby według ustawień topiku
  (`max_delivery_attempts` i odstęp, jak dla innych błędów trwałych), a po ich
  wyczerpaniu odkłada kopię do **„Nieprzetworzonych”** (`dlq.reason=
  bridge_delivery_failed`, w szczegółach błędu jest `unroutable: no queue took
  the message (312)`) i idzie dalej. Zwrot jest przypisywany do
  wiadomości po jej `message_id`, nie po kolejności potwierdzeń; zwrot, którego
  nie da się przypisać do żadnej wiadomości partii, powoduje ponowienie
  potwierdzonych wiadomości (`unverified_return`), a nie uznanie ich za
  dostarczone. **Po wyłączeniu pola RabbitMQ po cichu wyrzuca takie
  wiadomości, a mostek uznaje je za dostarczone**: przy giełdzie domyślnej
  literówka w nazwie kolejki oznacza wtedy utratę danych bez śladu.
- **Nagłówek `message_id` i deduplikacja.** Każda wiadomość dostaje
  `message_id` (właściwość AMQP) oraz nagłówek `tf-msg-id` o tej samej
  wartości: `<8 znaków id instancji>/<topik>/<partycja>/<offset>`. Wartość jest
  stała dla danej wiadomości, więc odbiorca deduplikuje po niej duplikaty
  powstałe po zerwaniu połączenia lub zmianie lidera partycji. Pozostałe
  właściwości: `content_type` (według „Typu treści”), `correlation_id` (gdy
  dłuższy niż 255 bajtów, idzie tylko jako nagłówek `correlation-id`),
  nagłówki według „Nagłówków wiadomości” jako ciągi bajtów bez zmian
  (bez base64). „Dodane nagłówki” idą tak samo, jako ciągi bajtów. Nagłówki
  proweniencji `tf.*` domyślnie nie wychodzą na zewnątrz (wychodzą z polem
  „Wysyłaj nagłówki pochodzenia”); mostek zawsze dopisuje `tf-bridge-origin` i
  `tf-hops` (ochrona przed pętlą).
- **Kolejność** jest zachowana w obrębie partycji topiku: jedna trasa używa
  jednego kanału, offset przesuwa się tylko do końca nieprzerwanego prefiksu
  potwierdzonych wiadomości, a wiadomości dostarczone już za wiadomością, która
  zatrzymała partycję, nie są wysyłane drugi raz po ponowieniu. Między
  partycjami kolejności nie ma.
- **Wiadomość, której nie da się wysłać** (nazwa giełdy, klucz trasowania,
  typ treści, nazwa nagłówka albo `message_id` dłuższe niż 255 bajtów lub z
  bajtem NUL) jest błędem trwałym tej jednej wiadomości (próby, potem
  „Nieprzetworzone”). Wiadomość większa niż limit brokera (`max_message_size`)
  zamyka kanał błędem 406 i trasa zgłasza `message_too_large`; ustaw wtedy
  „Największa wiadomość (bajty)” na wartość nie większą niż limit brokera, a
  większe wiadomości trafią do „Nieprzetworzonych” przed wysłaniem.

### Trasa RabbitMQ „z zewnątrz”

- **Kolejka.** Mostek odbiera z kolejki z pola „Kolejka” jednym konsumentem na
  trasę, na kanale połączenia sterującego, z ustawieniem „Ile wiadomości mostek
  pobiera naraz” (`prefetch`, 1-2000, domyślnie 500): broker nie wysyła więcej
  niepotwierdzonych wiadomości. Pamięć trasy rośnie z prefetchem i rozmiarem
  wiadomości (prefetch × wiadomość), a RabbitMQ nie ogranicza prefetchu w
  bajtach; przy dużych wiadomościach zmniejsz prefetch.
- **„Utwórz kolejkę, jeśli jej nie ma (trwała)”.** Bez tego kolejka musi już
  istnieć (brak: `queue_not_found`). Z tą opcją mostek najpierw sprawdza
  deklaracją pasywną, czy kolejka jest, i **tylko gdy broker odpowie, że jej
  nie ma**, tworzy ją jako trwałą (`durable`, bez auto-usuwania, nie
  wyłączną) z argumentami `x-queue-type` (**„Replikowana (quorum)”** albo
  **„Klasyczna”** z pola „Rodzaj tworzonej kolejki”, domyślnie quorum) i
  `x-single-active-consumer=true`. Istniejącej kolejki mostek **nigdy** nie
  deklaruje ponownie ani nie zmienia, więc inne argumenty istniejącej kolejki
  nie powodują błędu. Pojedynczy aktywny konsument zachowuje kolejność, gdy
  przez chwilę dwa nody miałyby tę samą trasę (zmiana lidera); na kolejce
  istniejącej, utworzonej bez tej opcji, taka chwila może przemieszać kolejność
  (zasada „co najmniej raz” pozostaje).
- **Klucz wiadomości** (pole „Klucz wiadomości”): „Identyfikator wiadomości”
  (domyślnie) daje wiadomości w topiku klucz równy `message_id` nadanemu przez
  nadawcę w RabbitMQ (bez `message_id` klucza nie ma), „Bez klucza” pomija
  klucz, „Wyliczony z wiadomości (wyrażenie)” liczy go wyrażeniem jak w MQTT.
  `ext.src_id` to `message_id` nadawcy, a gdy go brak, `<kolejka>#<czas
  startu>-<licznik>`, unikalne dla dostarczenia.
- **Nagłówki wiadomości z zewnątrz**: nagłówki AMQP (ciągi bez zmian, liczby,
  logiczne, znaczniki czasu i dziesiętne jako tekst, tablice i tabele, w tym
  `x-death`, jako JSON), `content-type`, `amqp.exchange`, `amqp.routing_key`
  oraz `amqp.redelivered=1`, gdy broker oznaczył wiadomość jako powtórzoną.
  Nagłówki zaczynające się od `tf` dostają przedrostek `ext.`; `ext.source` to
  `amqp://<serwer>` + vhost + `/<kolejka>`, np. `amqp://rabbit/tf/kolejka` dla
  vhosta `/tf` i `amqp://rabbit//kolejka` dla `/`; `correlation-id` pochodzi z
  właściwości `correlation_id`. Nagłówki `tf.*` stempluje TentaBus, jak dla
  MQTT.
- **Potwierdzenie po zapisie (co najmniej raz).** Mostek potwierdza wiadomość
  brokerowi (`basic.ack`) dopiero, gdy TentaBus ma ją zapisaną w topiku albo
  odłożoną do „Nieprzetworzonych”. Potwierdzenia idą w kolejności odbioru
  (jedno zbiorcze dla nieprzerwanego początku, inaczej pojedyncze). Przerwane
  połączenie przed potwierdzeniem oznacza, że broker odda wiadomość ponownie
  (z `amqp.redelivered`), a w topiku powstanie **duplikat**; mostek nie ma
  własnego klucza idempotencji, więc w razie potrzeby ustaw w topiku
  `idempotency_key` po stabilnym polu treści. Po utracie prowadzenia partycji 0
  trasa kończy konsumenta i zamyka kanał, a broker kolejkuje niepotwierdzone
  wiadomości z powrotem.
- **Odrzucenie przez topik.** Przy „Odłóż do Nieprzetworzonych” mostek zapisuje
  kopię w „Nieprzetworzonych”, po czym odrzuca wiadomość w brokerze
  (`basic.nack` bez ponownego kolejkowania). **Wiadomość znika wtedy z kolejki
  RabbitMQ** albo idzie do jej giełdy martwych listów (DLX), jeśli kolejka ją
  ma; zachowaj kopię z „Nieprzetworzonych”. Przy „Porzuć” wiadomość jest
  potwierdzana i liczona jako porzucona.
- **Mostek nigdy nie usuwa kolejek** ani giełd, także tych, które sam utworzył:
  usunięcie trasy lub mostka zostawia kolejkę w RabbitMQ z jej wiadomościami;
  odbiorca kończy tylko swój konsument. Usuń kolejkę ręcznie, gdy jej nie
  potrzebujesz.
- **Zniknięcie kolejki w trakcie pracy** (usunięta w RabbitMQ): trasa zgłasza
  `queue_not_found`, ponawia sama i rusza po ponownym utworzeniu kolejki.
- **Placement.** Jak dla MQTT: jeden node, lider partycji 0 topiku. Dwie trasy
  „z zewnątrz” jednego mostka nie mogą odbierać z tej samej kolejki.

### Od czego startuje trasa „na zewnątrz”

Nowa trasa **nie** wysyła historii topiku. Kreator mówi to wprost: „Wiadomości z
tego topiku zaczną wychodzić na zewnątrz od najnowszych, a nie od początku
topiku.” Dokładnie:

- Odbiorca trasy (grupa) zaczyna od pierwszej wiadomości zapisanej od chwili
  dodania trasy minus 5 s zapasu na rozbieżność zegarów. Wiadomości
  opublikowane po dodaniu trasy są wysłane także wtedy, gdy mostek jest
  wstrzymany, jego klucz wyłączony albo sama trasa wyłączona.
- Jeśli żadna taka wiadomość jeszcze nie istnieje, start jest na końcu topiku.
- To samo dotyczy **zmiany topiku lub kierunku** istniejącej trasy: trasa dostaje
  nową chwilę startu i nowego odbiorcę.
- Trasa zapisana przed wprowadzeniem tego mechanizmu startuje od chwili
  utworzenia mostka.
- Gdy odbiorca ma już zapisany offset na partycji, wznawia od niego, bez
  względu na czas.
- Granularność: porównywany jest czas początku paczki zapisu. Paczka, która
  zaczęła się przed chwilą startu (poza zapasem 5 s), jest pominięta w całości.
  Kilka sekund wiadomości może zostać odczytanych dwa razy (duplikaty), a nie
  zgubionych.

**Zmiana miejsca, od którego trasa czyta.** Robi się to w zakładce
**„Odbiorcy”** TentaBus, nie na stronie mostka (sekcja „Zaawansowane” mostka
tylko o tym przypomina). Grupa trasy jest tam widoczna jako „Mostek <mostek> ·
trasa <topik> → <miejsce>” (rozdział „Nazwy grup odbiorców trasy „na
zewnątrz””). Po otwarciu odbiorcy sekcja „Miejsce czytania” pokazuje partycje,
a przycisk „Przesuń” w wierszu partycji otwiera okno „Przesuń miejsce czytania”
z wyborem: „Od najstarszej zachowanej wiadomości”, „Od najnowszej wiadomości”,
„Od wybranego numeru” albo „Od wybranej chwili”. Okno przed zapisem liczy, ile
wiadomości zostanie przeczytanych ponownie albo pominiętych. Przesuwać może
administrator topiku trasy (bez osobnych zasad dostępu topiku: administrator
instancji), a na nodzie, który prowadzi topik. Odbiorca trasy jest zwykłą
grupą, więc to jest to samo okno co dla każdego innego odbiorcy; jego skutek na
działającej trasie mostka nie był sprawdzany osobno.

### Włączanie i wyłączanie trasy

Pojedynczą trasę wyłącza się w oknie „Zmień trasę w <nazwa>” polem „Trasa
włączona” (tabela „Trasy” pokazuje to w kolumnie „Włączona”). Zapis działa
od razu, ale jak każda zmiana konfiguracji mostka restartuje jego pompy i
połączenie, więc także pozostałe trasy mostka na chwilę się przełączają.

- Wyłączona trasa nie ma pompy: nic nie wysyła ani nie odbiera, a jej stan w
  raporcie to „Wstrzymany” (`bridge_disabled`) przy włączonym mostku.
  Pozostałe trasy mostka i jego połączenie działają dalej. Okno zmiany trasy
  przypomina o tym przy wyłączaniu.
- **Trasa „na zewnątrz” włączona z powrotem wznawia od miejsca, w którym
  stanęła**: jej odbiorca (grupa) zostaje, razem z zapisanym offsetem, a
  chwila startu trasy się nie zmienia. Zostanie więc wysłane wszystko, co w
  topiku opublikowano w czasie wyłączenia („Włączenie trasy wznawia ją od
  ostatniej potwierdzonej wiadomości: zostanie wysłane wszystko, co
  opublikowano w topiku, gdy była wyłączona.” - ten tekst pokazuje okno przy
  włączaniu). Zaległość rośnie w TentaBus, więc obowiązuje retencja topiku:
  przy dłuższym wyłączeniu brakujące wiadomości są pomijane jako `data_gap`.
- Trasa „z zewnątrz” wyłączona nie odbiera; wiadomości czekają po stronie
  zewnętrznego serwera (RabbitMQ: w kolejce, MQTT: tak długo, jak trwa sesja
  serwera, „Czas pamiętania sesji (s)”). Mostek nie kasuje wtedy sesji MQTT, w
  przeciwieństwie do usunięcia trasy.
- Wyłączona trasa nie jest sprawdzana w teście połączenia (krok „Miejsca tras”)
  i nie bierze udziału w wykrywaniu pętli. Liczy się jednak przy unikalności
  kolejki: „Inna trasa tego mostka odbiera już z tej kolejki.” dotyczy także
  wyłączonych tras.

### Nazwy grup odbiorców trasy „na zewnątrz”

Odbiorca trasy ma grupę `k:<uid klucza mostka>.br-<id trasy>`, gdzie `<id
trasy>` to pełny identyfikator UUID trasy. Nazwa mieści się w zwykłej przestrzeni
grup klucza (`k:<uid>.<nazwa>`, jak w `docs/BUS_REST_INTEGRACJA.md`). W zakładce
„Odbiorcy” interfejs opisuje taką grupę zamiast surowej nazwy:

- nazwa: „Mostek <mostek> · trasa <topik> → <miejsce>”, znacznik „mostek” i
  podpis „odbiorca, którym zarządza mostek: czyta topik <topik>”,
- „zarządza nim mostek <mostek>” z przyciskiem „Otwórz mostek”,
- „mostek wstrzymany” albo „klucz mostka wyłączony”, gdy to zatrzymuje odbiorcę,
- „Odbiorca usuniętej trasy <8 znaków id>” ze znacznikiem „trasa usunięta” i
  podpisem „Trasa usunięta - odbiorca zostanie usunięty automatycznie.”

Odbiorców trasy nie usuwa się ręcznie: znikają razem z trasą lub mostkiem, na
każdym nodzie w ciągu kilku sekund (porzucone grupy, których nikt nie usunął,
są sprzątane po 10 minutach). Wstrzymanie takiej grupy w „Odbiorcach” zatrzymuje
trasę (stan „Wstrzymany przez administratora”); wznowienie uruchamia ją
ponownie.

### Pętle

Mostek chroni przed wysłaniem wiadomości z powrotem do tego samego topiku:

- trasa „na zewnątrz” dodaje `tf-bridge-origin=<8 znaków id instancji>.<8 znaków
  id mostka>` i zwiększa `tf-hops`; w obu kierunkach mostek pomija (potwierdza i
  liczy, bez wysyłki ani zapisu) wiadomość z własnym origin oraz taką, której
  `tf-hops` osiągnął „Największą liczbę przejść” (domyślnie 3),
- „Zezwól na echo” wyłącza dla trasy tylko sprawdzanie origin (podpowiedź:
  „Wyłącza dla tej trasy sprawdzanie, czy wiadomość wyszła z tego mostka. Limit
  przejść nadal obowiązuje.”); limit „Największej liczby przejść” obowiązuje
  nadal,
- MQTT 3.1.1 nie ma nagłówków, więc przy wersji „MQTT 3.1.1” i „Automatycznie”
  zapis konfiguracji odrzuca mostek, w którym temat trasy „na zewnątrz” pasuje
  do filtru trasy „z zewnątrz”, chyba że któraś z tych tras ma „Zezwól na
  echo”. Reguła dotyczy tylko włączonych tras, a trasa „na zewnątrz” z
  wyrażeniem CEL dla miejsca docelowego liczy się jako pasująca do każdego
  filtru. Przy jawnym „MQTT 5” serwer polega na nagłówkach.

### Mapowanie i wyrażenia

Mapowanie w interfejsie tworzą pola: „Nagłówki wiadomości”, „Typ treści”, (dla
tras „z zewnątrz”, w MQTT i w RabbitMQ) „Klucz wiadomości” z „Wyrażeniem
klucza” oraz (dla tras „na zewnątrz”) „Wyrażenie miejsca docelowego”, „Dodane
nagłówki” i „Wysyłaj nagłówki pochodzenia”. Bez pola w interfejsie zostaje tylko
wyrażenie klucza trasy „na zewnątrz” (`mapping.key`); edycja trasy w GUI
zachowuje je, jeśli istnieje w konfiguracji. Przekształcanie treści jest poza
mostkiem (rozdział „Ograniczenia”).

Wyrażenia (CEL, ten sam silnik co `idempotency_key` topiku) są liczone dla każdej
wiadomości z danych `{payload, key, headers, topic, partition, offset}`:
`payload` to JSON, a gdy treść nim nie jest, tekst; `headers` to nagłówki
rekordu jako tekst. Składnię wyrażenia sprawdza zapis trasy (błędne wyrażenie:
`bus.bridge_mapping_invalid`, „Ustawienia przenoszenia danych w trasie są
niepoprawne.”). Wynik musi być tekstem albo liczbą; inny (brak pola, wartość
logiczna, obiekt) jest błędem mapowania tej jednej wiadomości (dla trasy „na
zewnątrz” błąd trwały: próby, potem „Nieprzetworzone”). Błąd wyrażenia pokazuje
samo wyrażenie i rodzaj błędu, nigdy wartości z wiadomości.

- **„Wyrażenie miejsca docelowego”** (`mapping.destination`). MQTT: wynik to
  temat wiadomości; RabbitMQ: jej klucz trasowania (giełda zostaje z pola
  trasy). Ma pierwszeństwo przed polem miejsca (temat, klucz trasowania); gdy
  jest puste, obowiązuje pole. Przykłady z podpowiedzi w oknie:
  `'wyniki/' + payload.oddzial` (MQTT), `'wyniki.' + payload.oddzial` (RabbitMQ).
  Trasa z wyrażeniem nie wymaga stałego miejsca: formularz przyjmuje puste pole
  miejsca (MQTT) albo pusty klucz przy giełdzie domyślnej (RabbitMQ). Test
  połączenia nie sprawdza wtedy statycznego klucza trasowania (krok „Miejsca
  tras” w rozdziale „Krok 2”).
- **„Dodane nagłówki”** (`mapping.headers.extra`). Jeden nagłówek w linii:
  `nazwa = wyrażenie`. Wartość to wynik wyrażenia jako tekst. Nagłówki są
  dopisywane niezależnie od wyboru „Nagłówki wiadomości” (także przy „Żadne”).
  **Zastrzeżone nazwy** (`tf.*`, `tf-msg-id`, `tf-bridge-origin`, `tf-hops`)
  formularz odrzuca („Te nazwy są zarezerwowane: tf.*, tf-msg-id,
  tf-bridge-origin, tf-hops.”), tak samo powtórzoną nazwę („Nazwa nagłówka
  występuje dwa razy.”) i linię w złym formacie („Każda linia ma postać: nazwa =
  wyrażenie.”). Serwer przy zapisie sprawdza tylko składnię wyrażeń; gdyby
  zastrzeżona nazwa trafiła do konfiguracji inną drogą, każda wiadomość tej trasy
  byłaby błędem trwałym. W MQTT 3.1.1 nagłówków nie ma, więc dodane nagłówki
  idą tylko przez MQTT 5.
- **„Wysyłaj nagłówki pochodzenia”** (`mapping.include_provenance`, domyślnie
  wyłączone). Włączone, dołącza do wiadomości nagłówki o nazwach zaczynających się
  od `tf.`, które stempluje TentaBus przy zapisie do topiku (m.in. `tf.actor`
  i `tf.actor_kind`: kto opublikował, `tf.org`: organizacja, `tf.origin`: skąd).
  Idą wtedy niezależnie od wyboru „Nagłówki wiadomości”. Wyłączone, zostają
  wewnątrz TentaFlow. Wiadomości z topiku z regułą anonimizacji przed zapisem
  nie mają `tf.actor`. To dane o ludziach i organizacji, więc włączaj je
  świadomie (rozdział „Bezpieczeństwo i RODO”). W MQTT 3.1.1 nie ma ich jak
  przenieść.

## Dane i dostęp: co widzi mostek

Mostek czyta topik przez klucz, więc obowiązuje ta sama zasada ukrywania pól co
dla użytkownika, **zanim** dane wyjdą z systemu (maskowanie, hasze, ukrycie).
Kolejność rozstrzygania: reguła przypisana kluczowi mostka, potem reguła
„Wszyscy”. Jeśli topik ma reguły ukrywania dla osób, grup lub addonów, a żadna
nie obejmuje klucza mostka ani „Wszyscy”, odczyt jest odrzucany przy każdym
pobraniu (mostek nic nie wysyła). Trasa pokazuje ostatni błąd „Nie udało się
pobrać wiadomości z topiku”, ale jej stan się nie zmienia - może nadal pokazywać
„Działa”. Reguła innego klucza nie zamyka topiku.

W sekcji „Dane i dostęp”, tabela „Prawa do topików”, kolumna „Co widzi mostek”:
„wszystkie pola”, „widzi <n> pól”, „widzi <n> pól (reguła „Wszyscy”)”, „według
reguł ukrywania pól”, „nic: tylko zapisuje”. Przyciski „Podgląd jak widzi
mostek” (na prawdziwej wiadomości, tylko administrator) i „Reguły” otwierają
edytor „Ukrywanie danych” z kluczem mostka jako podmiotem. Reguła dla kierunku,
którego mostek nie ma na topiku, jest oznaczona „nieużywana”.

Na innych ekranach mostek jest widoczny tak: kafel „Mostki” w „Przeglądzie”
(i alert „Mostek <nazwa>: <stan>”), „Połączone mostki” w sekcji „Dostęp” topiku,
znacznik „MOSTEK” i „Zarządzany przez mostek” na liście kluczy. Topiku, na który
wskazuje trasa, nie da się usunąć („Topiku <topik> nie można usunąć: ma trasę w
mostku <mostek>. Usuń najpierw trasę.”).

## Gwarancje dostarczania i duplikaty

Mostek gwarantuje **co najmniej raz** w obu kierunkach. Nie obiecuje „dokładnie
raz”, także przy QoS 2 na odcinku do serwera MQTT.

**Na zewnątrz.**

- Offset odbiorcy przesuwa się tylko do końca nieprzerwanego prefiksu
  potwierdzonych wiadomości, więc kolejność w partycji jest zachowana.
- Błąd przejściowy (sieć, przekroczony czas, serwer niedostępny, kwota
  przekroczona w MQTT 5): bez licznika prób, ponawianie z odstępem, offset
  stoi. Zaległość rośnie w TentaBus, a jego **retencja jest buforem**. Jeśli
  przerwa jest dłuższa niż retencja topiku, brakujące wiadomości są pomijane i
  zapisane jako „Utracono wiadomości (retencja topiku)” (`data_gap`, stan trasy
  pokazuje błąd „W topiku brakuje części wiadomości”). Retencja topiku musi
  być dłuższa niż najdłuższa spodziewana awaria zewnętrznego serwera.
- Błąd trwały dla jednej wiadomości (większa niż „Największa wiadomość”, błąd
  wyrażenia mapowania, MQTT 5: brak uprawnień do tematu, nieprawidłowy temat,
  zły format, wiadomość większa niż limit serwera): liczone są próby według
  ustawień topiku (`max_delivery_attempts` i odstęp), po wyczerpaniu kopia
  trafia do „Nieprzetworzonych”, a offset idzie dalej.
- Po zerwaniu połączenia niepotwierdzone wiadomości są wysyłane ponownie, w
  pierwotnej kolejności. Jeśli serwer przyjął wiadomość, ale potwierdzenie
  zginęło, odbiorca zobaczy **duplikat**.
- **Awaria lidera partycji**: odbiorca na nowym liderze może powtórzyć wiadomości
  zatwierdzone w ostatnich ok. 0,5 s (okno replikacji offsetów) plus paczkę w
  drodze. Przy planowym przeniesieniu prowadzenia (ręcznie, łagodne zatrzymanie)
  tylko paczkę w drodze. Nigdy nie pomija wiadomości.
- **Klucz deduplikacji dla odbiorcy**: nagłówek `tf-msg-id` =
  `<8 znaków id instancji>/<topik>/<partycja>/<offset>`. Jest stały dla danej
  wiadomości, więc odbiorca może po nim odrzucać duplikaty. **Istnieje tylko w
  MQTT 5** (właściwość użytkownika); w MQTT 3.1.1 odbiorca nie ma żadnego
  identyfikatora do deduplikacji.

**Z zewnątrz.**

- Serwer dostaje potwierdzenie dopiero po zapisie wiadomości do topiku (albo po
  odłożeniu jej do „Nieprzetworzonych”). Potwierdzenia idą w kolejności odbioru
  i obejmują tylko nieprzerwany prefiks; reszta jest ponawiana przed
  odebraniem nowych wiadomości (brak potwierdzenia hamuje napływ).
- Jeśli potwierdzenie się nie uda, serwer dostarczy wiadomość ponownie, a w
  topiku powstanie **duplikat**. Mostek nie dodaje własnego klucza idempotencji;
  `ext.src_id` jest unikalny dla każdego dostarczenia i nie nadaje się do
  deduplikacji. Jeśli wiadomości niosą stabilny identyfikator w treści, ustaw w
  topiku klucz idempotencji (`idempotency_key`), a duplikaty zostaną odrzucone.
- „Bez potwierdzania” (QoS 0): wiadomość może zginąć przy awarii. Gdy TentaBus nie
  nadąża, a skrzynka odbiorcza mostka przekroczy ośmiokrotność budżetu bajtów,
  wiadomości QoS 0 są pomijane i liczone (błąd „Wiadomości zostały pominięte,
  bo nie dało się ich wysłać”).
- Po utracie prowadzenia partycji 0 trasa nie potwierdza niczego i oddaje sesję
  serwerowi, który ponowi wiadomości nowemu liderowi.

**RabbitMQ.** Te same zasady „co najmniej raz”, z tymi różnicami, że:

- potwierdzeniem trasy „na zewnątrz” jest `basic.ack` z trybu potwierdzeń
  wydawcy, a zwrot niepotrafiącej trafić do żadnej kolejki wiadomości
  (`mandatory`) i nack mają osobne skutki (podrozdział o trasie RabbitMQ na
  zewnątrz),
- klucz deduplikacji `tf-msg-id` (i `message_id`) jest **zawsze**, bo AMQP ma
  nagłówki,
- zerwanie połączenia w trakcie partii powoduje ponowienie niepotwierdzonych
  wiadomości (duplikaty możliwe), a przy awarii lidera partycji obowiązuje to
  samo okno powtórek co w MQTT,
- trasa „z zewnątrz” potwierdza w brokerze po zapisie w topiku; zerwane
  połączenie oznacza powtórne dostarczenie przez RabbitMQ z
  `amqp.redelivered`.

**Co zbadano.** Zero strat i zero naruszeń kolejności w testach chaosu MQTT
(restarty brokera, `kill -9`, utrata pakietów, opóźnienia, zamrożony broker);
duplikaty były obecne i oczekiwane. Dla RabbitMQ istnieją analogiczne testy
chaosu (restarty brokera, zabicie połączenia sterującego i publikującego,
zamrożony broker, opóźnienia i reset połączenia, alarm pamięci, kolejka i
giełda usunięte pod trasą, przeniesienie prowadzenia partycji; plik
`tentaflow-core/tests/bus_bridge_amqp_chaos.rs`, uruchamiane przez
`scripts/bus-bridge-gates.sh`); ich wyniki nie są zapisane w tym dokumencie.
Liczby są w rozdziale „Wydajność i gwarancje (pomiary)”.

## Nieprzetworzone wiadomości (kolejka błędów)

Wiadomości, których mostek nie dostarczył albo nie zapisał, trafiają do
„Nieprzetworzonych” topiku (techniczna nazwa topiku: `__dlq.<topik>`), razem z
treścią. Kopia dziedziczy reguły ukrywania pól topiku źródłowego. W sekcji
mostka „Nieprzetworzone” widać topiki jego tras i liczbę czekających wiadomości
(ze wszystkich źródeł, nie tylko z tego mostka).

Nagłówki kopii:

| Nagłówek | Znaczenie |
| --- | --- |
| `dlq.reason` | `bridge_delivery_failed` (trasa na zewnątrz nie dostarczyła) albo `bridge_rejected` (topik odrzucił wiadomość z zewnątrz) |
| `dlq.bridge` | nazwa mostka |
| `dlq.bridge_id` | identyfikator mostka |
| `dlq.bridge_route` | identyfikator trasy |
| `dlq.bridge_direction` | `in` albo `out` |
| `dlq.bridge_external` | miejsce trasy po drugiej stronie (MQTT: filtry trasy „z zewnątrz” połączone przecinkiem albo temat trasy „na zewnątrz”; RabbitMQ: kolejka trasy „z zewnątrz” albo `giełda / klucz trasowania` trasy „na zewnątrz”, przy giełdzie domyślnej sam klucz; do 120 znaków; brak, gdy puste) |
| `dlq.bridge_reason` | tylko przy `bridge_rejected`, patrz niżej |
| `dlq.error_message` | szczegół (do 4 KiB) |
| `dlq.source_topic` | topik, z którego (lub do którego) szła wiadomość |

Przy `bridge_delivery_failed` kopia ma też nagłówki odbiorcy: `dlq.source_partition`,
`dlq.source_offset`, `dlq.group_id` (grupa trasy `k:<uid>.br-<id trasy>`),
`dlq.attempts`, `dlq.first_failed_at_ms`, `dlq.last_failed_at_ms`. Przy
`bridge_rejected` jest `dlq.rejected_at_ms`.

Wartości `dlq.bridge_reason`:

| Wartość | Napis w interfejsie | Znaczenie |
| --- | --- | --- |
| `schema_violation` | „Nie pasuje do wzoru wiadomości” | wzór wiadomości topiku (tryb `dlq`) |
| `invalid_json` | „Niepoprawny JSON” | treść w ogóle nie jest JSON |
| `schema_check_too_complex` | „Wiadomości nie udało się sprawdzić wzorem - jest zbyt złożona” | limit pracy walidatora; wiadomość nie jest uznana za błędną |
| `field_policy` | „narusza zasadę pól” | reguła pól dla zapisu |
| `payload_too_large` | „Wiadomość jest za duża” | powyżej mniejszej z wartości: „Największa wiadomość” trasy i limit rozmiaru topiku; kopia nie niesie treści (nagłówek `ext.payload_size`) |
| `dedup_key_required` | „brak klucza odróżniającego” | topik wymaga klucza idempotencji, a wiadomość go nie daje |
| `mapping` | „nie udało się przepisać pól” | błąd wyrażenia mapowania |
| `rejected` | - | inne odrzucenie przez topik |

Napisy w „Nieprzetworzonych” mają postać „z mostka <nazwa> (<miejsce>)”; trasa
nie ma własnej nazwy, rozpoznaje się ją po miejscu. „Gdy topik odrzuci
wiadomość” = „Porzuć” zamiast kopii liczy porzucenie i zostawia błąd trasy
(„Znika bez śladu poza licznikiem.”).

## Dziennik i audyt

Zmiany i zdarzenia mostka trafiają do dziennika audytu (łańcuch haszy) i do
sekcji „Dziennik” (kolumny „Kiedy”, „Co”, „Kto”, „Szczegóły”; 50 najnowszych,
z ostatnich 200 000 wpisów audytu: bardzo spokojny mostek może pokazywać krótszą
historię). **Mostki MQTT i RabbitMQ nie audytują pojedynczych wiadomości**: ich
ślad to nagłówki (`tf-msg-id`, `ext.src_id`, `tf.actor_kind`, `tf.origin`) i log
segmentu. Wykaz pojedynczych wiadomości (metadane, opcjonalnie treść) prowadzi
osobny mostek „Dziennik komunikatów”: `docs/BUS_STATYSTYKI_DZIENNIK.md`,
rozdział „Dziennik komunikatów”.

| Akcja (`bus.bridge.…`) | Napis w „Dzienniku” | Kiedy |
| --- | --- | --- |
| `create` | „Utworzono mostek” | utworzenie |
| `update` | „Zmieniono ustawienia” | zmiana, która nie jest żadną z poniższych |
| `route_add` | „Dodano trasę” | szczegóły: nazwa, topik, kierunek |
| `route_change` | „Zmieniono trasę” | |
| `route_remove` | „Usunięto trasę” | |
| `connection_change` | „Zmieniono połączenie” | które części się zmieniły (adresy, opcje, szyfrowanie, logowanie, limity, środowisko) |
| `enable` / `disable` | „Włączono mostek” / „Wstrzymano mostek” | |
| `key_disable` / `key_enable` | „Wyłączono klucz mostka” / „Włączono klucz mostka” | |
| `secret_set` / `secret_clear` | „Ustawiono hasło lub klucz” / „Usunięto hasło lub klucz” | tylko nazwa sekretu; `reason=hosts_changed` („zmiana adresu”) przy zmianie serwera |
| `key_refused` | „Odmowa dla klucza” | próba obrotu, usunięcia albo ręcznej zmiany praw klucza mostka |
| `test` | „Sprawdzono połączenie” | wynik (w audycie także kod pierwszego błędu `first_failure`, niewidoczny w „Dzienniku”) |
| `unencrypted_confirmed` | „Potwierdzono połączenie bez szyfrowania” | mostek Prod bez TLS |
| `delete` | „Usunięto mostek” | z liczbą usuniętych praw i reguł |
| `state` | „Zmiana stanu” | `from`, `to`, `count` = zmian w ciągu minuty |
| `delivery_retry` | „Ponawiano wysyłkę” | `count` = błędów od poprzedniego wpisu; nic nie zginęło |
| `delivery_failed` | „Odłożono niedostarczone wiadomości” | `count` = wiadomości odłożonych do „Nieprzetworzonych” |
| `data_gap` | „Utracono wiadomości (retencja topiku)” | `count` = wiadomości pominiętych; to jest strata |
| `loop_dropped` | „Pominięto wiadomość z pętli” | `count` |
| `content_mode` | „Zmieniono tryb treści w dzienniku” | mostek „Dziennik komunikatów”: zmiana trybu trasy (metadane, treść po maskowaniu, pełna treść) |
| `full_content_confirmed` / `full_content_withdrawn` | „Potwierdzono zapis pełnej treści w dzienniku” / „Cofnięto zapis pełnej treści w dzienniku” | potwierdzenie przez wpisanie nazwy tematu i jego cofnięcie |

Poza akcjami mostka audyt zapisuje jeszcze `bus.log.browse` (przeglądanie
dziennika komunikatów: kto, kiedy, z jakimi filtrami; bez treści i klucza),
`bus.log.maintenance` (usunięcie partycji dziennika przez utrzymanie) i
`bus.stats.settings_update` (zmiana ustawień statystyk). Opis:
`docs/BUS_STATYSTYKI_DZIENNIK.md`.

Wpisy `state`, `delivery_retry`, `delivery_failed`, `data_gap` i `loop_dropped`
są **okienkowane**: pierwsze zdarzenie jest zapisane od razu, kolejne zlewają się
w jeden wpis z licznikiem co najmniej po 60 s (osobno dla mostka i akcji).
Dzięki temu mostek, który migocze, nie zalewa audytu. Dodatkowo silnik zapisuje
okienkowo `bus.bridge.rejected` (powód odrzucenia wiadomości z zewnątrz;
zapisywany względem zasobu topiku, więc widoczny w audycie topiku, nie w
„Dzienniku” mostka) i zwykłe wpisy `bus.acl.set` przy zmianie praw klucza przez trasy.

Wpisy nie zawierają haseł, kluczy, treści wiadomości ani tekstów odesłanych
przez broker; szczegóły to identyfikatory, nazwy topików, kody stanów i liczby.

## Wstrzymanie, wyłączenie klucza i usunięcie

- **„Wstrzymaj”** (okno „Wstrzymaj mostek <nazwa>”): mostek rozłącza się, trasy
  i ustawienia zostają. Wiadomości z topików czekają i popłyną po włączeniu;
  trasy startują od miejsca, w którym stanęły. Wiadomości, które serwer
  zewnętrzny trzyma dla tras „z zewnątrz”, czekają tylko tak długo, jak trwa
  sesja serwera.
- **„Włącz”** (okno „Włącz mostek <nazwa>”): mostek łączy się i zaczyna
  przenosić wiadomości.
- **Wyłączenie klucza** (sekcja „Dane i dostęp”, karta „Klucz mostka”, przycisk
  „Wyłącz klucz”, okno „Wyłącz klucz mostka <nazwa>”): klucz przestaje działać
  od razu, mostek pokazuje „Klucz mostka wyłączony” i niczego nie czyta ani nie
  zapisuje. Trasy, prawa i ustawienia zostają. „Włącz klucz” przywraca pracę
  bez dalszych kroków. Zaległość trasy „na zewnątrz” rośnie w topiku (patrz
  retencja). Akcje trafiają do audytu jako `key_disable` i `key_enable`.
  Nie ma „usunięcia klucza” osobno od mostka.
- **„Usuń mostek”** (sekcja „Zaawansowane”, „Strefa zagrożenia”; okno „Usuń
  mostek <nazwa>”): wymaga przepisania nazwy. Usuwa mostek, jego klucz, prawa,
  reguły ukrywania pól dla klucza, zapisane hasła, odbiorców tras (w ciągu
  kilku sekund) i lokalną historię. Topiki i ich wiadomości zostają. Nie da się
  tego cofnąć. **Dla mostka RabbitMQ okno dodaje linię „Kolejki, które mostek
  utworzył w RabbitMQ, zostają tam: mostek nigdy nie usuwa kolejek.”**: kolejki
  utworzone przez trasy „z zewnątrz” z „Utwórz kolejkę, jeśli jej nie ma
  (trwała)” zostają w RabbitMQ razem z wiadomościami (usuń je tam ręcznie, gdy
  są zbędne); to samo dotyczy usunięcia samej trasy.
- **Wyłączenie trasy** (pole „Trasa włączona” w oknie „Zmień trasę w <nazwa>”):
  zatrzymuje tylko tę trasę, bez usuwania odbiorcy ani sesji; patrz „Włączanie
  i wyłączanie trasy”.
- **Usunięcie trasy** (okno „Usuń trasę topiku <topik>”): mostek przestaje
  przenosić wiadomości tej trasy; zapisane zostają, a już wysłane zostają u
  odbiorcy. Odbiorca trasy znika. Dla trasy „z zewnątrz” mostek kasuje jej
  sesję na serwerze MQTT, jeśli ma wtedy połączenie (także przy zmianie lub
  usunięciu mostka); jeśli nie miał (mostek był wstrzymany, bez klucza albo
  node był wyłączony), sesja zostaje do wygaśnięcia (MQTT 5) albo do ręcznego
  usunięcia na serwerze (MQTT 3.1.1). Wiadomości z filtru, którego trasa już
  nie ma, są po stronie TentaBus potwierdzane i odrzucane przy odbiorze (nie
  trafiają do topiku).
- Środowisko mostka (Dev, Test, Prod) jest ustawiane na środowisko noda, na
  którym mostek utworzono; mostek działa tylko na nodach tego środowiska. Trasa,
  której topik jest z innego środowiska niż node, pokazuje „Inne środowisko”.

## Wartości domyślne i limity

Ustawienia połączenia (pola „Zaawansowane ustawienia połączenia”; puste pole =
wartość domyślna; wartość spoza zakresu jest odrzucana przy zapisie):

| Ustawienie (klucz) | Domyślnie | Zakres |
| --- | --- | --- |
| „Sprawdzanie połączenia (s)” (`keepalive_s`) | 30 | 5-1200 |
| „Czas pamiętania sesji (s)” (`session_expiry_s`) | 3600 | 60-604800 |
| „Czas na połączenie (ms)” (`connect_timeout_ms`) | 10000 | 1000-120000 |
| „Czas na odpowiedź (ms)” (`request_timeout_ms`) | 30000 | 1000-300000 |
| „Wiadomości w drodze” (`max_inflight`) | **1000** | 1-10000 |

Ustawienia połączenia RabbitMQ (tabela wyżej dotyczy MQTT; RabbitMQ ma tylko
trzy z nich, a zakresy są te same):

| Ustawienie (klucz) | Domyślnie | Zakres |
| --- | --- | --- |
| „Host wirtualny” (`vhost`) | `/` | 1-255 bajtów, bez znaków sterujących |
| „Sprawdzanie połączenia (s)” (`heartbeat_s`) | 30 | 5-1200 |
| „Czas na połączenie (ms)” (`connect_timeout_ms`) | 10000 | 1000-120000 |
| „Czas na odpowiedź (ms)” (`request_timeout_ms`) | 30000 | 1000-300000 |

Ustawienie spoza zakresu jest odrzucane przy zapisie. Okno potwierdzeń
wydawcy RabbitMQ to partia trasy „na zewnątrz” („Wiadomości w jednej porcji”,
domyślnie 1000), a pole „Wiadomości w drodze” nie istnieje.

Limity trasy (pole puste = wartość domyślna; wartość spoza zakresu jest
**przycinana** do zakresu, nie odrzucana; wymagana liczba całkowita):

| Ustawienie (klucz) | Domyślnie | Zakres |
| --- | --- | --- |
| „Wiadomości w jednej porcji” (`max_inflight_msgs`, partia) | **1000** | 1-10000 |
| „Bajty w drodze” (`max_inflight_bytes`, w bajtach) | 8 MiB | 1-64 MiB |
| „Największa wiadomość (bajty)” (`max_msg_bytes`) | 8 MiB | 1 bajt - 64 MiB |

Co to oznacza:

- „Wiadomości w drodze” to okno potwierdzeń: ile wiadomości QoS 1 i 2 czeka
  jednocześnie na potwierdzenie. W MQTT 5 jest zmniejszane do „Receive Maximum”
  zgłoszonego przez serwer.
- „Wiadomości w jednej porcji” to największa partia wiadomości czytana z topiku
  i wysyłana jednym obrotem pompy.
- „Bajty w drodze” to twardy budżet pamięci jednej pompy (odczyt z topiku i
  odbiór z serwera nie przekroczą go).
- Wiadomość większa niż „Największa wiadomość” jest błędem trwałym tej jednej
  wiadomości („Większe trafiają do Nieprzetworzonych”). Dla tras „z zewnątrz”
  obowiązuje mniejsza z wartości: ta i limit rozmiaru topiku.

**Uwaga o oknie i opóźnieniu (Nagle).** Broker, który ma włączony algorytm Nagle
(domyślnie Mosquitto), wstrzymuje każde pełne okno QoS 1 na ok. 40 ms, bo
klient odpowiada opóźnionym ACK. Przepustowość jest wtedy ograniczona do
około `okno / 40 ms`: okno 100 daje ok. 2,5 tys. wiadomości na sekundę, okno
1000 kilkanaście do dwudziestu kilku tysięcy. Dlatego domyślne okno i partia
wynoszą 1000. Mniejsze okno obniża sufit przepustowości; jeśli kontrolujesz
broker, włącz po jego stronie `TCP_NODELAY` (w Mosquitto: `set_tcp_nodelay
true`). Pomiary są w rozdziale „Wydajność i gwarancje (pomiary)”.

Inne limity:

| Element | Limit |
| --- | --- |
| Tras w mostku | 64 |
| Trasy „na zewnątrz” | każda zajmuje jedną grupę odbiorców z limitu grup organizacji (domyślnie 1000); po przekroczeniu trasa zgłasza błąd `open_consumer` |
| Nazwa mostka | 1-48 znaków `a-z`, `0-9`, `-` |
| Adresów serwera w mostku | 16 |
| Filtrów tematów w trasie „z zewnątrz” (MQTT) | 32 |
| „Ile wiadomości mostek pobiera naraz” (RabbitMQ, `prefetch`) | 1-2000, domyślnie 500 |
| Nazwa giełdy, klucz trasowania, kolejka, vhost (RabbitMQ) | 255 bajtów, bez znaków sterujących; ten sam limit 255 bajtów mają nazwa nagłówka, typ treści i `message_id` wysyłanej wiadomości |
| Połączeń AMQP na mostek i node (RabbitMQ) | 2 (sterujące i publikujące; publikujące dopiero po pierwszej wysyłce) |
| Rozmiar konfiguracji (jedna sekcja) | 256 KiB |
| Rozmiar hasła lub klucza | 64 KiB |
| „Największa liczba przejść” | 1-32 (domyślnie 3) |
| Ponawianie połączenia | od 0,5 s, podwajane do 60 s, ±20 % losowo; wraca do 0,5 s po 30 s stabilnej pracy |
| Odmowa logowania | po 3 odmowach z rzędu stan „Odmowa logowania”, kolejna próba co 10 minut |
| Odświeżanie stanu | decyzje nadzorcy co 2 s, raport stanu co 5 s, próbka wykresu co ok. 60 s |

Liczba mostków nie jest ograniczona.

Trasa „na zewnątrz” bez wiadomości odpytuje topik coraz rzadziej (od 50 ms do
1 s), więc pierwsza wiadomość po dłuższej ciszy może wyjść z opóźnieniem do ok.
1 s.

## Bezpieczeństwo i RODO

- **Hasła i klucze** (hasło, klucz prywatny klienta) są zapisywane osobno od
  konfiguracji, szyfrowane AES-GCM z kontekstem związanym z wierszem
  (instancja, organizacja, mostek, nazwa). Skopiowany do innego mostka wiersz
  się nie odszyfruje. Wartość nigdy nie wraca z serwera i nie jest wypisywana
  w logach, audycie, stanie ani błędach. Konfiguracja odrzuca klucze o nazwach
  przypominających sekret oraz adresy z danymi logowania (`mqtt://użytkownik:hasło@…`,
  `@` w adresie).
- **Sekrety w klastrze** nie idą księgą zmian (ledgerem), tylko osobno, zapieczętowane
  dla każdego odbiorcy, i trafiają wyłącznie na nody, które trzymają jakąkolwiek
  partycję instancji mostka (lider, replika albo ISR). Node bez partycji instancji
  nie dostaje sekretu i nie uruchomi pompy. Zmiana adresu serwera lub listy
  serwerów usuwa zapisane sekrety (rozdziały „Strona mostka” i „Kilka
  serwerów”).
- **TLS**: biblioteka rustls z dostawcą `ring`, minimum TLS 1.2, które
  administrator może podnieść do 1.3 polem „Najniższa wersja TLS” (to samo dla
  MQTT i RabbitMQ, w tym odcisk klucza publicznego). Bez odcisku
  serwer jest weryfikowany (łańcuch i nazwa) względem podanego CA, a bez niego
  względem urzędów systemu. Z odciskiem i bez CA mostek sprawdza wyłącznie klucz
  publiczny serwera - łańcuch i nazwa nie są wtedy sprawdzane. Z odciskiem i CA
  sprawdzane jest jedno i drugie. **MQTT:** mostek nie wysyła SNI (łączy się po
  adresie IP po sprawdzeniu adresów); weryfikacja używa skonfigurowanej nazwy.
  Serwer, który wybiera certyfikat po SNI, odpowie certyfikatem domyślnym;
  jeśli nie pasuje do nazwy, test pokaże „Certyfikaty są nieprawidłowe.” (bez
  podpowiedzi o SNI). Podpowiedź o SNI pojawia się tylko, gdy serwer zerwie samo
  uzgadnianie TLS. **RabbitMQ:** mostek wysyła SNI z nazwą serwera z konfiguracji
  (pole „Nazwa serwera w certyfikacie”, a gdy puste, adres), więc to ograniczenie
  go nie dotyczy, a test nie dodaje podpowiedzi o SNI. Hasło loginu jest
  przekazywane bibliotece klienta AMQP w pamięci procesu na czas życia
  połączenia; mostek nie ma jak wyzerować tej kopii po rozłączeniu.
- **Dane opuszczają system.** Trasa „na zewnątrz” wysyła treść wiadomości do
  zewnętrznego serwera; po stronie administratora jest podstawa prawna tego
  przekazania i zabezpieczenie po drugiej stronie. Użyj reguł ukrywania pól dla
  klucza mostka (maska, hasz, ukrycie) zamiast „widzi wszystko”. Pamiętaj, że
  topik bez żadnych reguł ukrywania pól wysyła mostkowi pełne dane. Z włączonym
  „Wysyłaj nagłówki pochodzenia” poza TentaFlow wychodzą też nagłówki `tf.*`
  (kto i z jakiej organizacji opublikował wiadomość); domyślnie zostają w
  środku.
- **Nieprzetworzone** zawierają kopię treści wiadomości (z regułami ukrywania
  topiku źródłowego). Traktuj je jak dane źródłowe: retencja, dostęp i
  usuwanie według polityki topiku. Wyjątek: wiadomość z zewnątrz większa niż
  limit trafia do kolejki bez treści.
- **Dziennik komunikatów** (osobny mostek) może, po jawnym włączeniu na karcie
  tematu, trzymać treść wiadomości w PostgreSQL albo w pliku SQLite, a jego
  metadane (nadawca, identyfikator korelacji, skrót klucza) mogą pośrednio
  identyfikować osobę. Co dokładnie, gdzie, jak długo, kto to widzi i jak
  usunąć: `docs/BUS_RODO_STATYSTYKI_DZIENNIK.md`.
- **Logi i audyt** nie zawierają treści wiadomości ani sekretów. Teksty błędów
  są budowane ze stałych kodów, nie z tego, co odesłał serwer (serwer mógłby
  zacytować wysłane dane). Błąd wyrażenia mapowania pokazuje wyrażenie i rodzaj
  błędu, ale nie wartości z wiadomości. **Logi nie zawierają treści wiadomości
  RabbitMQ.** Biblioteka klienta AMQP (`lapin`) potrafi zapisać w logu
  zwróconą przez broker wiadomość z treścią i nagłówkami, a na poziomie `trace`
  całe ramki; dlatego serwer ustawia na stałe `lapin=warn` i
  `lapin::returned_messages=error`, a te dyrektywy są dopisywane po `RUST_LOG` i
  wygrywają z nim (także przy `RUST_LOG=trace` albo `lapin=trace`). Wiadomość
  niedostarczalna sterownik zgłasza sam, bez jej treści.
- **Środowisko Prod**: połączenie bez szyfrowania wymaga potwierdzenia, zapisanego w audycie.
- **Adresy**: reguły z rozdziału „Krok 2” chronią przed użyciem mostka do
  skanowania sieci i dostępu do usług metadanych chmury.
- **Brak REST dla mostków.** Mostkami nie steruje się kluczem API, tylko z
  panelu, rolą administratora i uprawnieniem `bus.bridge`.

## Wiele nodów i aktualizacja

- Mostek działa na każdym nodzie instancji; trasa „na zewnątrz” czyta partycje,
  które node prowadzi, a trasa „z zewnątrz” działa na liderze partycji 0.
  Przy awarii lub przeniesieniu prowadzenia trasy przechodzą na nowy node same.
  Planowe zatrzymanie noda najpierw zamyka pompy mostków (do ok. 2 s), potem
  przekazuje prowadzenie.
- Po starcie noda mostki czekają w stanie „Czeka na kopie topiku”, dopóki nie
  ruszy replikacja (przy skonfigurowanym meshu). Bez tego dwa nody mogłyby uznać
  się za lidera. Po 5 minutach oczekiwania w logu pojawia się ostrzeżenie.
- **Aktualizuj wszystkie nody razem.** Wersja z mostkami dodaje migrację bazy
  rdzenia **216** (`bus_bridges`, wraz z przebudową tabeli reguł ukrywania pól
  o podmiot `api_key`), zasób księgi zmian `core.bus_bridge` i nowe tabele w
  lokalnej bazie `tentabus.db` (krok 4). Dziennik komunikatów dodaje migrację
  **222** (rodzaj mostka `message_log`, `bus_bridges_message_log_kind`); format mesh
  statystyk i dziennika (`WIRE_VERSION` 5) wymaga tej samej wersji na wszystkich
  nodach (rozdział „Aktualizacja klastra” w `docs/BUS_STATYSTYKI_DZIENNIK.md`). Stary node (zachowanie wersji sprzed
  mostków) nie zna zasobu mostka i odrzuca replikowane reguły pól dla klucza
  (zapisuje konflikt w skrzynce), a jego ekran kluczy nie chroni kluczy mostków.
- Dlatego tworzenie mostka jest blokowane, dopóki każdy node nie zgłosi w
  uzgadnianiu replikacji bitu funkcji mostków (`BUS_FEATURE_BRIDGES`). Kontrola
  pyta wszystkie zaufane nody meshu. Node, który odpowie, że nie należy do
  instancji, jest pomijany; node, który nie odpowiada, blokuje - także spoza
  instancji. Lista nodów blokujących pokazuje powód: „<node> ma starszą wersję
  aplikacji bez obsługi mostków.”, „<node> nie odpowiada.”, „Nie wiadomo jeszcze,
  które nody należą do tej instancji.”. Komunikat „<node> nie został jeszcze
  sprawdzony.” na liście mostków tylko informuje - sprawdzenie odbywa się przy
  tworzeniu.
- Uprawnienie `bus.bridge` pojawia się w katalogu uprawnień istniejącej instancji
  po odświeżeniu manifestu aplikacji; do czasu nadania jest domyślnie odmowne.
- Wykres „Ostatnie 24 godziny” i dziennik zdarzeń mostka czytane są z tego noda
  (próbki są lokalne), a stan z raportów wszystkich nodów. (Statystyki ruchu i
  dziennik komunikatów to co innego: konsola łączy je z wielu nodów.)

## Statystyki ruchu we wspólnym PostgreSQL

Gdy statystyki busa zapisują się do wspólnej bazy (Statystyki → Ustawienia,
miejsce zapisu PostgreSQL, wybrany mostek dziennika), node najpierw zapisuje
wszystko w swoim pliku `traffic-stats.db`, a wysyłka przenosi zakończone minuty
i godziny do dwóch tabel w schemacie mostka: `traffic_minute` i `traffic_hour`.
Obie mają partycje dzienne `<tabela>_pYYYYMMDD` (dzień UTC, `bucket_ms` w
milisekundach) i partycję `<tabela>_default`. Układ schematu to 2: wiersz `-2`
w `<schemat>.schema_version`, tej samej tabeli, w której dziennik trzyma swoją
wersję.

Rozmiary w wierszach statystyk (kolumny `bytes`, `records`, `size_max` i
histogram rozmiarów) mają różny zakres. `bytes` i `records` obejmują każdą
policzoną publikację, także odrzuconą (np. `PayloadTooLarge`), bo paczka jest
liczona przed sprawdzeniem limitu. `size_max` i histogram (z którego konsola
liczy p50 i p95) obejmują tylko rekordy przyjęte. Średni rozmiar w konsoli i w
eksporcie CSV (`size_avg_kb`) to `bytes` podzielone przez `records`, więc
obejmuje także odrzucone i może być większy od maksimum; konsola oznacza taki
wiersz gwiazdką. Przykład: limit 4096 B, przyjęte 1024 B i 3072 B, odrzucone
8192 B daje 12 288 B, 3 rekordy, średnią 4096 B i maksimum 3072 B.

- **Tryb `managed`.** Node sam zakłada albo przenosi schemat i partycje. Rola
  mostka musi móc tworzyć w schemacie (a przy nowym schemacie w bazie) i być
  właścicielem tabel statystyk.
- **Tryb `external`.** Administrator uruchamia skrypt z „Pokaż skrypt SQL”.
  Node niczego nie zmienia. Przy połączeniu sprawdza, co zastał, a utrzymanie co
  godzinę tylko patrzy i zgłasza brak jutrzejszej partycji (`partition_missing`).
- **Nazwy w schemacie.** Statystyki potrzebują nazw `traffic_minute`,
  `traffic_hour`, `traffic_stats_minute`, `traffic_stats_hour` i ich
  `_default`. Swoją tabelę rozpoznają po układzie, nie po nazwie: tabela
  partycjonowana zakresem według jednej kolumny `bucket_ms` typu `bigint`, z
  wszystkimi kolumnami statystyk. Tabeli innego układu pod tymi nazwami (np.
  dziennika komunikatów nazwanego `traffic_stats_minute`) nigdy nie przenoszą,
  nie zmieniają jej nazwy i jej nie usuwają, tylko odmawiają schematu (sekcja
  „Nazwa statystyk zajęta przez inną tabelę”). Nowy mostek dziennika nie
  przyjmie tabeli o tych nazwach, o nazwie od nich pochodnej (np.
  `traffic_minute_default`) ani `schema_version` (odmowa zapisu
  `table_reserved`, także przy zmianie schematu albo tabeli). Mostek, który już
  pisze do takiej tabeli, działa dalej.

### Skrypt trybu zewnętrznego

- **Kto go uruchamia.** Rola, która ma:
  - `CREATE` na bazie (skrypt zaczyna od `CREATE SCHEMA IF NOT EXISTS`, a
    PostgreSQL sprawdza to prawo, zanim zobaczy, że schemat już jest);
  - `CREATE` na schemacie oraz `USAGE` na nim z opcją dalszego nadawania
    (`WITH GRANT OPTION`), chyba że jest właścicielem schematu;
  - własność tabel statystyk, które już są w schemacie;
  - `SELECT` i `INSERT` na `<schemat>.schema_version` oraz
    `SELECT (version)` na niej `WITH GRANT OPTION`, chyba że jest jej
    właścicielem. Tę tabelę dzieli dziennik komunikatów i zwykle należy do
    roli, która uruchomiła skrypt dziennika.

  Najprościej: właściciel schematu i `schema_version` (rola, która uruchomiła
  skrypt dziennika) z prawem `CREATE` na bazie.
- **Sprawdzenie praw przed `COMMIT`.** `GRANT` prawa, które wykonawca ma bez
  opcji dalszego nadawania, kończy się tylko ostrzeżeniem („no privileges were
  granted”). Dlatego na końcu skrypt sprawdza prawa, które rola mostka ma
  naprawdę (`has_schema_privilege`, `has_table_privilege` dla każdego prawa
  osobno, `has_column_privilege`). Gdy któregoś brakuje, kończy się błędem
  SQLSTATE `42501` z listą brakujących praw i podpowiedzią, a nic się nie
  zmienia.
- Cały skrypt to jedna transakcja (`BEGIN` ... `COMMIT`). Gdy jedno polecenie
  się nie powiedzie, nic się nie zmienia. Dotyczy to także klienta, który po
  błędzie wykonuje dalsze polecenia (psql bez `ON_ERROR_STOP`): dalsze polecenia
  kończą się błędem „current transaction is aborted”, a `COMMIT` cofa całość.
  Skrypt można uruchamiać ponownie. Uruchamiać go osobno, w zwykłym poziomie
  izolacji (`READ COMMITTED`), nie wewnątrz otwartej transakcji klienta.
- Najpierw bierze blokadę doradczą statystyk schematu, tę samą, którą nody biorą
  przy zakładaniu partycji i przenoszeniu schematu. Potem odmawia schematu
  nowszego układu (SQLSTATE `TFS01`), zanim cokolwiek zmieni, a następnie
  schematu, w którym nazwę statystyk zajmuje cudza tabela (SQLSTATE `TFS03`).
- Tabele układu 1 (`traffic_stats_minute`, `traffic_stats_hour`) rozpoznaje po
  układzie, nie po nazwie, i przenosi pod nowe nazwy razem z wierszami,
  partycjami i indeksem. Pod starymi nazwami zostają tabele bez kolumn, więc
  node starszej wersji niczego z nich nie odczyta i niczego do nich nie
  zapisze. Przed przeniesieniem skrypt blokuje starą
  tabelę: partycja dołączona w tym czasie przez inne zadanie przechodzi razem z
  nią. Każda partycja musi być w schemacie swojej tabeli i obejmować dokładnie
  dzień UTC, którego datę ma w nazwie (albo być partycją DEFAULT
  `<tabela>_default`). Partycję w innym schemacie, o dacie, której nie ma, o
  zakresie innego dnia albo dłuższym niż dzień skrypt odrzuca (`TFS02`), bo
  utrzymanie usuwa partycje według daty z nazwy.
- Zakłada partycje od dziś do trzech dni naprzód. Wiersze tych dni, które leżą w
  partycji DEFAULT, przechodzą do nowej partycji.
- **Okno serwisowe przy dużej partycji DEFAULT.** Przeniesienie wierszy z
  DEFAULT nie przechodzi przez node, ale `ATTACH PARTITION` może przejrzeć
  całą partycję DEFAULT i dołączaną tabelę. Do tego dochodzą zapis WAL,
  indeksy i blokady trzymane do `COMMIT`. Przy dużej partycji DEFAULT
  zaplanować okno serwisowe i miejsce na dysku, a czas zmierzyć na kopii bazy.
  Skrypt obejmuje dni od dnia, w którym go wygenerowano, więc generować go
  ponownie tuż przed uruchomieniem.
- Wersję układu zapisuje na końcu, dopiero gdy tabele są takie, jakich układ
  wymaga.
- Nadaje roli mostka tylko to, czego wysyłka i odczyt potrzebują:
  - `USAGE` na schemacie;
  - `INSERT, SELECT` na `traffic_minute` i `traffic_hour`;
  - `SELECT (version)` na `schema_version`. Node czyta układ przy każdym
    połączeniu, więc bez tego prawa się nie połączy (`permission_denied`).

  Rola mostka nie dostaje prawa tworzenia ani zmiany tabel.
- Następne partycje dzienne zakłada zadanie administratora (cron, pg_partman)
  pod nowymi nazwami: `traffic_minute_pYYYYMMDD` i `traffic_hour_pYYYYMMDD`,
  zakres od północy do północy UTC w milisekundach. Po przeniesieniu zadanie
  ustawione na stare nazwy kończy się błędem, bo stara nazwa to tabela bez
  kolumn. Trzeba je przestawić na nowe nazwy razem z uruchomieniem skryptu.
- **Kolejność blokad w zadaniach administratora.** Nody, utrzymanie i skrypt
  biorą najpierw blokadę doradczą statystyk, potem tabelę minut, potem tabelę
  godzin. Zadanie administratora, które zmienia tabele statystyk (partycje,
  usuwanie, przenoszenie), robi to samo w jednej transakcji:

  ```sql
  BEGIN;
  SELECT pg_advisory_xact_lock(hashtext('<schemat>.traffic_stats'));
  -- dopiero teraz polecenia na traffic_minute, potem na traffic_hour
  COMMIT;
  ```

  Zadanie, które najpierw trzyma blokadę tabeli, a potem prosi o blokadę
  doradczą, może zakleszczyć się z nodem. Limit oczekiwania na blokadę (5 s)
  obowiązuje tylko sesje noda. Zadanie administratora ustawia własny
  `lock_timeout`.

### Odmowy

| Alarm noda | Znaczenie | Co zrobić |
|---|---|---|
| `table_missing` | Tabel nie ma albo skrypt tej wersji jeszcze nie działał (brak wpisu układu 2). Także wtedy, gdy rola mostka nie może odczytać `schema_version`, którą założył dziennik, a tabel statystyk nie ma | Uruchomić skrypt. |
| `permission_denied` | Tabele są, ale rola mostka nie ma któregoś z praw z listy wyżej, np. nie odczyta układu (`SELECT (version)`) | Uruchomić skrypt tej wersji. |
| `stats_schema_newer` | Schemat zapisała nowsza wersja | Zaktualizować node. |
| `stats_schema_conflict` | Schematu ta wersja sama nie przeniesie. Nic nie zostało zmienione | Uruchomić skrypt: kończy się błędem `TFS02` z opisem i podpowiedzią. Dalej sekcja „Odmowa TFS02”. |
| `stats_name_taken` | Nazwę potrzebną statystykom zajmuje tabela, która nie jest tabelą statystyk (np. dziennik komunikatów o takiej nazwie). Nic nie zostało zmienione | Sekcja „Nazwa statystyk zajęta przez inną tabelę”. Niczego nie usuwać. |
| `stats_maintenance_failed` ze szczegółem `partition:partition_mismatch` | Partycja nowej tabeli nie jest dniem UTC ze swojej nazwy (inny schemat, inny zakres, data, której nie ma). Utrzymanie jej nie usuwa i nie liczy jako dnia | Zmienić nazwę albo zakres zadania, które ją założyło. Dane w niej zostają. |

Błędy skryptu:

| SQLSTATE | Znaczenie |
|---|---|
| `TFS01` | Schemat nowszego układu. Nic nie zostało zmienione. Zaktualizować nody i użyć skryptu nowszej wersji. |
| `TFS02` | Schemat, którego skrypt sam nie przeniesie. Nic nie zostało zmienione. Sekcja „Odmowa TFS02”. |
| `TFS03` | Nazwę potrzebną statystykom zajmuje cudza tabela, komunikat ją wymienia. Nic nie zostało zmienione. Sekcja „Nazwa statystyk zajęta przez inną tabelę”. |
| `42501` | Rola mostka nie dostałaby któregoś z praw, bo wykonawca nie może go nadać. Nic nie zostało zmienione. Wykonawca jak w „Kto go uruchamia”. |

### Nazwa statystyk zajęta przez inną tabelę

Skrypt kończy się błędem `TFS03`, a node zgłasza `stats_name_taken`, gdy w
schemacie statystyk jedną z ich nazw (`traffic_minute`, `traffic_hour`,
`traffic_stats_minute`, `traffic_stats_hour` albo ich `_default`) zajmuje
tabela, która nie ma układu statystyk, np. dziennik komunikatów nazwany
`traffic_stats_minute`. Komunikat skryptu wymienia tę tabelę. Nic nie zostało
zmienione. Statystyki nigdy nie przenoszą, nie zmieniają nazwy i nie usuwają
cudzej tabeli, a w schemacie nie ma ich obiektów do usunięcia, więc procedury
z sekcji „Odmowa TFS02” tu nie stosować. Do wyboru:

- Statystyki w innym schemacie: w Statystyki → Ustawienia wybrać połączenie
  (mostek dziennika) z innym schematem i uruchomić skrypt statystyk dla tego
  schematu.
- Inna nazwa tamtej tabeli. Dla dziennika komunikatów to nazwa tabeli w
  ustawieniach jego mostka: dziennik zaczyna wtedy pisać do nowej tabeli, a
  dotychczasowa zostaje z danymi pod starą nazwą, dopóki administrator jej nie
  przeniesie albo nie usunie.

Mostek dziennika, który już pisze do tabeli pod nazwą statystyk, działa dalej
bez zmian. Nie da się tylko trzymać statystyk w jego schemacie.

### Odmowa TFS02

Aktualizacja jest wspierana tylko z wersji sprzed statystyk ruchu we wspólnej
bazie (decyzja 15 planu TB-05). Schemat, którego skrypt nie przenosi, zostawiła
wersja testowa albo ręczna zmiana, np. historia pod starą i nową nazwą, tabela
godzin przeniesiona, a minut nie, partycja w innym schemacie albo o zakresie
innego dnia. Takiego schematu się nie naprawia. Statystyki w nim usuwa się i
zakłada od nowa.

Procedura usuwa tylko to, co rozpoznaje jako statystyki:

- tabelę `traffic_minute`, `traffic_hour`, `traffic_stats_minute` albo
  `traffic_stats_hour`, która ma układ statystyk: jest partycjonowana zakresem
  według jednej kolumny `bucket_ms` typu `bigint` i ma wszystkie kolumny
  statystyk. PostgreSQL usuwa razem z nią tabele do niej przyłączone, czyli jej
  partycje, także te w innych schematach;
- tabelę bez kolumn pod starą nazwą (`traffic_stats_minute`,
  `traffic_stats_hour` i ich `_default`), którą zostawia przeniesienie układu
  1;
- ujemne wpisy w `schema_version` (wersje statystyk).

Nie usuwa tabeli innego układu, nawet pod nazwą statystyk (np. dziennika
komunikatów nazwanego `traffic_stats_minute`), ani samodzielnej tabeli o nazwie
partycji statystyk (`<tabela>_pYYYYMMDD`, `<tabela>_default`), która nie jest
przyłączona do tabeli statystyk. Nie zmienia dodatnich wpisów w
`schema_version` (wersji dziennika). Gdy tabela pod nazwą statystyk ma klucz
`bucket_ms bigint` albo wszystkie kolumny statystyk, ale nie oba naraz, nie
wiadomo, czym jest: procedura przerywa wtedy transakcję bez zmian, a
administrator sprawdza tę tabelę ręcznie.

1. Zatrzymać każdy node, który zapisuje statystyki do tego schematu (miejsce
   zapisu PostgreSQL z tym mostkiem), i zadania, które zakładają partycje
   statystyk.
2. Sprawdzić, co procedura zrobi z każdą tabelą pod nazwą statystyk. Kolumna
   `reset`: `drop ...` usunie, `keep ...` zostawi, `abort ...` przerwie
   transakcję:

   ```sql
   WITH statistics(cols) AS (
     VALUES (ARRAY['org_id text', 'instance_id text', 'kind text', 'subject text', 'node_id text',
                   'bucket_ms bigint', 'calls bigint', 'records bigint', 'errors bigint', 'bytes bigint',
                   'size_max bigint', 'dur_sum_us bigint', 'dur_max_us bigint', 'size_hist bytea',
                   'dur_hist bytea', 'hist_version smallint', 'shipped_at timestamp with time zone'])
   ), candidate AS (
     SELECT c.oid, c.relname::text AS tbl, c.relkind,
            (SELECT a.attname || ' ' || format_type(a.atttypid, a.atttypmod)
               FROM pg_partitioned_table pt
               JOIN pg_attribute a ON a.attrelid = pt.partrelid AND a.attnum = pt.partattrs[0]
              WHERE pt.partrelid = c.oid AND pt.partstrat = 'r' AND pt.partnatts = 1) AS part_key,
            ARRAY(SELECT a.attname || ' ' || format_type(a.atttypid, a.atttypmod)
                    FROM pg_attribute a
                   WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) AS cols
       FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
      WHERE n.nspname = '<schemat>' AND NOT c.relispartition
        AND c.relname ~ '^traffic_(stats_)?(minute|hour)(_p[0-9]{8}|_default)?$'
   ), verdict AS (
     SELECT t.oid, CASE
              WHEN t.tbl ~ '^traffic_(stats_)?(minute|hour)$' AND t.part_key = 'bucket_ms bigint'
                   AND t.cols @> s.cols THEN 'drop with its partitions'
              WHEN t.tbl ~ '^traffic_stats_(minute|hour)(_default)?$' AND t.relkind = 'r'
                   AND cardinality(t.cols) = 0 THEN 'drop (a table without columns)'
              WHEN t.tbl ~ '^traffic_(stats_)?(minute|hour)$'
                   AND (t.part_key = 'bucket_ms bigint' OR t.cols @> s.cols) THEN 'abort: check it by hand'
              ELSE 'keep: not a table of the statistics'
            END AS reset
       FROM candidate t CROSS JOIN statistics s
   ), listed AS (
     SELECT v.oid, v.reset FROM verdict v
     UNION ALL
     SELECT i.inhrelid, 'drop as a partition of ' || v.oid::regclass::text
       FROM verdict v JOIN pg_inherits i ON i.inhparent = v.oid
      WHERE v.reset = 'drop with its partitions'
   )
   SELECT n.nspname::text AS schema_name, c.relname::text AS table_name, l.reset
     FROM listed l JOIN pg_class c ON c.oid = l.oid JOIN pg_namespace n ON n.oid = c.relnamespace
    ORDER BY 1, 2;
   ```

3. Uruchomić jedną transakcję: blokada doradcza statystyk, usunięcie tego, co
   podgląd oznaczył `drop`, i ujemnych wpisów w `schema_version`. Rola, która
   ją uruchamia, potrzebuje:
   - własności tabel, które usuwa (tabel statystyk i tabel bez kolumn).
     Partycje PostgreSQL usuwa razem z ich tabelą bez osobnego sprawdzania
     praw;
   - `USAGE` na schemacie;
   - `DELETE` oraz `SELECT (version)` (albo `SELECT`) na
     `<schemat>.schema_version`: warunek `version < 0` czyta tę kolumnę. Gdy
     tabela należy do właściciela dziennika, nadaje je on, np.
     `GRANT SELECT (version), DELETE ON "<schemat>".schema_version TO <rola>`.

   Najprościej: rola, która uruchomiła skrypt statystyk, z tymi prawami do
   `schema_version`.

   ```sql
   BEGIN;
   SELECT pg_advisory_xact_lock(hashtext('<schemat>.traffic_stats'));
   DO $$
   DECLARE
     statistics CONSTANT text[] := ARRAY['org_id text', 'instance_id text', 'kind text', 'subject text',
       'node_id text', 'bucket_ms bigint', 'calls bigint', 'records bigint', 'errors bigint', 'bytes bigint',
       'size_max bigint', 'dur_sum_us bigint', 'dur_max_us bigint', 'size_hist bytea', 'dur_hist bytea',
       'hist_version smallint', 'shipped_at timestamp with time zone'];
     tbl text; rel oid; rel_kind "char"; part_key text; cols text[];
   BEGIN
     FOREACH tbl IN ARRAY ARRAY['traffic_minute', 'traffic_stats_minute', 'traffic_stats_minute_default',
                                'traffic_hour', 'traffic_stats_hour', 'traffic_stats_hour_default'] LOOP
       SELECT c.oid, c.relkind INTO rel, rel_kind
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = '<schemat>' AND c.relname = tbl AND NOT c.relispartition;
       CONTINUE WHEN NOT FOUND;
       SELECT a.attname || ' ' || format_type(a.atttypid, a.atttypmod) INTO part_key
         FROM pg_partitioned_table pt
         JOIN pg_attribute a ON a.attrelid = pt.partrelid AND a.attnum = pt.partattrs[0]
        WHERE pt.partrelid = rel AND pt.partstrat = 'r' AND pt.partnatts = 1;
       cols := ARRAY(SELECT a.attname || ' ' || format_type(a.atttypid, a.atttypmod)
                       FROM pg_attribute a
                      WHERE a.attrelid = rel AND a.attnum > 0 AND NOT a.attisdropped);
       IF tbl !~ '_default$' AND part_key = 'bucket_ms bigint' AND cols @> statistics THEN
         RAISE NOTICE 'dropping % with its partitions', rel::regclass;
         EXECUTE format('DROP TABLE %s', rel::regclass);
       ELSIF tbl ~ '^traffic_stats_' AND rel_kind = 'r' AND cardinality(cols) = 0 THEN
         RAISE NOTICE 'dropping % (a table without columns)', rel::regclass;
         EXECUTE format('DROP TABLE %s', rel::regclass);
       ELSIF tbl !~ '_default$' AND (part_key = 'bucket_ms bigint' OR cols @> statistics) THEN
         RAISE EXCEPTION '% looks like a table of the statistics but is not one: check it by hand; nothing was dropped', rel::regclass;
       ELSE
         RAISE NOTICE 'keeping %: not a table of the statistics', rel::regclass;
       END IF;
     END LOOP;
   END $$;
   DELETE FROM "<schemat>".schema_version WHERE version < 0;
   COMMIT;
   ```

   Dziennik zostaje bez zmian: jego tabela, partycje, widok `<tabela>_json` i
   jego wpis w `schema_version` (dodatnia wersja), także gdy nosi nazwę
   statystyk. Nie używać `CASCADE` i nie usuwać obiektów dziennika. Gdy
   `DROP` odmawia z powodu obiektu zależnego od tabeli statystyk (np. własnego
   widoku na niej), cała transakcja cofa się bez zmian. Taki obiekt należy do
   administratora, który decyduje, co z nim zrobić.
4. W trybie `external` uruchomić skrypt ponownie. W trybie `managed` nody same
   założą schemat przy pierwszym połączeniu.
5. Uruchomić nody.

**Co przepada.** Cała historia statystyk w tym schemacie: minuty i godziny
wszystkich nodów, pod starymi i nowymi nazwami. Nody nie wysyłają ponownie
tego, co już wysłały: znaczniki wysyłki w ich plikach należą do bazy i
schematu, które się nie zmieniły. Wysyłają tylko to, czego jeszcze nie
wysłały, np. minuty policzone przed zatrzymaniem. Pliki nodów nadal trzymają
własne minuty (48 h) i godziny, ale w trybie PostgreSQL konsola czyta wysłany
zakres ze wspólnej bazy, więc tej historii nie pokaże. Node, którego nie
zatrzymano, traci razem z historią to, co wysłał przed usunięciem. To, co
próbuje wysłać później, czeka w jego pliku (`table_missing`) i idzie do bazy po
ponownym uruchomieniu skryptu.

**Tabele, których procedura nie usuwa.** Samodzielna tabela o nazwie partycji
statystyk (np. odłączona partycja `traffic_minute_default` albo tabela
`traffic_minute_pYYYYMMDD`, gdy partycja tego dnia leży w innym schemacie)
zostaje z danymi. Podgląd pokazuje ją jako `keep`. Gdy skrypt po procedurze
nadal odmawia z jej powodu, administrator sprawdza, co zawiera, i sam zmienia
jej nazwę albo ją usuwa.

**Partycja o innej nazwie.** Gdy jedynym powodem odmowy jest nazwa partycji
starej tabeli, a partycja obejmuje dokładnie jeden dzień UTC w schemacie swojej
tabeli, wystarczy zmienić jej nazwę na `traffic_stats_minute_pYYYYMMDD` (data
dnia, od którego zaczyna się zakres) i uruchomić skrypt ponownie.

### Aktualizacja i wersje mieszane

- **Skąd aktualizujemy.** Tylko z wersji sprzed statystyk ruchu we wspólnej
  bazie (decyzja 15 planu TB-05). Schemat zakłada wtedy skrypt (`external`)
  albo pierwszy node nowej wersji (`managed`). Wersje pośrednie z okresu prac
  (układ 1 w PostgreSQL, mesh statystyk w wersji 4) nie zostały wydane.
  Przeniesienie układu 1 zostaje, ale nie ma przepisów naprawy schematów, które
  zostawiły w połowie, ani wsparcia klastrów mieszanych z tymi wersjami.
  Schemat, którego skrypt nie przenosi: sekcja „Odmowa TFS02”.
- **Kolejność.** W trybie `external` najpierw skrypt, potem nody, albo
  odwrotnie. Do czasu skryptu nowa wersja mówi `table_missing`. W obu
  przypadkach minuty czekają w plikach nodów.
- **Okno 48 godzin.** W trybie PostgreSQL plik noda trzyma minuty 48 godzin.
  Node, który dłużej nie może wysyłać, traci najstarsze minuty (alarm
  `buffer_overrun`), a godziny zostają. Skrypt i aktualizację wszystkich nodów
  trzeba zamknąć w 48 godzinach.
- **Mesh.** Nody wymieniają statystyki tylko w tej samej wersji formatu mesh
  (5) i odmawiają sobie w obie strony z nodami każdej innej wersji. Konsola
  pokazuje node innej wersji na liście brakujących z powodem „Node odmówił
  odpowiedzi.”, bez numeru wersji. Nody tej samej wersji nadal odpowiadają
  sobie, a ze wspólnej bazy konsola widzi także to, co brakujący node wysłał
  wcześniej. Nody wymieniać razem.
- **Przeglądarka.** Otwarta strona zostaje przy swoim kodzie do odświeżenia.
  - Strona nowsza niż serwer (np. powrót serwera do starszej wersji przy
    otwartej stronie): strumień statystyk staje i nie pyta serwera ponownie,
    także po „Odśwież” i przy zmianie zakładki. Nagłówek mówi „Strona nowsza niż
    serwer”, a Przegląd i Statystyki proszą o odświeżenie strony (F5), także
    gdy pokazują wcześniejsze dane. Trzeba odświeżyć stronę.
  - Strona starsza niż serwer (otwarta przed aktualizacją) działa dalej, ale
    może liczyć powtórzony Przegląd jako nową próbkę wykresu tempa. Po
    aktualizacji trzeba odświeżyć stronę.

## Diagnostyka

### Stany

Stan mostka i trasy widać na liście („Stan”) i w sekcji „Stan”. Stan na poziomie
mostka ma pierwszeństwo przed stanem trasy.

| Stan (napis) | Znaczenie i co zrobić |
| --- | --- |
| „Działa” | mostek pracuje |
| „Gotowy” (`idle`) | ten node nie ma nic do zrobienia dla trasy (nie prowadzi jej partycji albo nie jest liderem partycji 0) |
| „Uruchamia się…” | do ok. 20 s po „Włącz”, zanim nody zgłoszą raport |
| „Czeka na sekret” (`idle` z kodem `secret_awaited`) | hasło mostka nie dotarło jeszcze na ten node: sekrety idą do pozostałych nodów osobno, chwilę po mostku. Nic nie trzeba robić, mostek połączy się sam. Gdy sekret nie dotrze w ciągu 2 minut od zmiany mostka, stan zmienia się na „Odmowa logowania” z kodem `secret_missing`; hasło usunięte z mostka daje ten stan od razu |
| „Wstrzymany” (`bridge_disabled`) | mostek wyłączony; „Włącz” |
| „Ponawia połączenie” (`reconnecting`) | brak połączenia z serwerem lub zapis do topiku odrzucony; „Sprawdź połączenie”, sprawdź adres i port |
| „Odmowa logowania” (`access_refused`) | serwer odmawia logowania (3 razy z rzędu; próba co 10 min); „Zmień hasło” albo „Zmień połączenie”. Z kodem `secret_missing` brakuje hasła: „Brakuje sekretu „hasło”, bez którego mostek się nie połączy.” |
| „Klucz mostka wyłączony” (`key_disabled`) | „Włącz klucz” w „Dane i dostęp” |
| „Brak klucza mostka” (`key_missing`) | klucz zniknął albo nie jest kluczem mostka; usuń mostek i utwórz od nowa |
| „Wstrzymany przez administratora” (`paused_by_admin`) | odbiorca trasy wstrzymany w „Odbiorcach”; wznów go |
| „Inne środowisko” (`environment_mismatch`) | kody `bridge_environment_mismatch` („Mostek jest ze środowiska „<…>”, a ten node działa w środowisku „<…>”.”) albo `topic_environment_mismatch` („Topik jest ze środowiska …”) |
| „Błędna konfiguracja” (`config_invalid`) | popraw ustawienia; także „Klucz mostka nie ma prawa do topiku” (`access_denied`) oraz błędy RabbitMQ, których ponawianie nie naprawi: `vhost_not_allowed`, `exchange_not_found`, `queue_not_found`, `declare_mismatch`, `topic_not_authorized`, `message_too_large`, `route_invalid` (patrz „Błędy trasy”). Trasa ponawia próbę sama i rusza, gdy naprawisz brakujące miejsce lub prawo po stronie brokera |
| „Brak obsługi rodzaju” (`driver_unavailable`) | ten node nie ma sterownika tego rodzaju; zaktualizuj aplikację |
| „Czeka na kopie topiku” (`waiting_for_replication`) | replikacja jeszcze nie ruszyła albo topiki tras nie mają kompletu kopii |
| „Brak raportu” | żaden node nie zgłosił stanu w ostatniej minucie |

### Błędy trasy („Ostatni błąd”)

| Napis | Kod | Typowa przyczyna |
| --- | --- | --- |
| „Serwer odmówił logowania” | `auth_refused` | zły login lub hasło, brak certyfikatu klienta |
| „Serwer odrzucił identyfikator klienta” | `client_id_refused` | broker odrzuca identyfikator klienta mostka |
| „Serwer nie obsługuje tej wersji protokołu” | `protocol_version` | wymuszone „MQTT 5” na brokerze 3.1.1 albo odwrotnie; użyj „Automatycznie” |
| „Certyfikat serwera jest nieprawidłowy” | `tls_certificate` | zły CA, wygasły certyfikat, inna nazwa, odcisk niezgodny z przypiętym |
| „Nie udało się nawiązać szyfrowanego połączenia” | `tls_handshake` | strony nie uzgodniły parametrów (brak SNI, wersja) |
| „Ustawienia certyfikatów są nieprawidłowe” | `tls_invalid` | błędny PEM, klucz zaszyfrowany hasłem, brak zaufanych urzędów |
| „Serwer jest niedostępny”, „Błąd sieci”, „Serwer nie odpowiedział na czas”, „Połączenie zostało zamknięte” | `server_unavailable`, `network`, `timeout`, `closed` | problemy sieci lub serwera; mostek ponawia sam |
| „Serwer nie pozwala na to miejsce” | `topic_not_authorized` | MQTT: ACL brokera odrzuca temat lub filtr. RabbitMQ: użytkownik nie ma prawa do giełdy lub kolejki (zapis, odczyt albo tworzenie; patrz „Uprawnienia w RabbitMQ”); dotyczy tylko tej trasy, nie liczy się do „Odmowy logowania” |
| „Serwer odrzucił subskrypcję” | `subscribe_refused` | filtr odrzucony |
| „Serwer przyznał słabsze potwierdzanie niż trzeba” | `subscribe_downgraded` | broker obniżył QoS subskrypcji |
| „Wiadomość jest za duża dla serwera” | `message_too_large` | MQTT: wiadomość większa niż limit pakietu (MQTT 3.1.1 nie pozwala jej pominąć: trasa stoi, dopóki nie usuniesz jej na serwerze). RabbitMQ: wiadomość większa niż `max_message_size` brokera; ustaw „Największa wiadomość (bajty)” na wartość nie większą niż limit brokera |
| „Wiadomości zostały pominięte, bo nie dało się ich wysłać” | `source_dropped` | QoS 0 przepełnił skrzynkę albo wiadomości z filtru, którego trasa już nie ma |
| „Klucz mostka nie ma prawa do topiku” | `access_denied` | prawa klucza wynikają z tras; sprawdź trasę i reguły |
| „Topik nie istnieje” | `topic_missing` | topik usunięty |
| „Środowisko topiku jest inne niż mostka” | `environment` | patrz „Inne środowisko” |
| „W topiku brakuje części wiadomości” | `offset_gap` | retencja usunęła wiadomości przed odczytem (strata, patrz `data_gap`) |
| „Nie udało się pobrać wiadomości z topiku”, „Nie udało się otworzyć odbioru z topiku” | `fetch`, `open_consumer` | błąd silnika; `fetch` także przy braku reguły ukrywania obejmującej klucz mostka |
| „Nie udało się zapisać wiadomości do topiku” | `publish` | topik odmawia zapisu |
| „Nie udało się przepisać pól wiadomości” | `mapping` | błąd wyrażenia mapowania |
| „Wiadomość jest za duża” | `payload_too_large` | powyżej „Największej wiadomości” |
| „Topik odrzucił wiadomość z zewnątrz” | `bridge_rejected` | patrz `dlq.bridge_reason` |
| „Nie dostarczono wiadomości na zewnątrz” | `bridge_delivery_failed` | błąd trwały; kopia w „Nieprzetworzonych” |
| „Wiadomość została odłożona jako niedostarczona” | `delivery_failure` | |
| „Trasa ma błędne ustawienia” | `route_invalid` | np. trasa „na zewnątrz” bez tematu |
| „Ten port zajmuje inny program” | `port_in_use` | HL7: port jest zajęty; mostek ponawia sam |
| „Ten komputer nie ma takiego adresu”, „System nie pozwala otworzyć tego portu”, „Nie udało się otworzyć portu” | `address_not_here`, `port_not_allowed`, `port_not_opened` | HL7: zły „Nasz adres” albo port poniżej 1024 bez uprawnień |
| „Wiadomość została odrzucona” | `message_refused` | HL7: wiadomości nie da się odczytać albo łamie standard; obok jest miejsce i reguła |
| „Łączył się ktoś spoza listy dozwolonych”, „Za dużo połączeń naraz”, „Nie udało się zaszyfrować połączenia z systemem, który się łączył” | `peer_not_allowed`, `too_many_connections`, `peer_tls` | HL7: popraw „Kto może się łączyć”, limit połączeń albo certyfikaty; obok jest adres, z którego ktoś się łączył |
| „Druga strona od razu zamknęła połączenie” | `hung_up` | HL7: szpital nie przyjmuje połączeń z naszego adresu albo szyfrowanie jest inne po obu stronach |
| „Ten adres jest niedozwolony”, „Nie znaleziono adresu” | `address_not_allowed`, `address_unresolved` | reguły adresów, DNS |
| „Sterownik tego rodzaju mostka jest niedostępny” | `driver_unavailable` | node bez sterownika |

Nieznany kod jest pokazywany jako „Błąd połączenia”.

#### Kiedy „Ostatni błąd” znika

Ostatni błąd trasy znika dopiero wtedy, gdy mostek ma dowód, że jego przyczyna
ustała; sam powrót stanu do „Działa” błędu nie kasuje. Błędy dzielą się na trzy
rodzaje:

| Rodzaj | Przykłady | Kiedy znika |
| --- | --- | --- |
| Błąd połączenia | logowanie (`auth_refused`), sieć (`network`, `server_unavailable`), TLS, host wirtualny (`vhost_not_allowed`), `protocol`, `timeout`, `closed`; `send`, gdy sterownik uznał połączenie za podejrzane | gdy trasa znów łączy się z serwerem. Trasa „na zewnątrz” kasuje go po udanym połączeniu, jeszcze przed odczytem z topiku, więc **także bez żadnego ruchu** (pusty topik, brak nowych wiadomości). Trasa „z zewnątrz” kasuje go po pierwszym udanym odbiorze (także pustym) |
| Błąd trasy | brak prawa do giełdy lub kolejki (`topic_not_authorized`), brak giełdy lub kolejki (`exchange_not_found`, `queue_not_found`), `declare_mismatch`, `queue_locked`, `broker_blocked`, `message_too_large`, `route_invalid`, `send` w pozostałych przypadkach, błąd zapisu do topiku (`publish`) | tylko gdy trasa pokaże, że działa. Trasa „na zewnątrz”: po dostarczeniu wiadomości (serwer ją przyjął). Trasa „z zewnątrz”: po udanym odbiorze (kolejka lub subskrypcja otwarta, trasa odbiera; nie musi przyjść żadna wiadomość) albo po zapisaniu wiadomości do topiku. Samo odnowione połączenie go nie kasuje, bo serwer mógł nadal odmawiać dostępu do tego miejsca |
| Zdarzenie | `bridge_rejected`, `bridge_delivery_failed`, `mapping`, `payload_too_large`, `source_dropped`, `delivery`, `delivery_failure`, `fetch`, `open_consumer`, `topic`, `topic_missing`, `access_denied`, `environment` | nie znika po powrocie połączenia ani po dostarczeniu wiadomości: zostaje jako ostatni błąd, dopóki nie zastąpi go nowszy. Tak jak dotąd |

Dostarczenie wiadomości jest też dowodem, że połączenie działa, więc kasuje błędy
obu pierwszych rodzajów. Podział błędów MQTT na połączenie i trasę nie jest tu
wyliczony: dotyczy go ta sama zasada, ale tabela wymienia tylko kody, które
sprawdzono w kodzie RabbitMQ i we wspólnych pompach.

#### Nowe kody RabbitMQ i co zrobić

Kod i napis w kolumnie „Ostatni błąd”; stan trasy w nawiasie.

| Kod i napis | Znaczenie i co zrobić |
| --- | --- |
| `vhost_not_allowed`: „Brak dostępu do hosta wirtualnego” (stan „Błędna konfiguracja”) | Broker odmówił otwarcia vhosta (kod 530): vhost z pola „Host wirtualny” nie istnieje albo użytkownik nie ma do niego żadnego prawa. Login i hasło zostały przyjęte. Popraw nazwę vhosta albo nadaj użytkownikowi prawa w tym vhoście; mostek ponawia sam. Test połączenia pokazuje ten błąd w kroku „Połączenie” jako „Ustawienia są błędne.” |
| `exchange_not_found`: „Serwer nie ma takiej giełdy” (stan „Błędna konfiguracja”) | Trasa „na zewnątrz” publikuje na giełdę, której nie ma w vhoście (broker zamyka kanał trasy, kod 404). Utwórz giełdę albo popraw nazwę w trasie. Dotyczy tylko tej trasy; inne trasy i połączenie działają. Trasa rusza sama po utworzeniu giełdy. Mostek nie tworzy giełd |
| `queue_not_found`: „Serwer nie ma takiej kolejki” (stan „Błędna konfiguracja”) | Trasa „z zewnątrz” nie znajduje kolejki (404), a „Utwórz kolejkę, jeśli jej nie ma (trwała)” jest wyłączone; albo kolejkę usunięto w trakcie pracy. Utwórz kolejkę, popraw nazwę albo włącz tworzenie. Trasa rusza sama |
| `declare_mismatch`: „Kolejka istnieje z innymi ustawieniami” (stan „Błędna konfiguracja”) | Broker odpowiedział 406 na utworzenie kolejki. Mostek nie deklaruje ponownie istniejącej kolejki (najpierw sprawdza ją deklaracją pasywną), więc to się zdarza tylko wtedy, gdy kolejka pojawiła się w RabbitMQ między sprawdzeniem a utworzeniem, z innymi argumentami niż `x-queue-type` i `x-single-active-consumer`. Wyłącz „Utwórz kolejkę…” i użyj kolejki, która już jest, albo usuń rozbieżną kolejkę w RabbitMQ |
| `queue_locked`: „Kolejkę trzyma na wyłączność inne połączenie” (stan „Ponawia połączenie”) | Kolejka jest wyłączna (`exclusive`) i należy do innego połączenia (405). Mostek ponawia z odstępem; zwolnij kolejkę albo wskaż inną. Mostek nie tworzy kolejek wyłącznych. Test połączenia zgłasza to samo w kroku „Miejsca tras” jako `queue_locked` („Kolejkę trzyma na wyłączność inne połączenie.”). Kod wynika z mapowania odpowiedzi 405 i z testów jednostkowych; nie był wywołany na prawdziwym brokerze |
| `broker_blocked`: „Serwer wstrzymał przyjmowanie (mało pamięci lub dysku)” (stan „Ponawia połączenie”) | RabbitMQ ma alarm pamięci lub dysku i zablokował połączenie publikujące. Trasy „na zewnątrz” czekają bez rozłączania, trasy „z zewnątrz” działają. Zdejmij alarm w RabbitMQ; patrz „RabbitMQ: połączenie, czasy i dwa połączenia mostka” |
| `timeout`: „Serwer nie odpowiedział na czas” (stan „Ponawia połączenie”) | Broker przestał odpowiadać: nie przyszły heartbeaty (zamrożony proces, odcięta sieć bez zamknięcia połączenia) albo nie dokończył nawiązywania połączenia w „Czasie na połączenie”. Mostek zamyka oba połączenia i otwiera nowe, z odstępem do 60 s. Zamrożony broker jest wykrywany w ciągu około 2 × „Sprawdzanie połączenia (s)” (domyślnie ok. 60 s). Sprawdź stan i sieć brokera |
| `protocol`: „Serwer odpowiedział w nieoczekiwany sposób” (stan „Błędna konfiguracja”, po nawiązaniu połączenia „Ponawia połączenie”) | Broker wysłał coś, czego klient nie rozumie; najczęściej zwykłe AMQP na porcie TLS albo odwrotnie. Sprawdź port i „Zabezpieczenie połączenia” (5671 z TLS, 5672 bez) |
| `topic_not_authorized`: „Serwer nie pozwala na to miejsce” | Brak prawa do giełdy lub kolejki trasy; patrz „Uprawnienia w RabbitMQ” |

### Uprawnienia w RabbitMQ

Użytkownik mostka (login z mostka albo użytkownik odpowiadający certyfikatowi
przy EXTERNAL) potrzebuje w vhoście mostka praw `configure`, `write` i `read`
(wyrażenia regularne nazw zasobów, `rabbitmqctl set_permissions`). Ile z nich
jest potrzebne, zależy od tras:

| Co robi mostek | Prawo | Do czego |
| --- | --- | --- |
| Otwarcie połączenia | wpis uprawnień użytkownika dla vhosta (`set_permissions`) | bez wpisu broker odmawia otwarcia vhosta (`vhost_not_allowed`); użytkownik z `^$` w trzech prawach vhost otwiera (sprawdzone) |
| Trasa „na zewnątrz” (publikacja) | `write` na giełdzie trasy (przy giełdzie domyślnej, wg dokumentacji RabbitMQ, na `amq.default`) | bez niego `topic_not_authorized`, ostatni błąd w trasie; sprawdzone na brokerze: użytkownik tylko z `read` nie publikuje |
| Trasa „z zewnątrz” (odbiór i potwierdzanie) | `read` na kolejce trasy | konsument i `basic.ack` |
| Trasa „z zewnątrz” z „Utwórz kolejkę…”, gdy kolejki nie ma | `configure` na kolejce | utworzenie trwałej kolejki; jeśli kolejka już jest, mostek jej nie deklaruje |
| „Miejsca tras” w teście połączenia | prawo do sprawdzanego zasobu | deklaracja pasywna giełdy lub kolejki (dla trasy „na zewnątrz” przez giełdę domyślną: kolejki z klucza trasowania). RabbitMQ sprawdza uprawnienia także przy deklaracji pasywnej: sprawdzone na RabbitMQ 4.4.1, login z dostępem do vhosta, ale bez żadnych praw na zasobach, dostaje `place_refused` dla giełdy i dla kolejki; które pojedyncze prawo wystarcza do samej deklaracji pasywnej, nie zostało sprawdzone |

Mostek nigdy nie usuwa kolejek ani giełd i nie tworzy giełd ani powiązań, więc
nie potrzebuje do tego żadnych uprawnień. Przykład (hipotetyczny, do
dostosowania) dla vhosta `/lab`, giełdy `wyniki` i kolejki `zlecenia`:

```text
rabbitmqctl set_permissions -p /lab mostek "^zlecenia$" "^wyniki$" "^zlecenia$"
```

Pierwsze wyrażenie to `configure`, drugie `write`, trzecie `read`. Dla trasy
„na zewnątrz” przez giełdę domyślną dodaj `amq.default` do wyrażenia `write`.
To założenie wynika z dokumentacji RabbitMQ, nie było sprawdzane na brokerze
testowym (tam użytkownik `tf` ma `.*` we wszystkich trzech prawach). Odmowa
prawa na zasobie trasy to `topic_not_authorized` tej trasy, a nie „Odmowa
logowania”: błędne uprawnienia nie wstrzymują mostka na 10 minut.

### Test połączenia

Kody wyniku kroków: `ok`, `config_invalid` („Ustawienia są błędne.”, z
rozróżnieniem „Ustawienia certyfikatów są błędne.”, „Ustawienia połączenia są
błędne.” i „Ustawienia przenoszenia danych są błędne.”), `driver_unavailable`, `address_unresolved` („Nie znaleziono
adresu serwera.”), `address_not_allowed`, `tls_invalid` („Certyfikaty są
nieprawidłowe.”), `auth_refused` („Serwer odmówił logowania.”),
`connect_failed` („Nie udało się połączyć.”), `place_missing` („Brakuje miejsca
trasy w drugim systemie.”, krok „Miejsca tras”, podpowiedź „Utwórz brakującą
giełdę lub kolejkę albo popraw trasę.”), `place_refused` („Serwer nie pozwala
na miejsce trasy.”, podpowiedź o prawach: „Sprawdź w RabbitMQ, czy login ma
prawo zapisu do giełdy lub odczytu kolejki (uprawnienia hosta
wirtualnego).”), `queue_locked` („Kolejkę trzyma na wyłączność inne
połączenie.”, podpowiedź jak przy `place_missing`), `skipped`. Przy
niepowodzeniu kroku „Miejsca tras” okno dopisuje do tekstu „Trasa: …” z
topikiem i miejscem trasy, która nie przeszła. Test jest wykonywany z
noda, który obsługuje żądanie (okno mówi: „Sprawdzono z node <node>.”), więc
wynik może się różnić od widoku innego noda (inna zapora, inny DNS).

### Błędy przy zapisie

| Napis | Kod |
| --- | --- |
| „Mostek o tej nazwie już istnieje.” | `bus.bridge_name_taken` |
| „Ustawienia mostka są niepoprawne. Sprawdź zaznaczone pola.” | `bus.bridge_invalid` |
| „Certyfikaty lub ustawienia szyfrowania są niepoprawne.” | `bus.bridge_tls_invalid` |
| „Ustawienia przenoszenia danych w trasie są niepoprawne.” | `bus.bridge_mapping_invalid` |
| „Połączenie bez szyfrowania wymaga potwierdzenia.” | `bus.bridge_unencrypted_unconfirmed` |
| „Nie wszystkie nody są gotowe na mostki.” | `bus.bridge_nodes_not_ready` |
| „Ktoś zmienił ten mostek w międzyczasie. …” | `bus.bridge_changed` |
| „Tej cechy mostka nie da się zmienić. Utwórz nowy mostek.” (nazwa, rodzaj) | `bus.bridge_immutable` |
| „Wpisana nazwa nie zgadza się z nazwą mostka.” | `bus.bridge_confirm_name_mismatch` |
| „Hasło lub klucz jest za duże (najwyżej 64 KiB).” | `bus.bridge_secret_too_large` |
| „Tym kluczem zarządza mostek. …” | `bus.bridge_key_managed` |
| „Tego klucza nie da się obrócić ani usunąć …” | `bus.bridge_key_protected` |
| „Topiku <topik> nie można usunąć: ma trasę w mostku <mostek>. …” | `bus.topic_used_by_bridge` |

Przy `bus.bridge_invalid` mostek RabbitMQ wskazuje pole i kod, a formularz
pokazuje je przy polu. Kody RabbitMQ: `routing_key_empty` („Przy giełdzie
domyślnej podaj klucz trasowania (nazwę kolejki) albo wyrażenie miejsca
docelowego.”), `queue_duplicate` („Inna trasa tego mostka odbiera już z tej
kolejki.”; liczą się także wyłączone trasy), `queue_reserved` („Nazw
zaczynających się od amq. nie można tworzyć.”). Zapis odrzuca też
nieznane klucze w `endpoint`, `auth` i trasach, `prefetch` poza 1-2000,
„Rodzaj tworzonej kolejki” bez „Utwórz kolejkę…” i logowanie „Certyfikat
klienta” bez zabezpieczenia „Szyfrowane z certyfikatem klienta”.

### Najczęstsze objawy

- **Trasa „na zewnątrz” nic nie wysyła, stan „Działa”.** Sprawdź, czy wiadomości
  powstały po dodaniu trasy (trasa nie wysyła historii), czy mostek nie widzi
  danych przez regułę ukrywania, czy trasa jest włączona i czy odbiorca nie jest
  wstrzymany. „Czeka na wysłanie” pokazuje zaległość.
- **Zaległość rośnie.** Serwer nie nadąża albo nie odpowiada. Sprawdź okno i
  partię (rozdział „Wartości domyślne i limity”, uwaga o Nagle) oraz stan serwera.
- **Duplikaty po stronie serwera.** Oczekiwane po zerwaniu połączenia, awarii
  lidera albo restarcie; deduplikuj po `tf-msg-id` (MQTT 5).
- **Brakuje wiadomości na trasie „z zewnątrz”.** Zobacz „Nieprzetworzone”
  (`dlq.bridge_reason`), liczniki „odrzucone”, QoS 0, oraz czy czas pamiętania sesji
  nie minął podczas przerwy.
- **RabbitMQ: trasa „na zewnątrz” działa, a wiadomości nie ma w kolejce.**
  Sprawdź, czy „Odkładaj wiadomość, której żadna kolejka nie przyjmie” jest
  zaznaczone. Bez tego RabbitMQ po cichu wyrzuca wiadomość, której giełda nie
  skieruje do żadnej kolejki (zła nazwa kolejki przy giełdzie domyślnej,
  brak powiązania), a mostek liczy ją jako dostarczoną. Z zaznaczonym polem
  takie wiadomości trafiają do „Nieprzetworzonych”.
- **RabbitMQ: trasa stoi z błędem miejsca.** `exchange_not_found`,
  `queue_not_found`, `topic_not_authorized`: uruchom „Sprawdź połączenie” i
  sprawdź krok „Miejsca tras” (`place_missing`, `place_refused`).
- **RabbitMQ: wiadomości z kolejki znikają po odrzuceniu przez topik.**
  Odrzucona wiadomość jest odrzucana w brokerze bez ponownego kolejkowania;
  kopia jest w „Nieprzetworzonych”.
- **Stan „Odmowa logowania” po zmianie serwera.** Komunikat „Brakuje sekretu
  „hasło”, bez którego mostek się nie połączy.” Zmiana adresu albo listy
  serwerów usunęła sekrety - ustaw je ponownie.

## Monitorowanie (Zabbix)

Eksport Zabbix (szablon `tentaflow-core/assets/zabbix-template.xml`, grupa szablonów „Templates/Applications”)
ma 14 metryk mostków. To agregaty na instancję busa z etykietą `bus_instance`, bez
etykiet mostka ani trasy (bez LLD per mostek). Reguła wykrywania „TentaBus instances”
znajduje instancje busa działające na nodzie i tworzy dla każdej osobny zestaw pozycji
(klucz `tentaflow_bus_...[<instancja>]`), który czyta tylko próbkę swojej instancji.

Stan:

- `tentaflow_bus_bridges_configured` - mostki instancji znane temu nodowi,
  także wyłączone.
- `tentaflow_bus_bridges_running` - mostki w stanie „Działa” na tym nodzie.
- `tentaflow_bus_bridges_failing` - mostki włączone, które nie działają: ponawiają
  połączenie, mają odmowę dostępu, wyłączony lub brakujący klucz, pauzę administratora,
  błędną konfigurację, czekają na replikację itp. Nie liczy się mostek wyłączony ani
  „bezczynny” (node nie prowadzi żadnej partycji tego mostka, robi to inny node).

Liczniki (rosnące, Zabbix liczy z nich tempo):

- `tentaflow_bus_bridge_out_msgs_total`, `tentaflow_bus_bridge_in_msgs_total`
- `tentaflow_bus_bridge_out_bytes_total`, `tentaflow_bus_bridge_in_bytes_total`
- `tentaflow_bus_bridge_delivery_errors_total` - błędy tras „na zewnątrz”, po
  których trasa ponawia próbę: wysyłka, połączenie, pobranie z topiku, brak prawa
  (te same zdarzenia co wpisy audytu `bus.bridge.delivery_retry`). Wiadomości
  odłożone (`delivery_failed`) liczy `dlq_total`.
- `tentaflow_bus_bridge_reconnects_total` - połączenia zerwane przez mostek w celu
  otwarcia nowego. Połączenie, które sterownik odnowi sam, bez udziału mostka
  (np. pętla klienta MQTT), nie jest tu liczone.
- `tentaflow_bus_bridge_dlq_total` - wiadomości odłożone do „Nieprzetworzonych”,
  oba kierunki.
- `tentaflow_bus_bridge_loop_dropped_total` - wiadomości odrzucone przez ochronę
  przed pętlą, oba kierunki.

Liczniki nie maleją po usunięciu trasy, usunięciu mostka ani po wyłączeniu
i ponownym włączeniu instancji. Zerują się dopiero po restarcie procesu.

Opóźnienia (p95, z mierników statystyk ruchu, nie z mostków):

- `tentaflow_bus_publish_latency_p95_us[<instancja>]` i
  `tentaflow_bus_consume_latency_p95_us[<instancja>]` - p95 czasu publikacji i
  dostarczenia w mikrosekundach z ostatnich pięciu pełnych minut i bieżącej;
  0, gdy nic nie zmierzono.
- `tentaflow_flow_latency_p95_us` (na hoście) - p95 czasu przepływów.
- `tentaflow_traffic_stats_overflowed_total` - ile razy licznik statystyk
  zrzucił klucz do „Pozostałe” (limit 10 000 kluczy).

Statystyki ruchu, ich zapis i eksport: `docs/BUS_STATYSTYKI_DZIENNIK.md`.

Wskaźniki chwilowe:

- `tentaflow_bus_bridge_out_lag_max` - największa liczba rekordów, które trasa
  „na zewnątrz” ma jeszcze do wysłania (ta sama liczba co zaległość na ekranie mostka).
- `tentaflow_bus_bridge_out_lag_seconds_max` - wiek w sekundach najstarszego
  rekordu, który mostek trzyma i jeszcze go nie dostarczył (liczony od znacznika
  czasu rekordu).
- `tentaflow_bus_bridge_in_inflight_bytes` - bajty trzymane przez trasy
  „z zewnątrz” między odczytem z serwera a zapisem do busa.

Usuwanie danych (na hoście, z wyzwalaczami w szablonie):

- `tentaflow_erasures_failing` - ile usuniętych organizacji i topików ma na tym
  nodzie dane, których nie udało się jeszcze usunąć. Wyzwalacz (wysoki) zapala się,
  gdy wartość jest większa od zera; node ponawia próby sam.
- `tentaflow_erasure_databases_waiting` - ile baz PostgreSQL w trybie `external`
  czeka na potwierdzenie, że administrator bazy wykonał skrypt. Wyzwalacz
  (ostrzeżenie) zapala się po dobie.

Wszystkie wartości są lokalne dla noda: opisują trasy, które ten node obsługuje.
Node, który nie prowadzi partycji trasy, nie zwiększa jej liczników. Obraz całej
siatki to suma po nodach, którą Zabbix liczy per host.

Wyzwalacz w szablonie, osobny dla każdej instancji busa: „TentaBus <instancja>: bridge
not running for more than {$TENTAFLOW.BUS.BRIDGE_FAILING_FOR}” (priorytet wysoki), wyrażenie
`min(/TentaFlow Node/tentaflow_bus_bridges_failing[{#BUS_INSTANCE}],{$TENTAFLOW.BUS.BRIDGE_FAILING_FOR})>0`.
Makro `{$TENTAFLOW.BUS.BRIDGE_FAILING_FOR}` ma w szablonie wartość `5m`. Przy dzienniku
komunikatów, gdzie już kilka minut bez bazy jest istotne, ustaw na hoście krótszy czas,
np. `1m` (pozycje są czytane co minutę, więc krótszy czas niż `1m` to jedna próbka).
Szczegóły pojedynczego mostka są w interfejsie (sekcja „Stan”), a zdarzenia w „Dzienniku”
i audycie.

Szablon jest w formacie XML Zabbiksa 6.0 i importuje się do 6.0 bez zmian (Konfiguracja -
Szablony - Import albo `configuration.import` w API). Sprawdzone na Zabbiksie 6.0.49.
Test `the_template_uses_only_constants_the_xml_of_zabbix_6_0_takes` pilnuje, żeby
szablon używał tylko stałych, które przyjmuje import 6.0.

Połączenie z nodem jest zawsze weryfikowane (`verify_peer` i `verify_host` = YES na
pozycji `tentaflow_metrics_raw`). W 6.0 te pola nie przyjmują makra, więc szablon nie ma
już makra `{$TENTAFLOW.METRICS.TLS_VERIFY}`. Jeśli node ma certyfikat samopodpisany,
zaimportuj go do zaufanych CA serwera (lub proxy) Zabbiksa. Kto świadomie chce
połączenia bez weryfikacji, klonuje szablon i w klonie ustawia NO na tej pozycji.

### Przejście ze starego szablonu (pozycje bez instancji)

Wcześniejsze wersje szablonu miały jedną pozycję na host dla każdej metryki busa.
Klucz nie miał argumentu, np. `tentaflow_bus_topic_count` albo
`tentaflow_bus_bridges_failing`, i wyzwalacz „TentaBus bridge not running for more than
5 minutes” był na `tentaflow_bus_bridges_failing`. Obecny szablon tworzy te pozycje dla
każdej instancji busa przez regułę wykrywania `tentaflow_bus_instance_discovery`. Mają
one klucz z instancją, np. `tentaflow_bus_topic_count[<instancja>]`.

Tamte wersje nie importowały się do 6.0. Import odrzucał:

- typ `DEPENDENT_ITEM` (6.0 zna tylko `DEPENDENT`);
- `uuid` przy makrach;
- grupę bez `uuid`;
- makro w `verify_peer` i `verify_host`.

Jeśli taki szablon jest w Zabbiksie, ktoś go poprawił ręcznie. Poniższe zachowanie
sprawdziłem na Zabbiksie 6.0.49. Był tam szablon z commita 544f3eae3, poprawiony w tych
czterech miejscach, i host, który zbierał dane z jedną instancją busa. Na niego zaimportowałem
obecny szablon, a potem drugi raz go zaimportowałem do pustego Zabbiksa.

- **Pozycje węzła** (`tentaflow_metrics_raw`, `tentaflow_cpu_usage_percent` itd.) mają w
  obu wersjach ten sam `uuid` i klucz. Import aktualizuje je w miejscu: zostaje ten sam
  itemid i cała historia.
- **Stara pozycja bez argumentu przy dwóch lub więcej instancjach busa** przestaje działać.
  Wzorzec Prometheus pasuje wtedy do kilku linii i Zabbix oznacza pozycję jako
  nieobsługiwaną („multiple matching metrics found”). Przy jednej instancji działa dalej.
- **Import z wyłączonym „Usuń brakujące”** (`deleteMissing: false` dla pozycji i
  wyzwalaczy):
  - Stare pozycje i stary wyzwalacz zostają na szablonie i na hostach, z tym samym itemid
    i historią.
  - Obok nich reguła wykrywania tworzy pozycje i wyzwalacze dla każdej instancji. Dzieje się
    to po pierwszej wartości pozycji `tentaflow_metrics_raw`, czyli najpóźniej po minucie.
  - Przy jednej instancji jeden problem z mostkiem daje wtedy dwa zdarzenia: ze starego
    wyzwalacza i z „TentaBus <instancja>: bridge not running for more than 5m” (wartość
    makra `{$TENTAFLOW.BUS.BRIDGE_FAILING_FOR}`).
- **Import z włączonym „Usuń brakujące”**:
  - Stare pozycje i stary wyzwalacz znikają od razu z szablonu i ze wszystkich hostów.
    Pozycje dla instancji i pozycje węzła zostają nietknięte.
  - Historia i trendy nie przechodzą na nowe pozycje. W Zabbiksie należą one do itemid, a
    pozycje `...[<instancja>]` mają nowe itemid i zaczynają od zera.
  - Zabbix zapisuje usunięte pozycje w tabeli `housekeeper` (history, history_uint,
    history_str, history_text, history_log, trends, trends_uint, events). Housekeeper
    kasuje ich wiersze przy najbliższym przebiegu: domyślnie co godzinę, a od razu po
    `zabbix_server -R housekeeper_execute`. Tak samo znikają zdarzenia starego wyzwalacza.
- **Makro `{$TENTAFLOW.METRICS.TLS_VERIFY}`** znika z szablonu przy każdym imporcie
  obecnej wersji, niezależnie od „Usuń brakujące”. Wartość tego makra ustawiona na hoście
  nic już nie zmienia. Host, który miał `NO` i łączy się z certyfikatem samopodpisanym, po
  imporcie przestaje odczytywać `tentaflow_metrics_raw`, a z nią wszystkie pozycje
  szablonu. Przed importem zaimportuj certyfikat noda do zaufanych CA Zabbiksa albo użyj
  klona szablonu (patrz wyżej).
- **Wykresy, pulpity, mapy, raporty i akcje**: szablon nie ma własnych wykresów ani
  pulpitów. Wszystko, co zbudowano na starych pozycjach lub na starym wyzwalaczu, trzeba
  przepiąć ręcznie na pozycje `...[<instancja>]` i nowe wyzwalacze. Zabbix nie robi tego
  sam, a po usunięciu starych pozycji te elementy tracą swoje dane.

Historia nie przechodzi między starym a nowym kluczem w żadną stronę. Pozycja
`tentaflow_bus_bridges_failing` i pozycja `tentaflow_bus_bridges_failing[<instancja>]` to
dla Zabbiksa dwie różne pozycje z osobnymi itemid. Nowa zaczyna bez historii i bez trendów,
a historia starej znika razem z nią. Powrót do starego szablonu nie przywraca jej z nowych
pozycji.

Zalecana kolejność:

1. **Zaufanie do certyfikatu noda.** Pozycję `tentaflow_metrics_raw` odpytuje serwer
   Zabbiksa albo proxy, które obsługuje host. Ten proces musi ufać certyfikatowi noda:
   certyfikat CA (albo sam certyfikat samopodpisany) trafia do zaufanych CA systemu na
   maszynie serwera lub proxy (np. `update-ca-trust` albo `update-ca-certificates`), a
   potem serwer lub proxy trzeba uruchomić ponownie. Dotyczy to każdego hosta, który
   dotąd miał na hoście makro `{$TENTAFLOW.METRICS.TLS_VERIFY}` = `NO`.
2. **Zgodność nazwy hosta.** `verify_host` = YES porównuje nazwę z makra
   `{$TENTAFLOW.METRICS.URL}` z nazwami w certyfikacie noda (SAN). Adres w makrze musi być
   jedną z tych nazw. Adres IP przechodzi tylko wtedy, gdy certyfikat ma ten adres jako
   SAN typu IP. Sprawdź to przed importem, np. `curl -sS -o /dev/null -w '%{http_code}'
   -H 'Authorization: Bearer <token>' <URL>` uruchomionym z maszyny serwera lub proxy:
   ma zwrócić 200 bez opcji `-k`.
3. **Przepięcie wykresów, pulpitów i alarmów.** Własne wykresy, pulpity, mapy, raporty,
   wyzwalacze zależne i akcje (powiadomienia, eskalacje) przepnij na klucze
   `...[<instancja>]` i na nowe wyzwalacze „TentaBus <instancja>: ...”. Zabbix nie zrobi
   tego sam.
4. **Ochrona historii.** Jeśli historia starych pozycji jest potrzebna dłużej, wyeksportuj
   ją przed krokiem 6 (`history.get` i `trend.get` w API albo eksport z „Najnowszych
   danych”). Po usunięciu starych pozycji housekeeper ją skasuje.
5. **Import z wyłączonym „Usuń brakujące”.** Zaimportuj obecny szablon z
   `deleteMissing: false` dla pozycji i wyzwalaczy. Potem **sprawdź surową metrykę**: w
   „Najnowszych danych” pozycja `tentaflow_metrics_raw` każdego hosta ma świeżą wartość i
   nie jest „nieobsługiwana” (w API `item.get` z `state` = 0 i bez `error`). Błąd w
   rodzaju „SSL certificate problem” albo „SSL: no alternative certificate subject name
   matches” oznacza krok 1 albo 2. Najpóźniej po minucie reguła wykrywania tworzy
   pozycje `...[<instancja>]`; sprawdź, że mają wartości.
   - Przy jednej instancji busa stare pozycje zbierają dalej, a ich historia zostaje.
6. **Import z włączonym „Usuń brakujące”.** Dopiero gdy krok 5 pokazał wartości na
   nowych pozycjach, zaimportuj szablon ponownie z włączonym „Usuń brakujące” dla pozycji
   i wyzwalaczy.

## Wydajność i gwarancje (pomiary)

Pomiary bramek mostka MQTT z 3 grudnia 2026 (skrypt `scripts/bus-bridge-gates.sh`,
profil `release-fast`, wiadomości 1 KiB, jeden subskrybent).

Sprzęt:

| | rig26 (x86) | Mac (arm64) |
| --- | --- | --- |
| CPU | AMD EPYC 7282, 16 rdzeni / 32 wątki | Apple M4, 10 rdzeni |
| RAM | 188 GB | 16 GB |
| System | Fedora 43 | macOS |
| Broker | Mosquitto 2.1.4 w Dockerze, na tej samej maszynie | Mosquitto 2.1.4 natywnie |

Maszyna rig26 jest współdzielona (obciążenie 6-11), rozrzut pojedynczych
pomiarów to 10-15 %. Liczb z obu maszyn nie porównuj jak ranking sprzętu.

Wyniki pełnego przebiegu na rig26:

| Bramka | Próg | Wynik |
| --- | --- | --- |
| Testy integracyjne z prawdziwymi brokerami | wszystkie | 14 z 14 |
| Testy chaosu (m.in. restarty brokera, `kill -9`, zamrożony broker, utrata pakietów, opóźnienie 500 ms, zmiana hasła w trakcie) | zero strat | 12 scenariuszy z 12, zero strat, zero naruszeń kolejności |
| Na zewnątrz, QoS 1 (okno 1000, partia 10 000) | ≥ 20 000 wiad./s | 26 320 |
| Na zewnątrz, QoS 0 (okno 1000, partia 10 000) | w tym pomiarze: ≥ 80 000 wiad./s (dziś: ≥ 80 % surowego sufitu, patrz niżej) | **61 410, bramka nie przeszła** przy progu stałym |
| Z zewnątrz, QoS 1 | ≥ 20 000 wiad./s | 50 067 |
| 1 mln wiadomości, 3 restarty brokera i 1 `kill -9` | zero strat | zero strat w obu kierunkach, 151,5 s, duplikaty obecne |
| Pamięć na trasę | ≤ 64 MiB | 5 MiB |
| Soak 900 s, 5000 wiad./s | wzrost ≤ 8 MiB | wzrost 4 MiB, bez strat |
| Utrata noda-lidera | wznowienie ≤ 15 s | ok. 3,0 s, bez strat (test w jednym procesie, bez opóźnień sieci mesh) |

Uwagi:

- Bramka QoS 0 (stałe 80 000) nie przeszła na rig26, a na Macu ta sama
  konfiguracja daje ok. 268 tys. wiad./s. Mosquitto jest jednowątkowy i przy
  61 tys. wiad./s zużywa ok. 77 % rdzenia. Stały próg dla tej bramki został
  potem zastąpiony progiem względnym (rozdział „Bramki względem sufitu brokera”
  niżej); wynik pełnego przebiegu z nowym progiem nie jest zapisany w tym
  dokumencie.
- Wpływ okna (QoS 1, rig26, Mosquitto z Nagle): okno/partia 100/100: 2 565 wiad./s;
  1000/1000: 18 464; 1000/10 000: 26 320.
- Soak 60-minutowy wykonany przed zmianą limitu pamięci offsetów grup z 8 do
  1 MiB zakończył się wzrostem ok. 20 MiB przy granicy 8 MiB (ograniczony wzrost
  w silniku, nie przeciek mostka). Limit 1 MiB jest w kodzie (dla nowych
  katalogów busa); ponowny pomiar po zmianie nie jest w wynikach.
- Utrata lidera i przekazanie prowadzenia były mierzone w jednoprocesowym
  środowisku z trzema nodami; prawdziwa sieć doda opóźnienia. Prawdziwa elekcja
  i wielu nadzorców w teście 3-nodowym nie zostały sprawdzone.
- Nie uruchomiono: Kafka (nie istnieje), chaos na EMQX, bramek na Windows.
  Wyników pełnego przebiegu bramek RabbitMQ (testy integracyjne i chaos) nie
  ma w tym dokumencie.

### Bramki względem sufitu brokera i RabbitMQ

Skrypt `scripts/bus-bridge-gates.sh` mierzy dwie bramki jako **część surowego
sufitu**, a nie liczbę bezwzględną: po każdym przebiegu mostka ten sam proces
mierzy publikację bez mostka, na tym samym hoście, z tym samym rozmiarem i
liczbą wiadomości (rumqttc QoS 0 z oknem 1000 dla MQTT; lapin, jedno
połączenie, jeden kanał, potwierdzenia, okno 1000 dla RabbitMQ). Próg to 0,80
(zmienne `TENTAFLOW_BRIDGE_GATE_M1_QOS0_RATIO` i
`TENTAFLOW_BRIDGE_GATE_A1_OUT_RATIO`), werdykt bierze się z przebiegu o medianie
ilorazu, a bramka bez zmierzonego sufitu to `BLOCKED`, nigdy zaliczenie. Pozostałe
bramki mają progi bezwzględne; dla RabbitMQ „z zewnątrz” (prefetch 500, 1 KiB)
to ≥ 30 000 wiad./s.

Wynik bramki RabbitMQ „na zewnątrz” na hoście testowym: surowy sufit ok. 24 tys.
wiad./s, mostek osiągnął 0,84 tego sufitu (próg 0,80). Te liczby podano przy
pisaniu dokumentu; w repozytorium nie ma ich zapisanych poza kodem bramki.

**Ograniczenie przepustowości trasy RabbitMQ „na zewnątrz”.** Trasa używa
jednego kanału AMQP z potwierdzeniami (jeden kanał na trasę, kolejność w
partycji wymaga jednego potoku), więc przepustowość pojedynczej partycji jest
ograniczona tym, ile potrafi jeden kanał do brokera: to jest ten surowy sufit
(jedno połączenie, jeden kanał), względem którego mierzona jest bramka. Mostek
nie obiecuje więcej niż ok. 0,8 tej wartości na brokerze i sprzęcie, na których
ją zmierzono, a sam sufit zależy od brokera, sieci i rozmiaru wiadomości.


## Ograniczenia

- **Brak natywnego nasłuchu MQTT**: TentaBus nie jest brokerem MQTT i nie
  przyjmuje połączeń klientów MQTT; potrzebny jest zewnętrzny broker.
- **Brak audytu pojedynczej wiadomości w mostkach MQTT i RabbitMQ**: patrz
  „Dziennik i audyt” (wykaz wiadomości daje mostek „Dziennik komunikatów”).
- **Brak przekształcania treści**: mostek nie zmienia formatu ani nie filtruje po
  treści. Użyj przepływu `bus_consume`, `bus_transform`, `bus_publish` na topiku
  pośrednim.
- **MQTT**: nie ma klucza wiadomości, ostatniej woli, subskrypcji współdzielonych
  ani aliasów tematów; QoS 2 tylko dla tras „na zewnątrz”; w MQTT 3.1.1 brak
  nagłówków (a więc `tf-msg-id`, typu treści i ochrony przed pętlą po
  nagłówkach); uwierzytelnianie rozszerzone MQTT 5 nie jest obsługiwane;
  klucze klienta zaszyfrowane hasłem są odrzucane; połączenia IPv6 z TLS są
  pomijane; brak SNI (rozdział „Bezpieczeństwo i RODO”).
- **RabbitMQ**:
  - mostek **nie tworzy giełd ani powiązań** (tworzy tylko kolejki trasy „z
    zewnątrz” z „Utwórz kolejkę…”) i **nigdy nie usuwa** kolejek ani giełd,
  - nie ma priorytetów, TTL wiadomości, transakcji (`tx.*`), kolejek typu stream
    ani AMQP 1.0; automatyczne odtwarzanie połączenia biblioteki klienta jest
    wyłączone (połączenie otwiera ponownie mostek, rozwiązując adresy od nowa),
  - klucze klienta zaszyfrowane hasłem są odrzucane (jak w MQTT),
  - przepustowość trasy „na zewnątrz” ogranicza jeden kanał (rozdział
    „Bramki względem sufitu brokera i RabbitMQ”),
  - trasa „z zewnątrz” trzyma w pamięci do prefetch × rozmiar wiadomości,
  - przy „Odłóż do Nieprzetworzonych” wiadomość jest odrzucana w brokerze bez
    ponownego kolejkowania (kopia jest w „Nieprzetworzonych”),
  - błąd 406 „za duża wiadomość” zamyka kanał trasy, a trasa stoi, dopóki
    „Największa wiadomość (bajty)” nie zostanie ustawiona nie wyżej niż limit
    brokera; pojedynczej wiadomości nie da się wyłączyć z partii.
- **GUI**: brak pola dla wyrażenia klucza trasy „na zewnątrz” (`mapping.key`;
  edycja trasy zachowuje je, jeśli istnieje w konfiguracji). Opcja „pełne dane”
  dla klucza mostka nie jest zaimplementowana. Miejsce czytania trasy „na
  zewnątrz” przesuwa się w zakładce „Odbiorcy”, nie na stronie mostka.
- **Wykres 24 h** pokazuje tylko ten node.
- **Liczniki** wiadomości restartują się z procesem.
- **Sesja po usunięciu trasy** bywa zostawiona na serwerze (rozdział „Wstrzymanie,
  wyłączenie klucza i usunięcie”).
- **Zatrzymanie zablokowanego zapisu**: pompa, która utknęła w synchronicznym
  zapisie do topiku, może przeżyć krótko limit zamknięcia; następca trasy czeka
  na jej zakończenie, więc trasy nie nakładają się.

## Planowane: Kafka

Mostek **Kafka** nie jest jeszcze zaimplementowany. W kreatorze jest widoczny
jako nieaktywny kafelek „wkrótce”. Ma dojść w kolejnym pakiecie (M5-K) w tym
samym interfejsie i modelu (mostek, trasy, klucz bez tokenu). Ten dokument
zostanie uzupełniony, gdy będzie działał; do tego czasu nie należy zakładać
jego zachowania.
