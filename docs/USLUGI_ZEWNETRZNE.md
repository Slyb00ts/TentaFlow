# Usługi zewnętrzne i blok „Wywołaj usługę”

Przepływ albo proces wywołuje cudzy system REST lub SOAP i dostaje jego odpowiedź.
Administrator dodaje system jeden raz, a autor przepływu tylko wybiera go z listy.
Adresu ani hasła nie ma w przepływie, w jego podglądzie ani w dzienniku.
Audytor widzi ustawienia usług bez haseł i niczego w nich nie zmienia.

## Co robi administrator

„Ustawienia”, zakładka „Usługi zewnętrzne”. Na początku lista jest pusta i przepływy
nie łączą się z niczym.

„Dodaj usługę” zaczyna się od jednego pola: adresu usługi albo jej opisu. Po
„Wczytaj” program sam rozpoznaje, czy to SOAP, czy REST, i wypełnia resztę. Można też
podać plik z opisem albo wybrać „Dodaj bez opisu”. Szczegóły dla SOAP są niżej.

1. **Nazwa i adres.** Poza siecią wewnętrzną adres zaczyna się od `https://`.
   Adres z sieci wewnętrznej wymaga włączenia „To system w sieci wewnętrznej”,
   wtedy wolno też użyć `http://`.
2. **Logowanie:** brak, klucz w nagłówku, użytkownik i hasło, stały token albo
   OAuth2 client credentials. Token OAuth2 jest tylko w pamięci, serwer odświeża go
   przed końcem ważności i raz ponawia wywołanie po odpowiedzi 401.
3. **Własny urząd certyfikatów** („Więcej ustawień”): plik PEM tylko dla tej usługi,
   dodawany do zwykłych urzędów. Certyfikat jest sprawdzany zawsze, wyłącznika nie ma.
   Gdy TentaFlow działa na macOS, certyfikat usługi musi mieć przeznaczenie
   `serverAuth`, bo inaczej system odrzuci go mimo dodanego urzędu.
4. **„Sprawdź połączenie”** mówi, co nie działa: nazwa, sieć, certyfikat czy logowanie.
   Sprawdza to, co jest wpisane na ekranie, także przed zapisem.
5. **Kto może używać:** osoby, grupy i konta usługowe. Bez wpisu usługi używa tylko
   administrator. Prawo jest sprawdzane przy zapisie przepływu, przy publikacji
   procesu i przy każdym uruchomieniu.
6. **Adres opisu OpenAPI** („Więcej ustawień”, niekonieczny): z tego opisu autorzy
   wybierają gotowe wywołania. Opis z tego samego serwera co usługa jest pobierany
   z jej logowaniem, z innego bez logowania.

Hasło po zapisie nie wraca na ekran. Gdy zmieni się serwer w adresie albo sposób
logowania, trzeba je wpisać ponownie. Hasła przechodzą na sparowane węzły tak jak
hasła mostków TentaBus. Każde hasło należy do serwera, dla którego je wpisano: gdy
nowy adres dotrze na inny węzeł przed nowym hasłem, usługa pokazuje tam brak hasła,
a stare nigdzie nie jest wysyłane.

Klucz będący częścią adresu opisu (np. `…?wsdl&token=…`) nie wychodzi w paczce
konfiguracji ani w komunikatach: zostaje po nim `[redacted]`. Na serwerze, który już
ma ten adres z własnym kluczem, wczytanie paczki niczego w nim nie zmienia. Na nowym
trzeba wczytać opis jeszcze raz, z kluczem. Program rozpoznaje takie parametry po
nazwie i po wyglądzie wartości, więc klucza lepiej nie wpisywać do adresu.

### Usługa SOAP

- **Skąd opis.** Adres WSDL, adres samej usługi (program sprawdza też adres
  z dopisanym `?wsdl`), plik WSDL albo ZIP z WSDL i plikami XSD, najwyżej 1,4 MB
  z pliku. Pliki, na które opis wskazuje, program pobiera sam, także zagnieżdżone:
  najwyżej 50 plików i 8 MB razem. Czytany jest WSDL 1.1, SOAP 1.1 i 1.2.
