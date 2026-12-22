# W9. Fundament Notatek

Zakres obejmuje serwerową część §2.4 i §2.7 rewizji 27. Zmienia się `bundle_hash` Notatek. Przed prezentacją właściciel musi zatwierdzić nową paczkę.

## Przejścia z §2.7

| Zdarzenie | Zachowanie |
|---|---|
| Lista, rozwiązany wiki-link, aktywacja karty | Lokalna sekwencja wybiera kartę. Jeden `RichEditor` z powłoki obserwuje `__ui.active_tab`. Akcja serwera `note_ctx` na torze `latest` dostarcza kontekst i metadane. Usunięto akcję `open_note`. |
| Nierozwiązany wiki-link | `open_link` wyszukuje cel. Tworzenie z tytułem przechodzi przez tę samą rezerwację co zwykła nowa notatka. |
| Zamknięcie karty | Przed `ListRemove` zapisujemy identyfikator z `__item.id`. Po wybraniu następnej karty `tab_close` usuwa wpis uchwytu tylko w tym panelu. DocStore odpowiada za zapis zmian i zwolnienie uchwytu. |
| Ostatnia karta, graf, wyszukiwanie | `doc_id` przyjmuje null. Po zamknięciu ostatniej karty widoczny jest stan pusty. |
| Reload, szkic, dokument spoza kolekcji | Powłoka odtwarza wiązanie i serwer wypełnia kontekst aktywnej karty. `note_reissue` wydaje uchwyty z uwzględnieniem ACL albo własności szkicu. Każda poprawna paczka obejmuje od 1 do 16 różnych identyfikatorów. Odpowiedzi zawierają `nonce` oraz `handle`, `gone` lub `retry`. |
| Nowa notatka | Przed dodaniem karty sekwencja ustawia `__ui.ws.new_spent` i `__ui.ed_creating`. Brak lub ponowne użycie rezerwacji kieruje do `new_id_refresh`. Po rotacji jeden patch publikuje kolejno `ws.new_id` i `ed.handles.<id>`. Powiadomienie o odświeżeniu ma tłumaczenia PL, EN, DE, FR i ES. |
| Zmiana dostępu i historia | `writable` i `pending_title` pochodzą z kolekcji. `DocHistory` i edytor współdzielą `doc_id`, mapę uchwytów i mapę wersji. Zakładkę historii pokazuje `shown_when` dla `__ui.ed_access = write`. Usunięto `ed.history`. |
| Przypięcie, tagi, przeniesienie, przywrócenie | Serwer pobiera aktualną kartę przez `include_state`. Przypięcie odwraca stan odczytany z bazy po sprawdzeniu właściciela. Kosz korzysta z potwierdzenia `dialog_submit` z operacją `note_trash` i identyfikatorem celu. |

Odpowiedź na akcję UI jest jednym komunikatem albo atomowym `Batch`. Zmiany kolekcji wymagające wielu części rozsyła istniejący mechanizm w tle. Pierwsze otwarcie nadal może przesłać kolekcję w częściach. Sprawdzono kontrakt `persist_shapes` z W1, w tym zamknięte listy wartości i wyłączenie stanu przejściowego edytora.

## Rezerwacje i dane

Migracja 008 dodaje lokalny klucz `note_draft_key` oraz `note_drafts.folder_id`, czyści zajęte identyfikatory i usuwa szkic po wstawieniu notatki. Identyfikator zawiera 128 losowych bitów, czas i 64-bitowy tag HMAC-SHA256 związany z użytkownikiem. Rezerwacja w panelu nie tworzy wiersza szkicu. Zajęcie sprawdza właściciela i liczbę zmienionych wierszy. Otwarcie przedłuża ważność szkicu także przy cofnięciu zegara. Warunkowe wygaszanie usuwa wpisy z map autora bez `collab_revoke`.

Przy tworzeniu sprawdzamy ponownie folder. Gdy pierwsza edycja z drugiej karty wyprzedzi odpowiedź, zapis folderu wymaga niezmienionego stempla wstawienia. Chroni to również ręczne przeniesienie z powrotem do korzenia. KV panelu przechowuje język, bieżącą rezerwację i kolejność usuwania wpisów. Limit mapy to 64 wpisy. Najpierw wypadają odpowiedzi negatywne, potem najstarsze dokumenty spoza otwartych kart.

## Zależności i zakres do W8

