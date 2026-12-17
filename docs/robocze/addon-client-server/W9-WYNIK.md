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