- **Opis za logowaniem.** Gdy serwer odmówi, na tym samym ekranie pojawia się
  logowanie i „Wczytaj jeszcze raz”. Hasło dostaje tylko serwer z podanego adresu.
- **Opis jest zapisany z usługą** i przechodzi z nią na inne węzły oraz do paczki
  konfiguracji. Zmiana u dostawcy niczego sama nie zmienia: nowy opis wczytuje
  administrator przez „Wczytaj inny opis”.
- **Adres wywołań** bierze się z opisu, ale obowiązuje ten z ustawień („Więcej
  ustawień”). Adresu ze znakiem `?` nie da się użyć.
- **Logowanie w wiadomości** (WS-Security UsernameToken): użytkownik i hasło jawnie,
  wtedy tylko przez `https://`, albo skrót hasła z jednorazową wartością i czasem.
  Działają też wszystkie zwykłe sposoby logowania.
- **„Zabezpieczenia wiadomości”:** czas wysłania i ważności (Timestamp) oraz numer
  wiadomości i adresy (WS-Addressing 1.0). Program włącza je sam, gdy żąda ich opis.
  Gdy opis wymaga podpisu albo szyfrowania, ekran o tym mówi: tego program jeszcze
  nie robi.
- Plików z DTD i zewnętrznymi encjami program nie czyta. Opis zbyt duży albo zbyt
  złożony odrzuca przy wczytaniu, a nie w trakcie pracy.

## Co ustawia autor przepływu

- **Wartości.** Przy każdym polu wybiera się pole wiadomości z listy, stały tekst albo
  wpisuje nazwę pola spoza listy. Wzory zostały tylko w listach nazw i wartości.
- **Co zrobić i ścieżka.** Zmienne części ścieżki w nawiasach klamrowych, np.
  `/pacjenci/{id}`; każda ma swoje pole z wartością.
- **Pole, którego może nie być.** Gdy wiadomość nie ma wybranego pola, blok zgłasza błąd
  i o nic nie pyta cudzej usługi. Przy polu, które opis usługi nazywa nieobowiązkowym,
  jest przełącznik „Pomiń, gdy wiadomość go nie ma”: wtedy pole w ogóle nie jest
  wysyłane. W listach nazw i wartości można wpisać, co wysłać zamiast niego:
  `has(payload.oddzial) ? payload.oddzial : 'brak'`.
- **Co wysłać:** nic, całą wiadomość albo wybrane pola. Parametry i nagłówki są
  w „Więcej ustawień”. Nagłówków `Host`, `Authorization`, nagłówków połączenia
  i nagłówka z kluczem usługi wiadomość nie ustawi.
- **Wyjścia:** „całość” z odpowiedzią jako JSON i „błąd” z polami `error`, `message`,
  `status` i `body`. Jeżeli z wyjścia „błąd” nic nie wychodzi, nieudane wywołanie
  kończy przepływ błędem.
- **Limit czasu i ponowienia.** Ponawiane są tylko GET, HEAD i wywołania
  z nagłówkiem `Idempotency-Key`, po braku połączenia i po odpowiedziach 429, 502,
  503 i 504.

Blok działa też w bloku równoległym: jedna wiadomość wywołuje usługę dla każdego
elementu listy i zbiera odpowiedzi.

### Kilka odpowiedzi w jednym dokumencie

Przepływ może pytać kilka usług naraz: z jednego bloku prowadzi się linie do kilku
bloków „Wywołaj usługę”, a z nich do bloku „Połącz”. W polu „Wynik” są dwie
możliwości:

- **„Tekst, jeden pod drugim”** (domyślnie): odpowiedzi idą jedna pod drugą, tak jak
  potrzebuje tego model językowy.