- W7 początkowo nie przekazywał listy kart potrzebnej przy ograniczaniu mapy. Obecny `doc-panel.js` przekazuje `__ui.tabs` jako tablicę rekordów `{id, kind}` obok `doc_ids` i `nonce`.
- Do W8 serwer renderuje `ws-ed-meta-ctx` oraz kontekst. Fragmenty sprawdzają zgodność z aktywnym identyfikatorem. Na serwerze pozostają również `folder_dialog`, `tag_dialog`, `note_menu`, przypięcie i mutacje. Nie dodano `#[client]`, `Handler::Client` ani sekcji `[client]`.
- W teście bundli Core brakowało bazy addonu z migracjami i tożsamości użytkownika. Samo zliczanie przyjętych komunikatów dopuszczało pusty identyfikator i komunikaty błędów. W module testowym `bundled_panel_sweep` scenariusz Notatek korzysta z tymczasowego katalogu, `prepare_org_sql_storage`, członkostwa użytkownika w organizacji i połączenia collab. Sprawdza poprawność identyfikatora oraz publikację nowej rezerwacji z odpowiedzi na utworzenie notatki. Używa `note_ctx` i przekazuje `__ui.active_tab` przy przywracaniu. Kod produkcyjny Core pozostał bez zmian. Zależności kryptograficzne pochodzą z workspace.

## Weryfikacja

- `check -p tentaflow-addon-notes -j 6` przeszedł bez ostrzeżeń addonu. W zestawie `test -p tentaflow-addon-notes -j 6 --lib` przeszło 176 testów. Obejmują rezerwacje i HMAC, izolację użytkowników, klasyfikację tabel, migracje, wygaszanie, wyścig pierwszego zapisu z przeniesieniem, limit mapy i walidację powłoki.
- `test -p tentaflow-core -j 6 --lib bundled_panels_pass_the_routing_checks -- --ignored --nocapture` przeszedł. Core przyjął 34 z 34 komunikatów Notatek z rzeczywistą rezerwacją i jej rotacją. Scenariusz wykonuje otwarcie, tworzenie z tytułem, pobranie kontekstu, wyszukiwanie, graf, kosz, przywrócenie i ponowne otwarcie panelu z notatką i grafem. Osobny scenariusz sdk-showcase zgłosił odmowę niezatwierdzonej akcji `copy`.
- Dodatkowa próba SQLite na pliku z danymi sprzed migracji 008 potwierdziła zachowanie wolnego szkicu, usunięcie zajętego, działanie triggera po ponownym otwarciu bazy i poprawny `integrity_check`.
- Na dwóch połączeniach SQLite sprawdzono zapytania z `drafts.rs` przy obu kolejnościach zajęcia szkicu, zachowanie pierwszego klucza, konflikt właściciela, dotknięcie między odczytem i usunięciem kandydata do wygaśnięcia oraz trwałość folderu i klucza po ponownym otwarciu.
- `python3 scripts/check-cargo-workspace.py` z Pythonem 3.12 przeszedł dla 72 pakietów.
- Test `every_editor_switch_starts_with_the_flush` dotyczył dawnej ścieżki zapisu z debounce. N4 usunął go razem z tą ścieżką (plan N4, wiersze 1489-1494). Zwalnianie dokumentu z oczekującym zapisem jest częścią DocStore w W7.
- Zakres weryfikacji nie obejmuje wizualnego porównania n01-n10 w przeglądarce ani pomiarów czasu klatki z W10.

## Po przeglądzie

1. Oba przyciski „Utwórz” obserwują `__ui.ed_creating` i liczbę dostępnych notatek o danym tytule poza koszem. Wiersz linku sprawdza najpierw, czy cel nadal jest nierozwiązany. Po utworzeniu celu serwer zamyka też komunikat w pasku statusu.
2. Oba paski kart kontekstu mają wspólną treść. Linki, metadane i tagi do odczytu są dostępne także podczas otwierania i przy braku uchwytu. Historia, edycja tagów, zmiana folderu i decyzje o łączeniu wymagają `__ui.ed_access = write`. Gdy aktywna była historia, przy utracie zapisu panel pokazuje linki.
3. Przy błędzie przygotowania `note_reissue` wysyła tylko wpisy `retry` z identyfikatorem dokumentu i otrzymanym `nonce`. Pozostałe wpisy `ed.handles` zostają bez zmian.
4. Wymagany zapis rekordu panelu poprzedza pierwsze otwarcie pokoju w obu ścieżkach. Po otwarciu nowego dokumentu uchwyt trafia do paczki przed ponownym sprawdzeniem folderu. Dodatkowy zapis kolejności usuwania negatywnych odpowiedzi może się nie udać bez utraty wydanych uchwytów.
5. Usunięto martwą akcję `trash_note`. W teście bundli Core scenariusz kosza używa tej samej operacji `dialog_submit` co okno potwierdzenia.

