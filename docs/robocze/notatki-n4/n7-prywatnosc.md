# N7. Notatki w Projektach i prywatność odpowiedzi

## Odczyt w Projektach

Zakładka Notatki korzysta z subskrypcji CBOR `ProjectStudioPayload::NotesWatchRequest`. Jednorazowy odczyt `NotesListRequest` używa tej samej kontroli dostępu i zwraca taką samą stronę danych. Serwer przyjmuje identyfikator projektu, tekst filtra i zakres strony. Odpowiedź zawiera liczbę widocznych pozycji oraz do 100 rekordów `ProjectNoteInfo`. Każdy rekord podaje instancję addonu, dokument, tytuł, autora i czas aktualizacji. Kliknięcie prowadzi do panelu głównego tej instancji z identyfikatorem pozycji. Nazwa pakietu nie służy do wybierania panelu.

Strumień zaczyna się od `NotesListResponse`. Po zmianie treści, udostępnienia, przypisania projektu lub replikacji Core powiadamia obserwatorów danej organizacji i instancji addonu. Serwer łączy bliskie zapisy w ciągu 120 ms. Jeśli widoczny wynik się zmienił, komunikat `NotesChanges` przesyła tylko nowe i zmienione wiersze (`changed`), ich docelową kolejność (`order`) oraz liczbę wyników (`total`). Pozycje w `order` wskazują od zera elementy poprzedniej strony z dopisanymi wierszami `changed`. Pominięte elementy znikają, pozostałe zachowują tożsamość w DOM według pary instancji i dokumentu.

Sygnał członkostwa powoduje ponowne sprawdzenie uprawnień. Dodatkowe sprawdzenie co 5 sekund obsługuje daty wygaśnięcia bez ponownego odczytu indeksu przy niezmienionych uprawnieniach.

Po utracie członkostwa serwer kończy subskrypcję. Przeglądarka usuwa dokumenty i sprawdza widoczność zakładki w projekcie. Ukrycie karty przeglądarki, wyjście z projektu, zmiana zakładki lub użytkownika zamyka strumień. Powrót do widocznej karty otwiera nową subskrypcję z tym samym filtrem i numerem strony.

Wymagane są jednocześnie uprawnienie do czytania wiedzy projektu i dostęp do dokumentu. Samo podpięcie nie nadaje żadnej osobie dostępu do treści. Administrator aplikacji, który widzi projekt dzięki uprawnieniu administracyjnemu, nie otrzymuje w ten sposób listy podpiętych notatek. Projekt zarchiwizowany pozostaje czytelny dla uprawnionych osób.

Core zbiera odpowiedzi po stronie serwera. Numeracja przypisów obejmuje wszystkie źródła w danej odpowiedzi. Dokument rozpoznaje się po parze pełnego uchwytu źródła i identyfikatora dokumentu. Uchwyty mają postać `project:<project_id>` i `addon:<addon_id>/<source>`. Dwa dokumenty z różnych źródeł mogą mieć ten sam identyfikator, tytuł i numer fragmentu. Przy niejednoznacznej nazwie Core nie wybiera pierwszego dokumentu z listy.

## Odtwarzanie czatu

Każdy projektowy czat jest własnością jednego użytkownika. Przy otwieraniu Core weryfikuje powiązanie czatu z projektem oraz z użytkownikiem. Dopiero wtedy wiąże identyfikator sesji z zakresem odczytu. Ogólny blok pobierający historię nie uzyska oznaczonych wiadomości projektu przez samo podanie identyfikatora sesji.

Podczas wyszukiwania Core zapamiętuje wszystkie dokumenty addonów użyte jako kontekst. Dotyczy to również wyników odczytanych przez narzędzie, materiału z poprzednich odpowiedzi i dokumentów niewymienionych w końcowych przypisach. Lista odsyłaczy widocznych pod odpowiedzią może więc być krótsza od listy dokumentów potrzebnych do jej odczytu.

