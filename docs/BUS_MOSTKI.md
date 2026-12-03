# TentaBus: mostki do zewnętrznych brokerów

Dokument dla administratorów, którzy łączą topiki TentaBus z systemem poza
TentaFlow. Dziś działają mostki **MQTT** (3.1.1 i 5). Mostki AMQP i Kafka są
planowane (ostatni rozdział). Opisane jest to, co jest w kodzie i w interfejsie
w dniu pisania; liczby i nazwy z ekranów są cytowane dosłownie. Integracja
klientów przez REST jest w osobnym dokumencie: `docs/BUS_REST_INTEGRACJA.md`.

## Czym jest mostek

Mostek to połączenie TentaBus z zewnętrznym serwerem wiadomości (adres,
szyfrowanie, logowanie) oraz lista **tras**. Trasa łączy jeden topik TentaBus
z jednym miejscem po drugiej stronie (dla MQTT: nazwą tematu albo filtrami
tematów) i ma jeden kierunek:

- „Na zewnątrz” (`out`): mostek czyta topik jak odbiorca i wysyła wiadomości
  do zewnętrznego serwera,
- „Z zewnątrz” (`in`): mostek odbiera wiadomości od zewnętrznego serwera i
  zapisuje je do topiku jak producent,
- „W obie strony”: kreator zakłada dwie trasy (jedną na zewnątrz i jedną
  z zewnątrz) dla tego samego topiku.

Jeden mostek ma do 64 tras.

Mostek **nie jest brokerem MQTT**: TentaBus nie nasłuchuje na porcie MQTT.
Łączy się jako klient z brokerem, który już masz (Mosquitto, EMQX i podobne).
Mostek przenosi bajty, klucz, nagłówki i typ treści. Nie zamienia formatów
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

- Wybierz rodzaj systemu. Dostępny jest **MQTT** („Czujniki, urządzenia i
  systemy przemysłowe. Najczęstszy wybór.”). Kafka i RabbitMQ są widoczne jako
  nieaktywne kafelki z napisem „wkrótce”.
- „Nazwa mostka”: małe litery, cyfry i myślniki, 1-48 znaków, bez myślnika na
  początku i na końcu (na przykład `mqtt-szpital`). **Nazwy i rodzaju nie da
  się potem zmienić.** Nazwa musi być unikalna w instancji i organizacji.

### Krok 2: „Jak połączyć się z serwerem?”

| Pole | Wartości i znaczenie |
| --- | --- |
| „Adres serwera” | Sama nazwa lub adres IP, bez `mqtt://`, loginu, ścieżki i znaku `@`. |
| „Port” | 1-65535. Kreator podpowiada 8883. |
| „Wersja protokołu” | „Automatycznie” (`auto`), „MQTT 5” (`v5`), „MQTT 3.1.1” (`v3`). |
| „Zabezpieczenie połączenia” | „Bez szyfrowania” (`off`), „Szyfrowane” (`server`), „Szyfrowane z certyfikatem klienta” (`mutual`). |
| „Logowanie” | „Bez logowania” (`none`), „Login i hasło” (`plain`), „Certyfikat klienta” (`external`). |

**Wersja protokołu.** „Automatycznie” łączy się najpierw przez MQTT 5 i wraca
do 3.1.1 tylko wtedy, gdy serwer pokazuje, że nie zna MQTT 5 (odrzuca wersję
protokołu albo zamyka połączenie zaraz po CONNECT). Nie wraca po odmowie
logowania, odmowie TCP ani po ciszy. Serwer, który raz odpowiedział na MQTT 5,
nie jest już cofany do 3.1.1 do końca życia procesu. Wybrana wersja zostaje w
konfiguracji jako `auto`; faktycznie użyty protokół („mqtt 5” albo „mqtt 3.1.1”)
widać w sekcji „Stan” i „Połączenie” („Teraz działa jako …”).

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
- Nie ma opcji „nie weryfikuj certyfikatu”. Minimalna wersja TLS to 1.2.

**Logowanie.** „Login i hasło” wymaga pól „Login” i „Hasło”. „Certyfikat
klienta” (serwer rozpoznaje mostek po certyfikacie) wymaga zabezpieczenia
„Szyfrowane z certyfikatem klienta”. Hasło i klucz są zapisywane **tylko do
zapisu**: po zapisaniu nie da się ich odczytać ani z interfejsu, ani z żadnej
odpowiedzi serwera.