Po poprawkach `check` addonu zakończył się pomyślnie. Ponownie przeszło wszystkie 176 testów biblioteki. Test `bundled_panels_pass_the_routing_checks` przeszedł z nowym scenariuszem kosza. Core przyjął wszystkie 34 komunikaty Notatek.

Dodatkowa próba w Node na mechanizmie wiązań W7 potwierdziła widoczność obu przycisków „Utwórz” dla celu w koszu, ich ukrycie podczas tworzenia i po rozwiązaniu linku oraz przełączanie historii na linki przy zmianach dostępu `null → write → read → null`. Próba sprawdzała wyrażenia wiązań bez uruchamiania przeglądarki.

## Część klienta

Notes deklaruje w manifeście moduł z limitem 16 MiB. Powłoka nadal wybiera kartę lokalnie i wiąże edytor z dokumentem. Metadane w `ws-ed-meta-ctx` i formularz w `ws-dialog` należą do klienta. Serwer publikuje stałą część prawego panelu `ws-ctx` i dane kolekcji. Klient wypełnia `ws-ctx-body` po potwierdzeniu aktywnej notatki. Właściciel otwiera udostępnianie z wiersza metadanych. Okno udostępniania w powłoce deklaruje `share_open`, więc walidacja K11 tego wiersza nie zależy od wyniku odczytu powiązań.

| Zdarzenie klienta | Wywołanie serwera | Tor | Sprawdzenie przed oddaniem zapamiętanego wyniku |
|---|---|---|---|
| `show_ctx` | `note_ctx` | latest | Odczyt. Własny szkic, dostępna notatka lub własna notatka w koszu. |
| `search_words` | `fts_search` | latest | `SearchBox.Commit` po 250 ms, Enter lub wyczyszczeniu. Utrata fokusu nie powtarza wyszukiwania. Klient zapisuje wyniki tylko dla bieżącego zapytania z filtrem dostępu. |
| `folder_dialog`, `tag_dialog`, `note_menu` | brak | serial w module | Formularz powstaje z lokalnych danych. |
| `submit` | `dialog_submit` | serial | Własny folder i cel, przy korzeniu tożsamość. Dla tagów poprawność argumentów i zakres własnych notatek użytkownika. |
| `edit_tags`, `commit_tags` | `save_tag` | serial | Prawo zapisu do żywej notatki. Każde wywołanie dodaje lub usuwa jeden tag, zachowując równoległe zmiany innych pól. |
| `pin` | `set_pinned` | serial | Własna żywa notatka. Zapis sprawdza też stan przypięcia widoczny przy kliknięciu. |
| `move_to`, `submit` | `move_note` | serial | Własna żywa notatka i własny folder docelowy lub korzeń. |
| `submit`, `restore`, `purge` | `trash_note`, `restore_note`, `purge_note` | serial | Właściciel również po zmianie stanu kosza. Po trwałym usunięciu brak dostępnego celu odmawia powtórki. |
| `empty` | `empty_trash` | serial | Bieżąca tożsamość, zadanie dotyczy tylko jej kosza. |

Każdy eksport i każda autoryzacja powtórki zaczynają od `ServerCx`, sprawdzenia panelu i epoki oraz odczytu użytkownika i grup. Mutacje mają `mutates` i własną kontrolę `replay`. Operacje zbiorcze startują z `ServerCall`, kończy je dotychczasowe `JOB_DONE`. Usunięto zastąpione akcje. Tworzenie, rezerwacje i odtwarzanie uchwytów, zamykanie kart, otwieranie linków, backend palety oraz wyszukiwanie semantyczne zachowują dotychczasową ścieżkę.

`include_state` przechwytuje cel edycji przy zdarzeniu. Nawigacja czyta aktywną kartę po lokalnej zmianie, bo migawka sekwencji zawiera poprzednią kartę. Klient sprawdza identyfikator ponownie po odpowiedzi. Widoczność obu fragmentów zależy od tego identyfikatora. Zdarzenie `Loaded` na korzeniu odtwarza kontekst przy przeładowaniu, a obserwacja `ed.refresh` odświeża go po zmianach dotyczących tej samej karty. Wyniki FTS, pola formularza i identyfikator otwarcia dialogu pozostają poza `persist_shapes`.