Dla wpisów projektu `conversation_messages.payload_kind` ma wartość `project_chat`, a `payload_ref` zawiera zbiór par uchwytu i identyfikatora. Pytanie użytkownika ma pusty zbiór. Uprawnienia są ponownie weryfikowane przed wysłaniem kolejnej dostępnej paczki tekstu, przed zapisem odpowiedzi, przed udostępnieniem przypisów i przy pobieraniu historii lub podglądów. Brak uprawnienia do choćby jednej wymaganej pozycji wyklucza całą odpowiedź wraz z jej przypisami. Uszkodzony opis wymagań również wyklucza wpis. Następne pytanie może użyć tylko tych odpowiedzi, które są nadal dostępne.

Przeglądarka pobiera ponownie pojedynczą wiadomość przed pokazaniem fragmentów źródłowych lub skopiowaniem odpowiedzi. Gdy wiadomość przestaje być dostępna, usuwa ją z bieżącej listy i odświeża podglądy. Po powrocie do karty pobiera bieżącą stronę. Niezmienione wiersze zachowują elementy DOM. Treści już wyświetlonej lub skopiowanej poza aplikację nie da się odebrać wstecz.

Widoczna karta łączy identyfikatory zapisanych odpowiedzi i podglądów asystenta w jedną subskrypcję `ChatAccessWatchRequest` na każde 4096 unikatowych pozycji. Serwer przy otwarciu odczytuje wymagane uprawnienia dla wskazanych wierszy w sesjach użytkownika i projektu. Po zmianie źródła lub uprawnień ponawia zbiorczą kontrolę dokumentów, bez skanowania historii. W czasie bezczynności sprawdza członkostwo oraz uprawnienia do konkretnych źródeł użytych w odpowiedziach, w tym `knowledge.federate`. Jeśli którąś pozycję obsługuje zdalny magazyn, ponawia również kontrolę dostępu do dokumentów. Węzeł nadrzędny może cofnąć dostęp bez zapisu na węźle sesji.

Ramka `ChatVisibility` zawiera wyłącznie identyfikatory spośród zgłoszonych do obserwacji. Brak wiadomości, odmowa dostępu i cudza sesja mają ten sam wynik. Po wycofaniu uprawnienia przeglądarka usuwa objęte nim odpowiedzi i podglądy, zamyka okno przypisów i kontynuuje obserwację pozostałych pozycji. Dotyczy to także odpowiedzi bez widocznego przypisu. Ukrycie karty lub opuszczenie czatu kończy subskrypcję.

## Przepływy i agenci

Migracja 241 dodaje `document_access` do `conversation_messages` i `agent_runs`. Dla rozmów poza Projektami pole opisuje organizację, użytkownika, dokumenty oraz informację, czy wśród danych wejściowych były materiały udostępnione. Przed odtworzeniem odpowiedzi Core sprawdza właściciela i aktualne prawa. Oryginalne pytanie użytkownika oraz wcześniejsze zwykłe odpowiedzi pozostają w historii. Wygenerowane przez przepływ wiadomości w roli użytkownika podlegają tej samej ochronie co treść dokumentów.

Zadanie delegowane po odczycie dokumentów otrzymuje kopię wymagań w pamięci. Tekst takiego polecenia nie trafia do trwałej kolumny `prompt`. Po wyjściu z kolejki agent ponownie sprawdza dostęp do źródeł. Przepływ wywołany pośrednio przez alias modelu dziedziczy te wymagania, zachowując odrębne rozliczenie wykonania.

Lista uruchomień nie zawiera chronionych wyników. Szczegóły uruchomienia, oczekiwanie na zadanie, skrzynka odbiorcza i automatyczna kontynuacja pobierają wynik po sprawdzeniu odbiorcy. Dla wyniku chronionego skrzynka zachowuje identyfikator uruchomienia i pustą treść. Inny użytkownik tego samego agenta nie może skonsumować oczekującej wiadomości. Wyzwalacz reagujący na zakończenie podzadania otrzymuje status i identyfikator bez treści chronionego wyniku.

Po wykryciu prywatnego źródła wykonanie przestaje publikować treści kroków i narzędzi do dziennika zdarzeń. Audyt modelu zachowuje metadane żądania i rozliczenia, lecz pomija chroniony tekst, także w komunikatach błędów. Zmiana dotyczy wykonań z dostępem do prywatnych źródeł.