- **„Jeden dokument z polami”:** powstaje jeden JSON, który odczyta inny system, np.
  `{"laboratorium": {...}, "leki": {...}, "opis": "Bez zmian"}`. Dane JSON zostają
  danymi JSON, a tekst staje się tekstem w polu.

Nazwy pól program podpowiada z nazw bloków i można je zmienić. Późniejsza zmiana nazwy
bloku nie zmienia nazwy pola. Pusta albo powtórzona nazwa zatrzymuje zapis przepływu.
Gałąź, która się nie wykonała (np. za blokiem „Warunek”), nie ma w dokumencie pola,
więc kolejne bloki sprawdzają je przez `has(payload.leki)`. Pliku ani obrazu nie da
się włożyć do dokumentu: przebieg kończy się wtedy błędem z nazwą pola. Dokument
przyjmują bloki z wejściem na dane JSON albo na dowolne dane, model językowy nie.

### Gotowe wywołania z OpenAPI

„Wybierz z OpenAPI” pokazuje listę wywołań z opisu usługi: z adresu podanego przez
administratora albo z pliku JSON lub YAML do 1,9 MB. Czytane są OpenAPI 3.x
i Swagger 2.0. Po wyborze blok ma wypełnioną metodę, ścieżkę i pola, a pod nimi opis
z dokumentu. Pole wiadomości o tej samej nazwie jest wpisywane od razu, brakujące pola
wymagane trzeba uzupełnić przed zapisem. Kolejne bloki podpowiadają pola odpowiedzi.

- Dokument nie zmienia adresu ani logowania usługi, nawet gdy podaje inny serwer.
- Wywołania, które wysyłają plik albo XML, są na liście, ale nie da się ich wybrać.
- „Zmień ręcznie” zamienia gotowe wywołanie na zwykłe pola, wartości zostają.

### Czynność usługi SOAP

„Wybierz czynność” pokazuje czynności z ich opisami. Po wyborze blok ma pola tej
czynności, a pola wiadomości o tych samych nazwach są już wybrane.

- Przed wysłaniem wiadomość jest sprawdzana ze wzorem XSD z opisu. Gdy coś nie pasuje,
  wywołanie nie wychodzi, a błąd podaje nazwę pola, nigdy jego wartość.
- Odpowiedź jest zamieniana na JSON o nazwach pól z opisu. Nie jest sprawdzana ze
  wzorem tak ściśle jak pytanie: dodatkowe pole u dostawcy nie zatrzymuje przepływu.
- Błąd usługi (Fault) wychodzi portem „błąd”: `error` ma wartość `soap_fault`,
  a `body` zawiera `code`, `reason` i `detail` od usługi.
- Czynność jest powtarzana tylko z włączonym „Ta czynność tylko odczytuje dane”. Każda
  próba to nowa wiadomość z nową wartością jednorazową, ale o tym samym numerze.
- Wynik może przyjść od razu albo później: program sam podaje usłudze adres zwrotny
  i przyjmuje tylko odpowiedź na swoje pytanie (WS-Addressing `RelatesTo`).

### Wynik, który przychodzi później

- **Blok pyta o wynik:** po pierwszym wywołaniu blok pyta co kilka sekund o ścieżkę
  wyniku, np. `/zadania/{id}`, aż pole stanu będzie miało wartość „koniec” albo
  „niepowodzenie”.
- **Usługa sama odsyła wynik:** blok daje usłudze jednorazowy adres. Wybierz „Adres,
  na który usługa odeśle wynik” przy polu, w którym usługa go oczekuje, albo wpisz
  `callback_url` jako wartość nagłówka.

W przepływie czekanie trwa najdłużej tyle, ile sam przebieg, i kończy się
z restartem serwera. W procesie BPMN krok czeka do ustawionego limitu, najwyżej
30 dni, także po restarcie, i nie zajmuje w tym czasie miejsca innym krokom.

## Adres zwrotny