**Zaawansowane ustawienia połączenia** (zwinięte): „Sprawdzanie połączenia
(s)”, „Czas pamiętania sesji (s)”, „Czas na połączenie (ms)”, „Czas na
odpowiedź (ms)”, „Wiadomości w drodze”, „Limit wiadomości w drodze”, „Bajty w
drodze”, „Największa wiadomość (bajty)”. Zakresy i wartości domyślne są w
rozdziale „Wartości domyślne i limity”.

**„Sprawdź połączenie”.** Przycisk uruchamia test z tego noda, krok po kroku.
Test niczego nie zmienia i nie wysyła żadnej wiadomości. Kroki: „Ustawienia”,
„Obsługa rodzaju”, „Adres”, „Certyfikaty”, „Połączenie” (połączenie i logowanie
do serwera). Cały test ma limit 30 s. Wynik pokazuje dla kroku: „w porządku”,
„błąd” albo „pominięto” (gdy poprzedni krok się nie udał), czas i podpowiedź
(na przykład „Sprawdź login i hasło.”). Nieudany test nie blokuje „Dalej”:
mostek i tak powstanie wstrzymany, a obok przycisku pojawia się ostrzeżenie.

Adresy podlegają regułom bezpieczeństwa: adres usługi metadanych chmury i
adresy lokalne łącza (`169.254.0.0/16`, `fe80::/10`) są zawsze odrzucane,
adresy loopback i `localhost` tylko w środowisku Dev („Adresy loopback i
localhost są dozwolone tylko w środowisku Dev.”). Adresy sieci prywatnych są
dozwolone. Nazwa jest rozwiązywana przy każdym połączeniu - adresy są sprawdzane regułami,
a połączenie idzie po adresie IP.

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

Opcji „pełne dane” nie ma w interfejsie (sekcja „Zaawansowane”: „Przesuwanie
czytania i pełne dane nie są jeszcze dostępne.”).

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
  certyfikat”). Hasła i klucze pokazują wyłącznie „ustawione <data> przez <kto>”
  albo „nie ustawiono”.
- „Trasy”: lista z przyciskami „Dodaj trasę”, „Zmień”, „Usuń”.
- „Dane i dostęp”: karta „Klucz mostka”, tabela „Prawa do topików” z przyciskami
  „Podgląd jak widzi mostek” i „Reguły”.
- „Nieprzetworzone”: topiki tras z liczbą wiadomości i przyciskiem „Otwórz”.
- „Dziennik”: 50 najnowszych zmian i zdarzeń mostka.
- „Zaawansowane”: identyfikator, środowisko, daty, „Wersja konfiguracji” oraz
  „Strefa zagrożenia” z przyciskiem „Usuń mostek”.

Zmiana połączenia: **zmiana adresu lub portu serwera usuwa zapisane hasło i
klucz** („Zmienił się adres serwera, więc zapisane hasło i klucz zostaną
usunięte. Ustawisz je ponownie.”). To zabezpieczenie przed wysłaniem sekretu do
obcego serwera. Zapis oparty na starej kopii konfiguracji (ktoś zmienił mostek
w międzyczasie) jest odrzucany z komunikatem „Ktoś zmienił ten mostek w
międzyczasie” (`bus.bridge_changed`); strona odświeża się.

## Trasy

Okno „Dodaj trasę do <nazwa>” (w kreatorze: „Nowa trasa”) ma pola:

| Pole | Dla kierunku | Wartości |
| --- | --- | --- |
| „Kierunek” | wszystkie | „Na zewnątrz”, „Z zewnątrz”, „W obie strony” |
| „Topik” | wszystkie | topik tej instancji |
| „Miejsce w drugim systemie” | na zewnątrz | nazwa tematu MQTT, np. `szpital/wyniki`; bez `+`, `#` i bez `$` na początku |
| „Filtry tematów” | z zewnątrz | jeden w linii, 1-32; wolno `+` i `#`; `$share/` jest odrzucane |
| „Potwierdzanie dostarczenia” | na zewnątrz | „Bez potwierdzania”, „Co najmniej raz”, „Dokładnie raz” |
| „Wiadomości zapamiętywane przez serwer” | na zewnątrz | „Nie zapamiętuj”, „Zawsze zapamiętuj”, „Według nagłówka wiadomości” |
| „Potwierdzanie zapisu” | z zewnątrz | „Bez potwierdzania”, „Po zapisie w topiku” |
| „Wiadomości zapamiętane na serwerze” | z zewnątrz | „Przyjmuj”, „Pomijaj” |
| „Nagłówki wiadomości” | wszystkie | „Wszystkie”, „Tylko wskazane” (pole „Nazwy nagłówków”, jedna w linii), „Żadne” |
| „Gdy topik odrzuci wiadomość” | z zewnątrz | „Odłóż do Nieprzetworzonych” (domyślnie), „Porzuć” |

W „Zaawansowane ustawienia trasy”: „Typ treści” („Taki jak w topiku” albo
„Stały” z polem „Stały typ treści”), „Największa liczba przejść” (1-32,
domyślnie 3) i „Zezwól na echo”.

### Trasa „na zewnątrz”

- **Miejsce.** Wiadomość jest publikowana na wskazany temat MQTT.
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
- Nagłówki proweniencji `tf.*` (kto, organizacja, pochodzenie) nie wychodzą na
  zewnątrz. Mostek dopisuje własne: `tf-msg-id`, `tf-bridge-origin`, `tf-hops`.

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

### Od czego startuje trasa „na zewnątrz”

Nowa trasa **nie** wysyła historii topiku. Kreator mówi to wprost: „Wiadomości z
tego topiku zaczną wychodzić na zewnątrz od najnowszych, a nie od początku
topiku.” Dokładnie:

- Odbiorca trasy (grupa) zaczyna od pierwszej wiadomości zapisanej od chwili
  dodania trasy minus 5 s zapasu na rozbieżność zegarów. Wiadomości
  opublikowane po dodaniu trasy są wysłane także wtedy, gdy mostek jest
  wstrzymany albo jego klucz wyłączony.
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

Pola „Nagłówki wiadomości” i „Typ treści” to całe mapowanie dostępne w
interfejsie. Silnik zna też wyrażenia CEL dla klucza, miejsca docelowego i
dodatkowych nagłówków, ale interfejs nie ma dla nich pól; edycja trasy w GUI
zachowuje je, jeśli już istnieją w konfiguracji. Przekształcanie treści jest
poza mostkiem (rozdział „Ograniczenia”).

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

**Co zbadano.** Zero strat i zero naruszeń kolejności w testach chaosu
(restarty brokera, `kill -9`, utrata pakietów, opóźnienia, zamrożony broker);
duplikaty były obecne i oczekiwane. Liczby są w rozdziale „Wydajność i
gwarancje (pomiary)”.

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
| `dlq.bridge_external` | miejsce trasy po drugiej stronie (filtry MQTT trasy „z zewnątrz” połączone przecinkiem albo temat trasy „na zewnątrz”; do 120 znaków; brak, gdy puste) |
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
historię). **Audytu pojedynczych wiadomości nie ma**: ślad wiadomości to
nagłówki (`tf-msg-id`, `ext.src_id`, `tf.actor_kind`, `tf.origin`) i log segmentu.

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
  tego cofnąć.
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

Limity trasy (pole puste = wartość domyślna; wartość spoza zakresu jest
**przycinana** do zakresu, nie odrzucana; wymagana liczba całkowita):

| Ustawienie (klucz) | Domyślnie | Zakres |
| --- | --- | --- |
| „Limit wiadomości w drodze” (`max_inflight_msgs`, partia) | **1000** | 1-10000 |
| „Bajty w drodze” (`max_inflight_bytes`, w bajtach) | 8 MiB | 1-64 MiB |
| „Największa wiadomość (bajty)” (`max_msg_bytes`) | 8 MiB | 1 bajt - 64 MiB |

Co to oznacza:

- „Wiadomości w drodze” to okno potwierdzeń: ile wiadomości QoS 1 i 2 czeka
  jednocześnie na potwierdzenie. W MQTT 5 jest zmniejszane do „Receive Maximum”
  zgłoszonego przez serwer.