Instancja pamięta ostatnią czynność oraz zgłoszenie otwartego formularza. Rozróżnia nazwę funkcji, bajty argumentów i losowy identyfikator otwarcia. Po utracie odpowiedzi lub wygaśnięciu kolejki użytkownik może powtórzyć tę samą czynność przez `RetryOf`. Po `CallInProgress` klient nadal sprawdza pierwotny klucz. Inna edycja unieważnia poprzednią próbę, a otwarcie nowego formularza pozwala utworzyć drugi folder o tej samej nazwie. Równoległe handlery nie przywracają starego klucza po spóźnionej odpowiedzi. Po błędzie bez możliwości ponowienia klient ostrzega raz. Kolejne świadome kliknięcie dostaje nowy klucz. Drugie kliknięcie czekające już w kolejce podczas błędu nie rozpoczyna nowego zapisu. Po utracie instancji trzeba sprawdzić dane.

Po przeglądzie poprawiono też zachowanie panelu kontekstu i wyszukiwania. Gdy nie ma karty, prawy panel prosi o otwarcie notatki. Przy otwartej karcie bez kontekstu informuje o niedostępności szczegółów. Trwałe usunięcie czyści powiązania i metadane. Brak dostępu lub usunięcie notatki z odtwarzanej karty nie powoduje alarmu z `note_ctx`. Nieudane odświeżenie tej samej notatki zachowuje wiersz, a odmowa renderowania nie przerywa obserwacji `ed.refresh`. Poprzednie trafienia FTS zostają do odpowiedzi lub wyczyszczenia zapytania. Bez modułu nadal działają otwieranie, tworzenie i edycja dokumentów. Teksty są w pięciu językach.

### Zmiany poza Notatkami

- Makro emituje sekcje deskryptorów tylko dla wasm32. Natywny linker macOS odrzucał nazwę sekcji WASM.
- Host przeglądarki obsługuje klienta `Loaded` na korzeniu powłoki po inicjalizacji, przed kolejką kliknięć i bez gestu użytkownika. Pokazuje również błędy przekazania zdarzenia, nieudanych odcinków i zakończenia epoki w trakcie zapisu.
- Build zapisuje instrumentowany moduł poza paczką do sprawdzenia w `scripts/check-wasm-size.sh`. Test paneli wywołuje eksporty z prawdziwego pakietu i sprawdza odpowiedzi, powtórkę przypięcia przy zmianie użytkownika i ponowne otwarcie bez dopuszczenia klienta.
- Po zmianie powłoki slot klienta przyjmuje początkową widoczność nowej powłoki. Przywracanie kontekstu podczas nawigacji nie zużywa komunikatu K9. Pierwsze jawne użycie niedostępnej funkcji pokazuje ostrzeżenie w każdej nowej powłoce. Wyjście z panelu i sama nawigacja nie wywołują ostrzeżenia o pominiętym kliknięciu. Przepełnienie kolejki zgłaszane jest raz.
- `ClientCx::segment_id` pozwala rozpoznać zdarzenia obsłużone przed wyświetleniem ostrzeżenia. Menu drzewa przekazuje w danych zdarzenia `node_label` z wybranego wiersza. Dzięki temu nazwa pochodzi z drzewa także poza limitem 2000 elementów kolekcji. Próba dekodowania całego drzewa w celu znalezienia jednej nazwy wyczerpała paliwo przy 2001 wierszach.
- Test paneli wywołuje tę samą walidację własności slotu, deklaracji i drzewa K11 co przeglądarka, z deklaracjami samej powłoki. Core używa walidatora jako zależności testowej. Budżet kodeka po pomiarze wynosi 1600/440 KiB. Filtr CI obejmuje też addony, SDK, specyfikację, build Core i skrypt rozmiarów.
- Bez zmian `ADDON_WIRE_REV`, `SCHEMA_VERSION` i numerów pól protokołu.

### Weryfikacja klienta