`POST /v1/callbacks/<token>`, treść JSON, XML albo tekst, najwyżej 1 MB.

- Token ma 256 losowych bitów, działa raz i tylko do końca czekania. W bazie jest
  tylko jego skrót SHA-256. W dzienniku serwera adres ma postać `/v1/callbacks/***`.
- Token zły, zużyty i przeterminowany dostają tę samą odpowiedź 404. Po serii złych
  prób z jednego adresu serwer odpowiada 429.
- Odpowiedzi: `200` przyjęto (`202` bez treści, gdy przyszedł XML), `404` nieznany adres, `413` za duża treść, `429` za
  dużo prób, `503` spróbuj później.
- Adres serwera bierze się z pola „Adres TentaFlow dla tej usługi”, a gdy jest
  puste, z adresu logowania OAuth w „Ustawieniach”. Musi prowadzić do węzła, na
  którym działa przepływ.

## Wysyłanie treści po anonimizacji

Treść z bloku „Ochrona danych” w trybie anonimizacji wychodzi tylko tam, dokąd na to
pozwala zgoda. Usługa zewnętrzna jest takim miejscem obok tematu TentaBus i treningu.

1. Osoba zarządzająca ochroną danych otwiera „Ochronę danych”, zakładkę „Ustawienia”,
   i w części „Anonimizacja przed udostępnieniem” wybiera „Dodaj usługę zewnętrzną”.
   Wskazuje usługę z listy administratora, odbiorcę, cel i ocenę ryzyka. Adres wpisuje
   się sam.
2. Autor przepływu stawia blok „Ochrona danych” przed blokiem „Wywołaj usługę”
   i wybiera ten profil.

- Zgoda dotyczy jednej usługi pod jednym adresem. Inna usługa jej nie ma, a po zmianie
  adresu przestaje działać i na liście widać „Adres się zmienił”. Powrót do dokładnie
  tego samego adresu znów ją włącza.
- Wycofanie zgody działa od razu: zatrzymuje też wywołanie, które czeka na wynik albo
  na ponowienie.
- Przed wysłaniem serwer jeszcze raz sprawdza całe wywołanie. W treści ukrywa to, co
  zostało, a dane osobowe w ścieżce, parametrach albo nagłówkach zatrzymują wysyłkę.
- Brak zgody, nieudany odczyt zasad albo niedostępne sprawdzanie danych zatrzymują
  przepływ z powodem na ekranie. Wyjście „błąd” tego nie przejmuje.
- Każda wysyłka jest w „Zdarzeniach” i w ewidencji ochrony danych pod nazwą
  „Anonimizacja dla usługi zewnętrznej”, a w dzienniku jako
  `external_service.send_anonymized`.
- Odpowiedź usługi ma to samo ograniczenie co wysłana treść. Żeby wysłać ją dalej
  gdzie indziej, postaw za blokiem kolejną „Ochronę danych”.
- Zgoda nie zastępuje prawa do usługi. Nie wymusza też anonimizacji: przepływ bez bloku
  „Ochrona danych” wysyła do usługi zwykłą treść, jeżeli jego użytkownik ma prawo do
  usługi.

## Gdy coś się nie uda

- **Nie wiadomo, czy usługa przyjęła wywołanie** (przerwane POST bez odpowiedzi):
  krok procesu staje i czeka na decyzję człowieka, sam niczego nie powtarza.
- **Usługa odmówiła albo zadanie się nie udało:** krok zgłasza problem. Z włączonym
  „Błąd usługi to też wynik” proces idzie dalej i sam decyduje na bramce.
- **Usługa wyłączona albo bez hasła w trakcie czekania:** krok czeka dalej do limitu,
  więc można to naprawić bez utraty zadania.

## Czego jeszcze nie ma

- Certyfikat klienta (mTLS).
- SOAP: podpis i szyfrowanie wiadomości, załączniki (MTOM), logowanie we własnym
  nagłówku usługi innym niż WS-Security, WSDL 2.0.