- „Limit wiadomości w drodze” to największa partia wiadomości czytana z topiku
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
| Filtrów tematów w trasie „z zewnątrz” | 32 |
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
  nie dostaje sekretu i nie uruchomi pompy. Zmiana adresu serwera usuwa
  zapisane sekrety (rozdział „Strona mostka”).
- **TLS**: biblioteka rustls z dostawcą `ring`, minimum TLS 1.2. Bez odcisku
  serwer jest weryfikowany (łańcuch i nazwa) względem podanego CA, a bez niego
  względem urzędów systemu. Z odciskiem i bez CA mostek sprawdza wyłącznie klucz
  publiczny serwera - łańcuch i nazwa nie są wtedy sprawdzane. Z odciskiem i CA
  sprawdzane jest jedno i drugie. Mostek nie wysyła SNI (łączy się po adresie IP
  po sprawdzeniu adresów); weryfikacja używa skonfigurowanej nazwy. Serwer,
  który wybiera certyfikat po SNI, odpowie certyfikatem domyślnym; jeśli nie
  pasuje do nazwy, test pokaże „Certyfikaty są nieprawidłowe.” (bez podpowiedzi
  o SNI). Podpowiedź o SNI pojawia się tylko, gdy serwer zerwie samo
  uzgadnianie TLS.
- **Dane opuszczają system.** Trasa „na zewnątrz” wysyła treść wiadomości do
  zewnętrznego serwera; po stronie administratora jest podstawa prawna tego
  przekazania i zabezpieczenie po drugiej stronie. Użyj reguł ukrywania pól dla
  klucza mostka (maska, hasz, ukrycie) zamiast „widzi wszystko”. Pamiętaj, że
  topik bez żadnych reguł ukrywania pól wysyła mostkowi pełne dane.
- **Nieprzetworzone** zawierają kopię treści wiadomości (z regułami ukrywania
  topiku źródłowego). Traktuj je jak dane źródłowe: retencja, dostęp i
  usuwanie według polityki topiku. Wyjątek: wiadomość z zewnątrz większa niż
  limit trafia do kolejki bez treści.