## Granica magazynu zdalnego

Eksport WASM `on_knowledge_check` sprawdza bieżące metadane i dowody uprawnień pod tożsamością czytelnika. Tożsamość pochodzi z zakresu serwera lub uwierzytelnionego wywołania panelu. Węzeł przechowujący dokument sprawdza przypisanie odbiorcy do węzła sesji, uprawnienia i dostęp do tabel SQL. Sam identyfikator właściciela podany w żądaniu nie wystarcza do odczytu.

Indeksator uruchomiony w tle może odczytywać tylko lokalne treści. Jeżeli dokumenty są na innym węźle, to on prowadzi indeks prywatny, indeks wspólny i rejestr wycofań. Węzeł sesji przesyła identyfikatory źródeł i dokumentów do ponownego sprawdzenia przy otwieraniu zapisanej odpowiedzi i jej podglądu. Magazyn zwraca tylko identyfikatory, których odczyt nadal jest dozwolony. Jeśli nie da się potwierdzić uprawnień, chroniona odpowiedź pozostaje niedostępna.

Wyszukiwanie, graf i pytania z poziomu notatek korzystają z indeksów na węźle nadrzędnym. Obie strony kontrolują uprawnienia. W zapytaniu obejmującym wiele projektów węzeł nadrzędny ogranicza ich zbiór do projektów znanych i dozwolonych po obu stronach. Zmiana trasy, uprawnień lub zamknięcie panelu kończy strumień. Więcej szczegółów zawiera [opis kanału mesh](N4b.md).

W przypadku zdalnego magazynu węzeł sesji sprawdza członkostwo w Projekcie przed pobraniem listy i przed jej przekazaniem przeglądarce. O listę pyta węzeł nadrzędny. Ten weryfikuje tożsamość węzła sesji, uprawnienia użytkownika, podpis podpięcia, dostęp do dokumentu i reguły synchronizacji dla jego wiersza. Jeśli Projekt istnieje tylko na węźle sesji, dowód podpięcia musi pochodzić właśnie z tego węzła. Czytelnik nadal musi mieć prawo do dokumentu rozpoznawane przez magazyn.

Zmiana zdalnego dokumentu może ominąć lokalne powiadomienia o zapisie. Dlatego otwarta zakładka co pięć sekund ponownie pobiera zdalną listę. Przeglądarka otrzymuje tylko zmienione wiersze i kolejność, gdy wynik uległ zmianie. Zamknięcie subskrypcji usuwa poprzednie dane.

Otwarta notatka w panelu SDK obserwuje wybrane pola własnego wiersza przez `watch_item`. Zmiana roli, powiązania projektu lub udziałów uaktualnia pasek metadanych i panel kontekstu. Osobny znacznik obejmuje wyłącznie ręcznie wpisane tagi. Przypisanie tagu obecnego już w tekście zmienia pole w panelu Info, chociaż lista wszystkich tagów notatki pozostaje taka sama. Zmiana treści ani innego wiersza nie wymaga wymiany edytora.

## Regresje

- `notes-project` sprawdza osobno podpięcie, udostępnienie i cofnięcie dostępu, prywatny czat, podgląd, otwarcie przypisu, archiwizację, zmianę tytułu na otwartej karcie oraz utratę członkostwa. Zapisane odpowiedzi z przypisem i bez niego trafiają do testowej bazy bez uruchamiania modelu.
- `notes-mesh` obejmuje zdalną sesję, restart w trakcie zapisu, cofnięcie udostępnienia, listę projektu, ponowne sprawdzenie historii i podglądu, aktualizowanie wyników wyszukiwania i grafu oraz brak trwałej kopii treści na bramce.
- Testy Core obejmują kolizje źródeł, izolację sesji, historię po cofnięciu uprawnienia, zagnieżdżone wywołanie modelu, skrzynkę agenta, kolejkę uruchomień i wyłączenie treści w logach przy zachowaniu pomiarów.
- Testy JS modułu Projekty sprawdzają spóźnioną odpowiedź po odmowie dostępu, rozdzielenie źródeł, ponowną kontrolę przed otwarciem przypisu i utrzymanie niezmienionych elementów listy.