- Testy i kompilacje Rust uruchomiono kolejno przez kolejkę z `-j 4`. Przeszło 177 testów biblioteki Notes i oba testy biblioteki walidatora K11. Test `bundled_panels_pass_the_routing_checks` uruchomiono jawnie z `--ignored --nocapture`. Core przyjął 35 z 35 komunikatów Notatek. Fragment `note_ctx` przeszedł walidację K11. W oddzielnym scenariuszu `sdk-showcase` pozostała znana odmowa `local_action_not_approved:copy`.
- W końcowym przebiegu Core przeszło 13 testów, w tym ponownie test paneli oraz 12 testów wybranych przez `server_rpc_`, `addon::server_call::`, `client_handlers_follow_the_recipient_shell` i `a_job_starts_only_from_a_live_panel_call_of_its_user`.
- Node z `--import ./js/_test-register.js` zaliczył 143 testy `js/modules/addon-app.test.js` oraz 201 testów `js/sdk-runtime/*.test.js` bez pominięć. Przy równoległym uruchomieniu podczas kompilacji test filtrowania 10 000 elementów przekroczył 30 ms. Cały zestaw przeszedł zarówno z `--test-concurrency=1`, jak i ponownie z domyślną równoległością, bez zmiany progu. Test regresji ponowień uruchamia zbudowany moduł Notes, sprawdza klucze wywołań, podwójne kliknięcie, ponowienie po utracie wyniku, `CallInProgress` i sekwencję przypnij, odepnij, przypnij. `scripts/check-cargo-workspace.py` z Pythonem 3.12 potwierdził 74 pakiety.
- Dodatkowa próba Node poza repozytorium użyła instrumentowanego modułu Notes, `client-host.js`, loadera, walidatora, kodeka i `StateStore`. Minimalną powłokę i odpowiedzi CBOR przygotowano na potrzeby próby, a transport pozwalał sterować kolejnością i błędami. Przeszły zmiana karty przed odpowiedzią, nieudany odczyt, odrzucony fragment i kolejne odświeżenie przez `ed.refresh`, cichy brak notatki oraz zachowanie trafień FTS. Sprawdzono ponowienia formularza, drugie utworzenie o tej samej nazwie, przenoszenie, tagi, kosz, 70 niepewnych wyników z rzędu i kliknięcie oczekujące przed ostrzeżeniem. Sprawdzono też nazwę folderu 2001 w menu drzewa i komunikat po nawigacji w dwóch kolejnych powłokach bez dopuszczenia klienta.
- Moduł ma 566 300 B przed instrumentacją, 757 662 B po niej i 165 703 B po `gzip -c`. Skrypt `scripts/check-wasm-size.sh` zakończył się kodem 0. Wyniki w KiB przed i po kompresji wynoszą 739/161 dla Notes przy limicie 768/256, 778/239 dla walidatora przy 816/250 i 1541/421 dla kodeka przy 1600/440.
- Kompilacja `build -p tentaflow --profile release-fast -j 4` powiodła się. W Playwright z Chromium przeszło 6 z 6 scenariuszy na dwóch tymczasowych węzłach z osobnymi katalogami danych i bazami oraz wyłączonym mesh. Oba scenariusze z `tests/e2e/notes-wikilinks-fts.spec.js` uruchomiono z kopii dostosowanej do izolacji węzła. Objęły powiązania w obu kierunkach, udostępnianie, niedostępne cele, zmianę tytułu, tworzenie z linku, kosz, podświetlanie i filtrowanie FTS dla dwóch kont.
- Cztery dodatkowe scenariusze poza repozytorium objęły trwałe usunięcie, odtworzenie karty po usunięciu, zamknięcie ostatniej karty, opróżnienie kosza z kontrolą bazy, zmianę nazwy i usuwanie tagu przez zadania. Po zerwaniu WebSocket w otwartym formularzu metadane wróciły wraz z przypięciem, a pusty formularz pozostał zamknięty. Udało się utworzyć folder, zmienić jego nazwę i ponownie użyć poprzedniej nazwy. Przy wymuszonej odmowie kompilacji modułu Notes można było utworzyć notatkę i zapisać jej tytuł. Nawigacja pokazała właściwy stan panelu, a próba utworzenia folderu wyświetliła ostrzeżenie. Procesy testowych węzłów zakończono.

### Otwarte kwestie

- Przed nadaniem uprawnień i włączeniem instancji przez helper E2E serwer zgłaszał `unavailable for service start`. Lokalny certyfikat testowy uniemożliwił rejestrację Service Workera. Nie badano osobno startu usługi w tle ani trybu offline.
- W drzewie z 2001 folderami sprawdzono nazwę ostatniego folderu w formularzu zmiany nazwy. Nie sprawdzono przy tej liczbie folderów listy celów przenoszenia, która nadal wymaga odczytu całego drzewa. Ponowienia po utracie odpowiedzi sprawdzono w Node. W przeglądarce zerwano połączenie przed wysłaniem formularza. Nie uruchamiano całego workspace ani testów TentaBus.