- **Logi i audyt** nie zawierają treści wiadomości ani sekretów. Teksty błędów
  są budowane ze stałych kodów, nie z tego, co odesłał serwer (serwer mógłby
  zacytować wysłane dane). Błąd wyrażenia mapowania pokazuje wyrażenie i rodzaj
  błędu, ale nie wartości z wiadomości.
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
  lokalnej bazie `tentabus.db` (krok 4). Stary node (zachowanie wersji sprzed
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
- Wykres „Ostatnie 24 godziny” i dziennik czytane są z tego noda (próbki są
  lokalne), a stan z raportów wszystkich nodów.

## Diagnostyka

### Stany

Stan mostka i trasy widać na liście („Stan”) i w sekcji „Stan”. Stan na poziomie
mostka ma pierwszeństwo przed stanem trasy.

| Stan (napis) | Znaczenie i co zrobić |
| --- | --- |
| „Działa” | mostek pracuje |
| „Gotowy” (`idle`) | ten node nie ma nic do zrobienia dla trasy (nie prowadzi jej partycji albo nie jest liderem partycji 0) |
| „Uruchamia się…” | do ok. 20 s po „Włącz”, zanim nody zgłoszą raport |
| „Wstrzymany” (`bridge_disabled`) | mostek wyłączony; „Włącz” |
| „Ponawia połączenie” (`reconnecting`) | brak połączenia z serwerem lub zapis do topiku odrzucony; „Sprawdź połączenie”, sprawdź adres i port |
| „Odmowa logowania” (`access_refused`) | serwer odmawia logowania (3 razy z rzędu; próba co 10 min); „Zmień hasło” albo „Zmień połączenie”. Z kodem `secret_missing` brakuje hasła: „Brakuje sekretu „hasło”, bez którego mostek się nie połączy.” |
| „Klucz mostka wyłączony” (`key_disabled`) | „Włącz klucz” w „Dane i dostęp” |
| „Brak klucza mostka” (`key_missing`) | klucz zniknął albo nie jest kluczem mostka; usuń mostek i utwórz od nowa |
| „Wstrzymany przez administratora” (`paused_by_admin`) | odbiorca trasy wstrzymany w „Odbiorcach”; wznów go |
| „Inne środowisko” (`environment_mismatch`) | kody `bridge_environment_mismatch` („Mostek jest ze środowiska „<…>”, a ten node działa w środowisku „<…>”.”) albo `topic_environment_mismatch` („Topik jest ze środowiska …”) |
| „Błędna konfiguracja” (`config_invalid`) | popraw ustawienia; także „Klucz mostka nie ma prawa do topiku” (`access_denied`) |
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
| „Serwer nie pozwala na to miejsce” | `topic_not_authorized` | ACL brokera odrzuca temat lub filtr |
| „Serwer odrzucił subskrypcję” | `subscribe_refused` | filtr odrzucony |
| „Serwer przyznał słabsze potwierdzanie niż trzeba” | `subscribe_downgraded` | broker obniżył QoS subskrypcji |
| „Wiadomość jest za duża dla serwera” | `message_too_large` | wiadomość większa niż limit pakietu (MQTT 3.1.1 nie pozwala jej pominąć: trasa stoi, dopóki nie usuniesz jej na serwerze) |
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
| „Ten adres jest niedozwolony”, „Nie znaleziono adresu” | `address_not_allowed`, `address_unresolved` | reguły adresów, DNS |
| „Sterownik tego rodzaju mostka jest niedostępny” | `driver_unavailable` | node bez sterownika |

Nieznany kod jest pokazywany jako „Błąd połączenia”.

### Test połączenia

Kody wyniku kroków: `ok`, `config_invalid` („Ustawienia są błędne.”, z
rozróżnieniem „Ustawienia certyfikatów są błędne.”, „Ustawienia połączenia są
błędne.” i „Ustawienia przenoszenia danych są błędne.”), `driver_unavailable`, `address_unresolved` („Nie znaleziono
adresu serwera.”), `address_not_allowed`, `tls_invalid` („Certyfikaty są
nieprawidłowe.”), `auth_refused` („Serwer odmówił logowania.”),
`connect_failed` („Nie udało się połączyć.”), `skipped`. Test jest wykonywany z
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
- **Stan „Odmowa logowania” po zmianie serwera.** Komunikat „Brakuje sekretu
  „hasło”, bez którego mostek się nie połączy.” Zmiana adresu usunęła sekrety -
  ustaw je ponownie.

## Monitorowanie (Zabbix)

Eksport Zabbix (szablon `tentaflow-core/assets/zabbix-template.xml`, grupa szablonów „Templates/Applications”)
ma 14 metryk mostków. To agregaty na instancję busa z etykietą `bus_instance`, bez
etykiet mostka ani trasy (bez LLD per mostek).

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

Wskaźniki chwilowe:

- `tentaflow_bus_bridge_out_lag_max` - największa liczba rekordów, które trasa
  „na zewnątrz” ma jeszcze do wysłania (ta sama liczba co zaległość na ekranie mostka).
- `tentaflow_bus_bridge_out_lag_seconds_max` - wiek w sekundach najstarszego
  rekordu, który mostek trzyma i jeszcze go nie dostarczył (liczony od znacznika
  czasu rekordu).
- `tentaflow_bus_bridge_in_inflight_bytes` - bajty trzymane przez trasy
  „z zewnątrz” między odczytem z serwera a zapisem do busa.

Wszystkie wartości są lokalne dla noda: opisują trasy, które ten node obsługuje.
Node, który nie prowadzi partycji trasy, nie zwiększa jej liczników. Obraz całej
siatki to suma po nodach, którą Zabbix liczy per host.

Wyzwalacz w szablonie: „TentaBus bridge not running for more than 5 minutes”
(priorytet wysoki), wyrażenie `min(/TentaFlow Node/tentaflow_bus_bridges_failing,5m)>0`.
Przy więcej niż jednej instancji busa na nodzie pozycje szablonu nie rozróżniają
instancji (tak jak pozostałe metryki busa). Szczegóły pojedynczego mostka są
w interfejsie (sekcja „Stan”), a zdarzenia w „Dzienniku” i audycie.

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
| Na zewnątrz, QoS 0 (okno 1000, partia 10 000) | ≥ 80 000 wiad./s | **61 410, bramka nie przeszła** |
| Z zewnątrz, QoS 1 | ≥ 20 000 wiad./s | 50 067 |
| 1 mln wiadomości, 3 restarty brokera i 1 `kill -9` | zero strat | zero strat w obu kierunkach, 151,5 s, duplikaty obecne |
| Pamięć na trasę | ≤ 64 MiB | 5 MiB |
| Soak 900 s, 5000 wiad./s | wzrost ≤ 8 MiB | wzrost 4 MiB, bez strat |
| Utrata noda-lidera | wznowienie ≤ 15 s | ok. 3,0 s, bez strat (test w jednym procesie, bez opóźnień sieci mesh) |

Uwagi:

- Bramka QoS 0 (80 000) nie przeszła na rig26, a na Macu ta sama konfiguracja
  daje ok. 268 tys. wiad./s. Mosquitto jest jednowątkowy i przy 61 tys. wiad./s
  zużywa ok. 77 % rdzenia. Bramki nie osłabiono.
- Wpływ okna (QoS 1, rig26, Mosquitto z Nagle): okno/partia 100/100: 2 565 wiad./s;
  1000/1000: 18 464; 1000/10 000: 26 320.
- Soak 60-minutowy wykonany przed zmianą limitu pamięci offsetów grup z 8 do
  1 MiB zakończył się wzrostem ok. 20 MiB przy granicy 8 MiB (ograniczony wzrost
  w silniku, nie przeciek mostka). Limit 1 MiB jest w kodzie (dla nowych
  katalogów busa); ponowny pomiar po zmianie nie jest w wynikach.
- Utrata lidera i przekazanie prowadzenia były mierzone w jednoprocesowym
  środowisku z trzema nodami; prawdziwa sieć doda opóźnienia. Prawdziwa elekcja
  i wielu nadzorców w teście 3-nodowym nie zostały sprawdzone.
- Nie uruchomiono: AMQP i Kafka (nie istnieją), chaos na EMQX, bramek na
  Windows.

## Ograniczenia

- **Brak natywnego nasłuchu MQTT**: TentaBus nie jest brokerem MQTT i nie
  przyjmuje połączeń klientów MQTT; potrzebny jest zewnętrzny broker.
- **Brak audytu pojedynczej wiadomości**: patrz „Dziennik i audyt”.
- **Brak przekształcania treści**: mostek nie zmienia formatu ani nie filtruje po
  treści. Użyj przepływu `bus_consume`, `bus_transform`, `bus_publish` na topiku
  pośrednim.
- **MQTT**: nie ma klucza wiadomości, ostatniej woli, subskrypcji współdzielonych
  ani aliasów tematów; QoS 2 tylko dla tras „na zewnątrz”; w MQTT 3.1.1 brak
  nagłówków (a więc `tf-msg-id`, typu treści i ochrony przed pętlą po
  nagłówkach); uwierzytelnianie rozszerzone MQTT 5 nie jest obsługiwane;
  klucze klienta zaszyfrowane hasłem są odrzucane; połączenia IPv6 z TLS są
  pomijane; brak SNI (rozdział „Bezpieczeństwo i RODO”).
- **GUI**: brak pól dla wyrażeń CEL mapowania, dla „pełnych danych” i dla
  przesuwania miejsca czytania.
- **Wykres 24 h** pokazuje tylko ten node.
- **Liczniki** wiadomości restartują się z procesem.
- **Sesja po usunięciu trasy** bywa zostawiona na serwerze (rozdział „Wstrzymanie,
  wyłączenie klucza i usunięcie”).
- **Zatrzymanie zablokowanego zapisu**: pompa, która utknęła w synchronicznym
  zapisie do topiku, może przeżyć krótko limit zamknięcia; następca trasy czeka
  na jej zakończenie, więc trasy nie nakładają się.

## Planowane: AMQP i Kafka

Mostki **AMQP 0-9-1** (RabbitMQ) i **Kafka** nie są jeszcze zaimplementowane. W
kreatorze są widoczne jako nieaktywne kafelki „wkrótce”. Mają dojść w kolejnych
pakietach (M5-A dla AMQP, M5-K dla Kafki) w tym samym interfejsie i modelu
(mostek, trasy, klucz bez tokenu). Ten dokument zostanie uzupełniony, gdy będą
działać; do tego czasu nie należy zakładać ich zachowania.
