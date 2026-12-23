# Jak sprawdzić, czy ewidencja objęła każde zadanie ML

Załącznik techniczny do [planu](plan.md), C.2.1 i C.2.2. Punkty wejścia w rewizji `6243039e6`, odczytane z kodu. Poniżej są **próby do wykonania podczas wdrożenia**. Tabela nie poświadcza wykonania tych prób na instalacji klienta. Co pokazano na węźle testowym, podają [wyniki prób](wyniki-prob.md).

W kodzie są dwa różne podziały. [FlowOrigin](../../tentaflow-core/src/flow_engine/dispatcher.rs#L247) mówi, **skąd przyszło zlecenie**. [ServiceSurface](../../tentaflow-core/src/services/catalog/mod.rs#L23) mówi, **co wykonuje usługa**. Na przykład w jednym pytaniu z czatu mogą uczestniczyć modele tworzące reprezentacje tekstu, porządkujące trafienia i generujące odpowiedź. Trening ma jeszcze inną drogę. Rejestrowanie wyłącznie żądań czatu lub wyłącznie zdarzeń przepływu pominęłoby część pracy.

## 1. Kto i skąd zlecił pracę

Każdy wiersz wymaga dowodu tożsamości inicjatora i organizacji. Przy wywołaniu zagnieżdżonym zachowujemy konto oraz wskazujemy osobno bezpośredniego wykonawcę. ID sesji klienta nie może łączyć rozmów różnych użytkowników.

**Wykonawca w ewidencji.** Od migracji 248 głównej bazy każda nowa próba zapisuje, kto wywołał model: użytkownik, klucz API, dodatek albo składnik systemu. Zapis niczego nie autoryzuje i nie zastępuje konta inicjującego. Własne kontrole TentaFlow, czyli ochrona wejścia i kontrola odpowiedzi, mają jako wykonawcę system, także wtedy, gdy chronią wywołanie dodatku. Prób sprzed migracji nie uzupełniono. Karta pokazuje przy nich „Nie zapisano przy tej próbie”, a kolumny `performer_kind`, `performer_id` i `performer_name` w CSV są puste. Tak samo wygląda próba zapisana przed aktualizacją, która dotarła z innego węzła dopiero po niej. Nie wolno odtwarzać wykonawcy z konta inicjującego ani z nazwy źródła.

| Źródło w kodzie | Próba reprezentatywna | Szczególny warunek odbioru |
| --- | --- | --- |
| [Chat](../../tentaflow-core/src/dispatch/stream_handlers.rs#L143) | Z konta w dwóch organizacjach wybrać drugą. W tej samej rozmowie zapytać tekstem i głosem, raz przez przepływ i raz bezpośrednio. | Jedna wybrana organizacja w obu widokach, jedna rozmowa, dwa pytania. Żadna iteracja agenta nie dodaje pytania. |
| [Dashboard](../../tentaflow-core/src/dispatch/text_rules.rs#L501) | Uruchomić transkrypcję z narzędzia panelu oraz [tłumaczenie](../../tentaflow-core/src/api/dashboard/handlers_translate.rs#L250). | Rzeczywista operacja i oryginalne konto także przy podglądzie lub testowaniu. |
| [Project](../../tentaflow-core/src/dispatch/stream_handlers.rs#L2179) | Dodać dokument, utworzyć [wektory](../../tentaflow-core/src/project_studio/ingest.rs#L791), [streszczenie](../../tentaflow-core/src/project_studio/summary.rs#L132), [graf](../../tentaflow-core/src/project_studio/tentagraf.rs#L134) i odpowiedź z cytatami. | Konkretna rewizja każdego dokumentu. Fragmenty przypisane do prób, w których zostały faktycznie użyte. |
| [CodeStudio](../../tentaflow-core/src/dispatch/stream_handlers.rs#L3246) | Użyć asystenta i zewnętrznego wykonawcy. Zmienić model przy ponowieniu. | Powiązanie [lokalnego przebiegu](../../tentaflow-core/src/code_studio/workspace_db.rs#L395) z każdą rzeczywistą próbą. CLI bez kontrolowanej drogi modelowej pozostaje przeszkodą dla C.2. |
| [Api](../../tentaflow-core/src/api/openai/server.rs#L443) | Zlecić zadania kluczem konta usługowego przez API OpenAI i [Anthropic](../../tentaflow-core/src/api/openai/anthropic.rs#L786), zwykłe i strumieniowe. | ID konta, bez wartości klucza. Brak identyfikatora sesji daje samodzielny korzeń. Rozłączenie w trakcie nie usuwa zapisu. |
| [Addon](../../tentaflow-core/src/addon/mod.rs#L822) | Ten sam dodatek wywołać samodzielnie i z bloku innego przepływu. Sprawdzić [wyszukiwanie w wiedzy](../../tentaflow-core/src/addon/knowledge/query.rs#L111). | Źródłem operacji pozostaje odpowiednie zlecenie. Oddzielne próby wyszukiwania i generowania bez podwójnego liczenia zadania. |
| [Camera](../../tentaflow-core/src/services/camera_ingest/vision_analysis.rs#L1829) | Uruchomić analizę klatek, zmienić model w środku sesji i wznowić strumień. | Konto przypisane do uruchomienia. Ciągłe, jednoznaczne zakresy klatek w ramach użytych wersji, z jawnym oznaczeniem luk. |
| [Meeting](../../tentaflow-core/src/meeting/flow_turn.rs) | Z konta w dwóch organizacjach zaprosić bota w drugiej z nich. Wywołać obsługę wypowiedzi, notatki i analizę obrazu. | Można odróżnić konto zapraszającego lub zlecającego od bota i węzła wykonawczego. Każde wywołanie wskazuje organizację, w której zaproszono bota. |
| [Scheduler](../../tentaflow-core/src/addon/mod.rs#L854) | Dwukrotnie uruchomić ten sam harmonogram, raz przy niedostępnym modelu. | Każde uruchomienie ma odrębne ID, czas i wskazane konto. Błąd nie znika z historii. |
| [Mesh](../../tentaflow-core/src/mesh/inference_proxy.rs#L264) | Przekazać wywołanie do innego węzła. Wymusić ponowienie i opóźnienie wyniku w środowisku testowym. | Zachowany inicjator. ID próby przenoszone bez zmiany. Przekazanie i ponowne dostarczenie komunikatu nie tworzą nowego zadania. |
| [Agent](../../tentaflow-core/src/agents/principal.rs#L76) | W dwóch równoległych gałęziach użyć identycznie nazwanego bloku i narzędzia. | Własny identyfikator każdego wykonania i poprawny rodzic na osi, w inspektorze oraz ewidencji. |
| [System](../../tentaflow-core/src/ml_studio/infer.rs#L68) | Zlecić ocenę w ML Studio oraz [lokalny pomiar modelu](../../tentaflow-core/src/benchmark/local.rs#L101). | Oddzielnie utrwalony zlecający i wykonawca systemowy. Praca autonomiczna wymaga identyfikowalnego konta technicznego. |
| [Bus](../../tentaflow-core/src/bus/reactor.rs#L509) | Zasilić przepływ komunikatami z tematu, wznowić konsumenta. | Konto usługi powiązanej z przepływem, ID tematu i zakres wiadomości. Wznowienie nie może zgubić ani podwoić tej samej próby. |
| [Process](../../tentaflow-core/src/processes/agent_exec.rs#L280) | Z procesu BPMN uruchomić zadanie agenta i zagnieżdżoną operację modelową. | Związek z instancją i krokiem procesu. Można wskazać inicjatora oraz wykonawcę technicznego. |

## 2. Który model faktycznie pracował

Dla każdego **włączonego i osiągalnego** połączenia źródła i rodzaju pracy trzeba sprawdzić drogę do wykonawcy. Nie każda para ma sens. Przykładowo sam transport mesh nie jest dodatkowym zadaniem. Typy usług nie wyczerpują operacji treningowych.

| Rodzaj | Miejsca, w których trzeba sprawdzić przekazanie ID | Dowód właściwy dla tej drogi |
| --- | --- | --- |
| `Chat` | [Czat](../../tentaflow-core/src/routing/chat.rs#L113), [strumień](../../tentaflow-core/src/routing/streaming.rs#L749), [blok LLM](../../tentaflow-core/src/flow_engine/dispatchers_impl/llm_impl.rs#L217), [wykonawca](../../tentaflow-core/src/services/runtime/executor.rs#L577) | Alias, wersja przepływu, rzeczywiste wagi i adaptery są rozróżniane. Przejście na drugi model zachowuje szczegóły obu prób. |
| `Embeddings` | [Przepływ](../../tentaflow-core/src/flow_engine/dispatchers_impl/embeddings_impl.rs#L81), [usługa](../../tentaflow-core/src/services/service_call.rs#L889), [przekazanie QUIC](../../tentaflow-core/src/routing/embeddings.rs#L221) | Dla partii znane są dokładne wersje wszystkich wejść i podział na próby. Sama liczba tekstów nie identyfikuje danych. |
| `Stt`, `Tts` | [Transkrypcja](../../tentaflow-core/src/flow_engine/dispatchers_impl/stt_impl.rs#L75), [synteza](../../tentaflow-core/src/flow_engine/dispatchers_impl/tts_impl.rs#L69) i [odmiany strumieniowe](../../tentaflow-core/src/api/openai/server.rs#L461) | Audio lub tekst i użyte modele przypisane do operacji. Segmenty strumienia nie stają się samodzielnymi pytaniami. |
| Modele bota spotkań | [Zgoda i zapis w Core](../../tentaflow-core/src/meeting/hearing.rs), [nasłuch w bocie](../../tentaflow-containers/agents/native/teams-bot/src/hearing.rs) | Zapis powstaje przed pierwszą próbką dźwięku, także dla fragmentu, który bot potem odrzuci. [Prób na spotkaniu](#nasłuch-bota-spotkań) jeszcze nie wykonano. |
| `Rerank` | [Blok przepływu](../../tentaflow-core/src/flow_engine/dispatchers_impl/rerank_impl.rs#L68), [narzędzie dodatku](../../tentaflow-core/src/addon/host_functions/web_research.rs#L557), [API](../../tentaflow-core/src/api/openai/server.rs#L508) | Utrwalony zestaw ocenionych kandydatów, ich wersje i wersja modelu porządkującego. Odpowiedź końcowa może używać innego podzbioru. |
| `ImageGen` | [API obrazów](../../tentaflow-core/src/api/openai/server.rs#L1069) i [wybór modelu ComfyUI](../../tentaflow-core/src/api/openai/comfyui.rs#L101) | Artefakt ustalony po wyborze pliku i przed dodaniem pracy do kolejki. Nazwa usługi i ID kolejki same nie identyfikują wersji. |
| `Documents` | [Dokumenty w przepływie](../../tentaflow-core/src/flow_engine/dispatchers_impl/documents_impl.rs#L65), [dodatek](../../tentaflow-core/src/addon/host_functions/doc_parse.rs#L155), [inferencja obrazu](../../tentaflow-core/src/api/openai/server.rs#L482) | Wersje stron i plików oraz modelu OCR lub analizy. Rozróżnienie etapu bez modelu od rzeczywistego wywołania. |
| `Agents` | [Wywołanie modelu w pętli](../../tentaflow-core/src/flow_engine/node_adapters/model_call.rs#L155), [skracanie kontekstu](../../tentaflow-core/src/flow_engine/node_adapters/compact_context.rs#L568) | Także pomocnicze modele, podagenci i ponowienia otrzymują własne rekordy. Zwykłe narzędzie bez ML ma wyłącznie krok diagnostyczny. |
| `Depth` | [API głębi](../../tentaflow-core/src/api/openai/server.rs#L496) i [przekazanie do usługi](../../tentaflow-core/src/api/openai/server.rs#L2050) | Istnieje powiązanie użytego obrazu z rzeczywistym modelem pomimo bezpośredniego przekazania żądania. |
| `CameraCv` | [Kamera](../../tentaflow-core/src/services/camera_ingest/vision_analysis.rs#L1837), [blok wizji](../../tentaflow-core/src/flow_engine/dispatchers_impl/vision_impl.rs#L102) i [mesh](../../tentaflow-core/src/mesh/inference_proxy.rs#L462) | Wykrywanie, klasyfikacja i OCR mogą użyć różnych wersji modeli na różnych częściach obrazu. Każda próba identyfikuje swoje wejście. |
| Treningi ML Studio | [Dane tabelaryczne](../../tentaflow-core/src/dispatch/ml_studio.rs#L1682), [dostrajanie LLM](../../tentaflow-core/src/dispatch/ml_studio.rs#L2245), [rozpoznawanie](../../tentaflow-core/src/dispatch/ml_studio.rs#L2853), [klasyfikacja](../../tentaflow-core/src/dispatch/ml_studio.rs#L3238), [OCR](../../tentaflow-core/src/dispatch/ml_studio.rs#L3476) i [mowa](../../tentaflow-core/src/ml_studio/speech/trainer.rs) | Przed startem utrwalić dane, etykiety, podział, inicjatora i modele wejściowe lub jawny brak modelu bazowego. Zachować błąd przed utworzeniem artefaktu. Związać sukces z wersją wyniku. Przy [dostrajaniu LLM](#dostrajanie-modeli-językowych) commit modelu bazowego i nauczyciela potwierdza usługa, która je załadowała. Przy [treningu mowy](#trening-rozpoznawania-mowy) każde nagranie ma własną wersję i ocenę. |
| Tworzenie danych i ocena | [Destylacja](../../tentaflow-core/src/ml_studio/distill.rs#L155), [automatyczne etykietowanie](../../tentaflow-core/src/dispatch/ml_studio.rs#L4126) i [test modelu](../../tentaflow-core/src/dispatch/ml_studio.rs#L5220) | Wersje nauczyciela, dodatkowego modelu i użytych danych przypisane do odpowiednich prób. Zbiór wynikowy jest osobną, identyfikowalną wersją. |

### Nasłuch bota spotkań

Bot uruchamia u siebie Silero, a na komputerach Apple opcjonalnie Nemotron. Nazwę mówiącego [ustala z sygnałów Teams](../../tentaflow-containers/agents/native/teams-bot/src/speakers.rs), bez modelu, więc nie ma ona wywołania w ewidencji. Kod skompilowano i przeszły jego [testy automatyczne](wyniki-prob.md#pozostałe-próby). **Prób na prawdziwym spotkaniu jeszcze nie wykonano.**

| Model | Co jest wywołaniem | Skąd wersja |
| --- | --- | --- |
| Silero | Nieprzerwany odcinek nasłuchu | Skrót SHA-256 pliku, zgodny z wydaniem |
| Nemotron | Jedna wypowiedź, także odrzucona | Skrót SHA-256 katalogu wag |

Core mierzy pliki bota przed jego startem i ponownie przy pierwszej prośbie o zgodę. Gdy w tym czasie się zmieniły, zapisuje „Zablokowano”. Tekst z Nemotrona przyjmuje tylko raz i tylko wtedy, gdy skrót otrzymanego nagrania zgadza się z zapisanym na końcu rozpoznania.

**Granice.** Skrót dźwięku odrzuconego i całego nasłuchu pochodzi wyłącznie od bota. Podmiany plików, po której przywrócono także ich dane w systemie plików, porównanie nie wykryje.

**Próby do odbioru.**

1. Przeprowadzić spotkanie z Nemotronem i bez niego. Porównać liczbę wypowiedzi z zadaniami i sprawdzić, że początek każdego zadania poprzedza jego dźwięk.
2. Włączyć tryb „Tylko lokalny tekst” w trakcie wypowiedzi. Nasłuch ustaje w ciągu około 2 sekund, otwarte zadania mają stan „Anulowano”, a odmowa jest zapisana raz.
3. Zatrzymać Core w trakcie wypowiedzi. Bot nie przekazuje dalej dźwięku modelom, a po restarcie Core otwarte zadania mają stan „Wynik nieznany”.
4. Zaprosić bota przy włączonym trybie „Tylko lokalny tekst”. Spotkanie się nie rozpoczyna.
5. Zmienić plik wag między startem bota a pierwszą zgodą. W zadaniu jest „Zablokowano”, a model nie dostaje dźwięku.
6. Porozmawiać w trzy osoby: po kolei, jednocześnie i z szybką zmianą mówiącego. Wypowiedzi po kolei mają nazwy z Teams, pozostałe „Nieustalony mówca”, a w ewidencji nie ma porównań głosu. W połączeniu bez numerów źródeł dźwięku żadna wypowiedź nie ma nazwy.

### Treningi danych tabelarycznych

Kod: [training.rs](../../tentaflow-core/src/compliance/governance/training.rs), [train_tabular.rs](../../tentaflow-core/src/ml_studio/train_tabular.rs), [train_autogluon.rs](../../tentaflow-core/src/ml_studio/train_autogluon.rs). Usługa AutoGluon ma ten sam kod w wersji [Python](../../tentaflow-containers/training/python/autogluon-training/server.py) i [Docker](../../tentaflow-containers/training/docker/autogluon-training/server.py). Trening jest jednym zadaniem z inicjatorem, wersją danych, stanem i historią. W obu silnikach każdy model jest osobnym wywołaniem.

| | Silnik wbudowany (Rust) | AutoGluon |
| --- | --- | --- |
| Co jest wywołaniem | Każdy porównywany model: osobna operacja i próba z własnym początkiem, końcem i stanem, zapisana przed jego uczeniem | Każdy model, który AutoGluon kieruje do uczenia, także nieudany i końcowy zespół modeli. Próba powstaje, zanim model zacznie się uczyć |
| Model | Np. `smartcore/RandomForestClassifier` | Np. `AutoGluon/LightGBM`, pod nazwą nadaną przez AutoGluon |
| Wersja | Parametry algorytmu i skrót SHA-256 kodu programu treningowego | Klasa algorytmu, wersje bibliotek i wersja AutoGluon, a przy przypisaniu po plikach także skrót SHA-256 źródeł usługi |

**Przebieg treningu.** Modele jednego treningu mają wspólną operację nadrzędną, zapisaną z rolą `run`, danymi wejściowymi i bez modelu. To nie jest wywołanie: nie liczy się do prób, nie pojawia się w filtrach modelu i wersji ani jako próba w CSV. O stanie zadania decyduje przebieg, więc nieudany pojedynczy model nie zmienia udanego treningu w błąd. Trening przerwany przed pierwszym modelem zostaje w ewidencji ze swoimi danymi i stanem, a w CSV ma jeden wiersz z pustymi kolumnami próby i modelu. Starsze wpisy, z rodzajem zadania w miejscu modelu albo z jednym wywołaniem `AutoGluon`, zostają bez zmian.

**Zgoda na każdy model AutoGluon.** AutoGluon sam dobiera modele, a w kodzie nie ma ich stałej listy. Przed uczeniem każdego z nich usługa podaje jego nazwę, klasę algorytmu i biblioteki, po czym czeka. Core zapisuje próbę i dopiero wtedy wysyła zgodę. Modele uczą się po kolei, bo przy uczeniu równoległym AutoGluon pomija to miejsce w swoim kodzie. Zwykle zgoda trwa ułamek sekundy, ale czas czekania pomniejsza limit treningu.

| Co się stało z modelem | Stan próby |
| --- | --- |
| Wytrenowany i przyjęty przez AutoGluon | Zakończono |
| Błąd uczenia, brak biblioteki albo wynik, którego AutoGluon nie przyjął | Błąd |
| Zapisany, ale nieuczony: zabrakło czasu albo trening zatrzymano | Anulowano |
| Uczył się, gdy Core stracił łączność z usługą, albo usługa zakończyła pracę | Wynik nieznany, także dla całego treningu |

**Wersje bibliotek.** AutoGluon ładuje bibliotekę dopiero w trakcie uczenia. Usługa odczytuje więc z kodu algorytmu, których bibliotek on używa, i podaje ich zainstalowane wersje. Brakującą oznacza `not installed`, np. `fastai not installed`. Są to biblioteki wymienione w kodzie algorytmu, a nie pomiar tego, z czego skorzystał.

**Ranking.** Nie jest źródłem prób. Core przyjmuje go tylko wtedy, gdy każdy model z rankingu ma próbę zakończoną powodzeniem. Usługa odrzuca też własny wynik, jeśli AutoGluon wytrenował model bez zgłoszenia.

**Awarie.** Gdy usługa nie odpowiada, Core ponawia pytanie przez 30 sekund od jej ostatniej odpowiedzi. Połączenie, które zawisło zamiast się zerwać, może to wydłużyć do dwóch minut. Powtórzona zgoda niczego nie zmienia, więc krótka przerwa nie kończy treningu. Bez zgody przez 60 sekund usługa kończy trening i zwalnia miejsce dla następnego. Gdy Core nie może zapisać próby albo mija 10 minut, zatrzymuje usługę i do minuty czeka na model, który już się uczy. Jego uczenia nie da się przerwać w połowie.

**Ocena kopii w trakcie treningu.** Trening na zatwierdzonej kopii rusza, gdy jej [bieżąca ocena](#5-operacja-i-domyślny-cel-zadania) na to pozwala. Ocena może się zmienić w trakcie pracy, bo ktoś potwierdzi w kopii dane osobowe albo dotrze nowe wykrycie. Zgodę można też cofnąć, wyłączając profil ochrony, na którym powstała kopia. W każdym z tych przypadków TentaFlow nie dopuszcza dalszej pracy i nie przyjmuje modelu. Edycja profilu, który pozostaje włączony, nie przerywa trwającego treningu, ale następny wymaga nowej kopii. Kod: `still_cleared` w [training.rs](../../tentaflow-core/src/compliance/governance/training.rs).

| Trening | Kiedy ocena jest sprawdzana ponownie | Czego to nie obejmuje |
| --- | --- | --- |
| AutoGluon i silnik wbudowany | Przed każdym modelem i przed zapisaniem wyniku | Model, który już się uczy, kończy pracę. Następny nie rusza. |
| Dostrajanie LLM na tym węźle, także część zadania na dwóch węzłach | Co kilka sekund i przed zapisaniem modelu | Pliki zapisane wcześniej przez usługę zostają w jej katalogu |
| Dostrajanie LLM na innym węźle | Przed zleceniem startu, potem co kilka sekund i przed przyjęciem modelu | Węzeł bez łączności uczy dalej, aż dotrze do niego polecenie zatrzymania. Zbiór i pliki, które już ma, zostają u niego. |

Trening kończy się stanem „Błąd” z powodem z grupy `training_copy_…`, najczęściej `training_copy_confirmed` albo `training_copy_detected`, a po cofnięciu zgody `training_review_expired`. Próby modeli, które zdążyły się nauczyć, zostają w ewidencji bez zmian. Sprawdzana jest zawsze wersja kopii, na której trening się zaczął, a nie jej nowsza wersja. Zbiory obrazów i mowy nie mają kopii, więc ta kontrola ich nie dotyczy.

**Nadzór nad dostrajaniem LLM.** Prowadzi go węzeł zlecający, jednym zadaniem w tle na trening, od przyjęcia zlecenia do końca. Podgląd pokazuje tylko to, co to zadanie zapisało, dlatego kontrola działa tak samo przy zamkniętym podglądzie i przy wielu otwartych oknach. Model rejestruje wyłącznie to zadanie, najwyżej raz. Kod: `supervise` i `conclude` w [train_llm.rs](../../tentaflow-core/src/ml_studio/train_llm.rs).

| Sytuacja w trakcie treningu | Co robi węzeł zlecający |
| --- | --- |
| Nie można odczytać oceny kopii | Po sześciu nieudanych próbach z rzędu, zwykle po ok. 20 sekundach, zatrzymuje trening. Modelu nie przyjmuje, nawet gotowego. |
| Drugi węzeł jest nieosiągalny | Czeka na niego 60 minut i pyta coraz rzadziej, z przerwami do 30 sekund. Potem kończy trening bez modelu. |
| W kopii znaleziono dane osobowe, a drugi węzeł jest nieosiągalny | Nie czeka tych 60 minut. Kończy trening bez modelu. |
| Drugi węzeł odpowiada, ale nie zna treningu, np. po swoim restarcie | Kończy trening bez modelu po ok. 20 sekundach |
| Restart węzła zlecającego, trening prowadzi sam drugi węzeł | Wraca do nadzoru i nie zleca treningu ponownie. Zadanie w ewidencji pozostaje w toku, a potem dostaje rzeczywisty wynik. |
| Restart węzła zlecającego, trening na jego usłudze lub na dwóch węzłach naraz | Kończy trening bez modelu, a zadanie ma „Wynik nieznany”. Drugi węzeł dostaje polecenie zatrzymania. |
| Anulowanie | Zapisuje żądanie przy treningu, zanim je potwierdzi. Od tej chwili nie przyjmie modelu, nawet gotowego, także po własnym restarcie. |

Jeśli drugi węzeł nie potwierdził zatrzymania, węzeł zlecający ponawia to polecenie co 30 sekund, aż połączenie wróci, ale najwyżej przez godzinę. Jego restart przerywa te próby.

Trening i ewidencja są w dwóch osobnych bazach. Gdy węzeł wyłączy się między zapisem w jednej i w drugiej, przy starcie zadanie przejmuje stan już zapisany przy treningu. Zadanie, które ma „Wynik nieznany”, pozostaje z tym wynikiem, a jego model nie zostanie przyjęty. Kod: `recover` w [execution.rs](../../tentaflow-core/src/compliance/governance/jobs/execution.rs) i `resume` w [train_llm.rs](../../tentaflow-core/src/ml_studio/train_llm.rs).

**Czego nie ma w ewidencji.** Usługa podaje tylko klasę błędu, np. `ImportError`, a Core zapisuje ją w dzienniku programu. Treść wyjątku może cytować dane, więc usługa jej nie przekazuje. Sam AutoGluon wypisuje ją jednak w dzienniku usługi. Nie ma też modeli, których AutoGluon w ogóle nie skierował do uczenia.

**Potwierdzenie danych i wersji.** Przed wysłaniem danych Core pyta usługę na tym samym węźle o wersję i numer kontraktu (`GET /health`, pole `contract`, obecnie 3). Inny numer albo wersja inna niż przypisana zatrzymuje trening bez wysłania danych. Usługa liczy skrót SHA-256 otrzymanych danych i nie zaczyna pracy, gdy różni się on od zapowiedzianego. Każda odpowiedź o stanie treningu powtarza ten skrót i wersję, więc Core sprawdza je przed zgodą na pierwszy model. Wynik musi mieć także tę samą kolumnę docelową. Przy niezgodności Core zatrzymuje trening, a zadanie kończy się błędem.

**Aktualizacja usługi.** Usługa wdrożona wcześniej podaje inny numer kontraktu albo żadnego, więc trening zatrzymuje się z kodem `service_outdated`. W „Serwisach” trzeba ją zaktualizować. Jeśli jej wersję potwierdza skrót plików, zmienia się on razem ze źródłami, dlatego osoba zarządzająca ochroną danych przypisuje ją ponownie w „Wersjach modeli”. Przy wersji podanej przez dostawcę wystarczy, że numer się zgadza.

**Próby do odbioru.** Silnik wbudowany uruchomiono [na węźle testowym](wyniki-prob.md#pozostałe-próby) z 4 modelami na kopii z 40 wierszami. Zapis modeli AutoGluon potwierdził [test z działającą usługą](wyniki-prob.md#trening-z-prawdziwymi-usługami). Trwał 19,02 s i objął 11 z 11 modeli, bez FastAI. Usługa Python działała lokalnie na macOS, a trening zlecił test Core z pominięciem panelu. Nie sprawdzono Dockera, Linuxa ani kilku węzłów. Poniższe próby pozostają do wykonania.

1. Wytrenować ten sam zbiór oboma silnikami. Wbudowany ma cztery wywołania. AutoGluon ma ich tyle, ile wierszy „Fitting model” w dzienniku usługi, razem z nieudanymi. Modele, na które zabrakło czasu, dochodzą ze stanem „Anulowano”. Każdy model z rankingu jest wśród zakończonych.
2. Odłączyć usługę od Core w trakcie uczenia. Najpóźniej po dwóch minutach otwarta próba i trening mają „Wynik nieznany”. Po ponownym połączeniu usługa przyjmuje następny trening najpóźniej po minucie od końca bieżącego modelu.
3. Zatrzymać Core w trakcie uczenia. Usługa nie zaczyna kolejnego modelu, a po restarcie Core otwarte próby mają „Wynik nieznany”.
4. Wskazać kolumnę, której nie ma w zbiorze. Zadanie ma stan błędu, zero wywołań i jeden wiersz CSV bez modelu.
5. Uruchomić trening ze starszą usługą. W jej dzienniku nie ma `POST /train_tabular`.

### Dostrajanie modeli językowych

Kod: [train_llm.rs](../../tentaflow-core/src/ml_studio/train_llm.rs), [trainer.rs](../../tentaflow-core/src/ml_studio/trainer.rs), [export_llm.rs](../../tentaflow-core/src/ml_studio/export_llm.rs) i usługa [ml-training](../../tentaflow-containers/training/python/ml-training/README.md), ta sama w wersji Python i Docker. Trening jest jednym zadaniem. Model bazowy i nauczyciel mają w nim osobne wywołania, a przy treningu na dwóch węzłach każdy węzeł ma własne.

**Jedna wersja od przypisania do wyniku.** Osoba zarządzająca ochroną danych przypisuje modelowi commit z Hugging Face: karta „Wersje modeli”, źródło „Rewizja repozytorium”. Core zapisuje go w zadaniu razem ze skrótem SHA-256 danych i wysyła usłudze. Usługa pobiera tylko ten commit, porównuje pliki modelu z ich identyfikatorami w tym commicie i podaje, co załadowała. Model trafia do projektu dopiero wtedy, gdy dane i commity zgadzają się z zapisanymi w zadaniu. Skrót plików ani wersja dostawcy tu nie wystarczą, bo nie wskazują, co pobrać.

| Droga | Jak powstaje potwierdzenie |
| --- | --- |
| Usługa na tym węźle, Python lub Docker | Core sprawdza numer kontraktu usługi, zanim zapisze zadanie. Potem porównuje skrót przyjętego żądania i commity ze stanu treningu. |
| Usługa na innym węźle | Tamten węzeł sprawdza to samo u siebie. Węzeł zlecający porównuje skrót danych i commity z odpowiedzi. Potrzebna jest zatwierdzona kopia danych i tryb dopuszczający chroniony tekst poza węzłem. |
| Dwa węzły w jednym treningu | Każdy węzeł sam pobiera modele, więc commit musi być przypisany na obu i taki sam. Drugi zaczyna, gdy pierwszy przyjmie zadanie. Awaria jednego zatrzymuje drugi. |
| Eksport i scalenie adaptera, także na innym węźle | Usługa scala adapter tylko z modelem i commitem, na których powstał. Inny adapter odrzuca. |

**Kiedy praca się zatrzymuje.** ML Studio podaje powód od razu przy próbie startu albo na ekranie treningu.

| Sytuacja | Stan w ewidencji | Czy usługa dostała dane |
| --- | --- | --- |
| Brak przypisanego commitu | „Zablokowano” | Nie |
| Starsza usługa albo usługa pod adresem poza swoim węzłem | „Zablokowano”. Gdy odmówi drugi węzeł: „Błąd”. | Nie. Drugi węzeł ma już wtedy kopię zbioru. |
| Różne commity na dwóch węzłach | „Zablokowano” | Nie |
| Commit niedostępny, zmieniony plik modelu, adapter podany jako model | „Błąd” | Tak, uczenie się nie zaczyna |
| Usługa pracuje na czymś innym, niż zlecono | „Błąd”. Trening jest zatrzymywany, a model odrzucany. | Tak |
| Anulowanie | „Anulowano”, gdy usługa potwierdzi zatrzymanie | Tak |
| Przekroczony limit czasu na tym węźle | „Błąd”, gdy usługa potwierdzi zatrzymanie | Tak |
| W trakcie treningu potwierdzono lub wykryto dane osobowe w zatwierdzonej kopii | „Błąd”. Trening jest zatrzymywany, a model odrzucany. | Tak |
| W trakcie treningu nie można sprawdzić, czy kopia jest nadal dopuszczona | „Błąd”. Trening jest zatrzymywany, a model odrzucany. | Tak |
| Brak odpowiedzi, restart usługi, niepotwierdzone zatrzymanie | „Wynik nieznany” | Tak |
| Restart TentaFlow na węźle, który sam trenuje lub bierze udział w treningu | „Wynik nieznany” | Tak |

**Awarie i ponowienia.** Usługa prowadzi trening pod numerem zadania z ewidencji. Gdy jej odpowiedź na zlecenie zaginie, Core nadal może sprawdzić stan treningu i go zatrzymać. Krótka przerwa w odpowiedziach nie przerywa treningu ani nie wysyła danych drugi raz. Gdy usługa na tym samym węźle nadal nie podaje stanu, Core wysyła jej polecenie zatrzymania i zapisuje „Wynik nieznany”. Usługa po restarcie nie zna już tego treningu, więc polecenia nie wykona. Na węzeł bez łączności Core [czeka 60 minut](#treningi-danych-tabelarycznych). Drugi węzeł odrzuca zlecenie, które już ma. Ponowne uruchomienie treningu jest nowym zadaniem i od nowa sprawdza dane oraz wersje.

**Czego ta ewidencja nie pokazuje.**

- Eksport i scalenie nie mają własnego wpisu. Dane, model bazowy i commit są zapisane przy modelu w projekcie.
- Wynik ma identyfikator modelu w projekcie, ale bez skrótu plików adaptera.
- Restart TentaFlow nie zatrzymuje usługi na tym samym węźle. Może ona dokończyć przerwany trening i do tego czasu odmawiać nowych, ale jego wynik nie trafi do projektu.
- Trening na innym węźle nie ma limitu czasu, dopóki ten węzeł odpowiada.
- Odpowiedzi nauczyciela przygotowane wcześniej jako zbiór to osobne zadania z wiersza „Tworzenie danych i ocena”.

**Próby do odbioru.** Z próby 1 wykonano część dotyczącą usługi Python, jako [test na macOS](wyniki-prob.md#trening-z-prawdziwymi-usługami). SmolLM2-135M-Instruct wykonał 2 kroki uczenia i powstał adapter LoRA, 4 938 648 B. Pozostałych prób z listy nie potwierdzono. Dotyczy to także panelu, Dockera, Linuxa, docelowego GPU i pracy między węzłami.

1. Wytrenować model z przypisanym commitem na usłudze Python i na usłudze Docker. Commit w zadaniu, w stanie usługi i przy modelu ma być ten sam.
2. Usunąć przypisanie: „Zablokowano”, a w dzienniku usługi nie ma `POST /train`.
3. Uruchomić trening ze starszą usługą: tak samo.
4. Przypisać nieistniejący commit, a potem zmienić plik modelu w pamięci podręcznej usługi: „Błąd” z powodem i brak modelu.
5. Zatrzymać usługę w trakcie treningu: „Wynik nieznany”.
6. Powtórzyć próby 1, 2 i 5 na drugim węźle oraz na dwóch węzłach razem. Przy dwóch przypisać też różne commity.
7. Trening z nauczycielem: dwa wywołania, każde z własnym commitem.
8. Wyeksportować model z próby 1, a potem model sprzed aktualizacji. Drugi eksport ma zostać odrzucony.
9. Zlecić trening na drugim węźle z zatwierdzonej kopii i zamknąć podgląd. Potwierdzić w kopii dane osobowe: usługa dostaje `/cancel`, zadanie ma „Błąd”, a w projekcie nie ma modelu.
10. Powtórzyć próbę 9 z odłączonym drugim węzłem: „Wynik nieznany”, brak modelu, a po powrocie połączenia usługa dostaje `/cancel`.
11. W trakcie treningu na drugim węźle uruchomić ponownie węzeł zlecający i otworzyć podgląd w kilku oknach. Zadanie pozostaje w toku. Po zakończeniu ma ten sam pomyślny wynik na karcie i w CSV, a w projekcie jest jeden model.
12. Odłączyć drugi węzeł, anulować trening i uruchomić ponownie węzeł zlecający. Po powrocie połączenia usługa dostaje `/cancel`, a w projekcie nie ma modelu.

**Próba 1 na usłudze Python jako test.** Test przeszedł w 32,25 s z lokalną usługą na macOS. Uczy on mały model na ośmiu fikcyjnych pytaniach, tą samą drogą co przycisk w ML Studio. Sprawdza wysłane żądanie, stan w usłudze, krok i łączną liczbę kroków podawane ekranowi, zapisany adapter, zadanie w ewidencji, wiersz CSV i model w projekcie. Zwykłe uruchomienie testów go pomija.

```bash
TENTAFLOW_ML_TRAINING_TEST_PORT=8200 ./scripts/build.sh test -p tentaflow-core --lib \
  compliance::governance::training::tests::a_fine_tuning_by_the_real_service_is_recorded_as_the_service_tells_it \
  -- --ignored --exact --nocapture
```

- Zmienna podaje tylko port. Adres to zawsze `127.0.0.1`.
- Usługa ma kontrakt 2, działa bez kontenera na tym samym komputerze i nie prowadzi innego treningu. Test czyta z dysku `adapter_config.json`, który ona zapisała.
- Model `HuggingFaceTB/SmolLM2-135M-Instruct` w commicie `12fd25f77366fa6b3b4b768ec3050bf629380bac` jest w jej pamięci podręcznej albo usługa może go pobrać z Hugging Face.
- Test trzeba uruchomić sam, z `--exact`. Po innym teście w tym samym procesie od razu kończy się błędem.
- Konto, projekt i baza są tymczasowe, a numer zadania za każdym razem nowy. W katalogu wyników usługi zostaje mały adapter: `ml_studio/<projekt>/<numer zadania>`.

### Trening rozpoznawania mowy

Kod: [trainer.rs](../../tentaflow-core/src/ml_studio/speech/trainer.rs), [catalogue.rs](../../tentaflow-core/src/ml_studio/speech/catalogue.rs), [weights.rs](../../tentaflow-core/src/ml_studio/speech/weights.rs) i [voice.rs](../../tentaflow-core/src/compliance/governance/training/voice.rs). Węzeł dostraja model Whisper metodą LoRA na zatwierdzonych próbkach z projektu. Trening jest jednym zadaniem z jednym wywołaniem i kontem osoby, która go zleciła.

| Co | Jak jest zapisane |
| --- | --- |
| Nagranie | Osobny zasób w Katalogu. Wersja obejmuje dźwięk, język i wszystkie teksty, więc poprawka transkrypcji tworzy nową. |
| Ocena | Każda wersja zaczyna od „Do sprawdzenia”. Program nie ocenia głosu, a zatwierdzenie transkrypcji nie zmienia tej oceny. |
| Użyty podzbiór | Zadanie wymienia każde nagranie z wersją i oceną z chwili zlecenia. |
| Model bazowy | Commit przypisany w „Wersjach modeli”. Bez przypisania jest to commit zapisany na węźle, a gdy go nie ma, bieżący commit publicznego repozytorium. |
| Wynik | Przy modelu w projekcie: commit, skrót SHA-256 wag bazowych, ziarno losowości, urządzenie i wersje bibliotek |

**Kontrola przed startem.** Program porównuje pliki modelu z ich identyfikatorami w commicie. Potem jeszcze raz mierzy każde nagranie i sprawdza prawa osoby zlecającej oraz tryb ochrony. Program treningowy czyta wyłącznie przygotowane pliki i nie łączy się z Hugging Face.

| Sytuacja | Stan w ewidencji | Czy zaczęto uczenie |
| --- | --- | --- |
| Tryb „Tylko lokalny tekst” | „Zablokowano”, bez pytania Hugging Face | Nie |
| Nie da się ustalić commitu | „Zablokowano” | Nie |
| Nagranie, tekst, prawa lub tryb zmieniły się po zleceniu | „Zablokowano” | Nie |
| Nie da się pobrać ustalonego commitu albo plik modelu jest uszkodzony | „Błąd” | Nie |
| Za długa transkrypcja, brak pamięci, błąd programu | „Błąd” | Zależy od chwili błędu |
| Anulowanie | „Anulowano” | Zależy od chwili anulowania |
| Restart TentaFlow | „Wynik nieznany” | Zależy od chwili restartu |

**Czego ta ewidencja nie pokazuje.**

- Treningów sprzed aktualizacji i dat dawnych zatwierdzeń.
- Skrótu plików gotowego adaptera.
- Treści usuniętych próbek. Historia podaje tylko, kto i kiedy je usunął. Adaptery wytrenowane wcześniej mogą nadal zawierać cechy głosu.

**Próby do odbioru.** Żadna z nich nie została jeszcze wykonana na działającym węźle ani na GPU. Do tego czasu traktuj ten zakres jako niepotwierdzony.

1. Zatwierdzić dwie z trzech próbek i uruchomić trening. Zadanie wymienia dwie, każdą z własną wersją i oceną.
2. Poprawić tekst jednej próbki i powtórzyć trening. Zmienia się wersja tylko tej próbki, a pierwsze zadanie pozostaje bez zmian.
3. Włączyć tryb „Tylko lokalny tekst”: „Zablokowano” i brak połączenia z Hugging Face.
4. Przypisać inny commit i sprawdzić, że ten sam jest w zadaniu oraz przy modelu.
5. Usunąć próbkę po treningu. W Katalogu jest oznaczona jako usunięta, w historii nie ma tekstu, a zadanie nadal wskazuje jej wersję.
6. Powtórzyć trening na tych samych danych i urządzeniu, a potem porównać wyniki.

### Automatyczna klasyfikacja plików

Kod: [discovery.rs](../../tentaflow-core/src/compliance/governance/discovery.rs), [readers.rs](../../tentaflow-core/src/compliance/governance/discovery/readers.rs), [lanes.rs](../../tentaflow-core/src/compliance/governance/discovery/lanes.rs). Węzeł sam wpisuje do Katalogu pliki i załączniki projektów, strony internetowe dodane do projektu, zbiory ML Studio i [pliki S3](katalog-s3-tentanas.md), a potem ocenia ich treść. [Wcześniejszy projekt](klasyfikacja-plikow.md) opisuje założenia i makietę. O obecnym działaniu mówią ta sekcja, [przewodnik użytkownika](obsluga.md#katalog-danych) i [przewodnik administratora](wdrozenie.md#jak-powstaje-ocena-pliku).

| Co | Jak jest zapisane |
| --- | --- |
| Zadanie | „Klasyfikacja pliku” ze składnikiem systemu jako inicjatorem i jedną wersją pliku na wejściu. Dokument z tekstem i obrazami ma dwa zadania: najpierw ocenę samego tekstu, potem odczyt obrazów razem z oceną całości. Gdy OCR nie znajdzie żadnego słowa, zadanie nazywa się „Odczyt tekstu z obrazu”, bo klasyfikacja nie ruszyła. |
| Wersja pliku | Skrót SHA-256 treści. Ocena należy do jednej wersji i nie przechodzi na następną. Załącznik o innej treści jest osobnym wpisem, a nie kolejną wersją. |
| Wykrywanie danych | Model BardsAI z rewizją, rola „Wykrywanie danych osobowych” |
| Odczyt z obrazu | Osobna próba dla każdego podejścia, z modelem OCR, jego wersją i numerem strony PDF. Gdy pierwsze podejście nic nie odczyta, drugie dostaje obraz o większym kontraście. PNG z przezroczystością ma dwie warstwy, więc prób może być do czterech na obraz. |
| Kto ocenił | Pole „Lokalny detektor danych osobowych” w danych technicznych wersji: model, zestaw reguł, sposób czytania pliku i, gdy w pliku są obrazy, silnik OCR z wersją. Zmiana którejkolwiek z tych części zleca ocenę od nowa, chyba że wersję ocenił już człowiek. |

**Kiedy nie ma zadania AI.** Gdy żaden model nie zaczął pracy, na przykład przy braku detektora, za dużym pliku lub nieobsługiwanym formacie, Katalog zapisuje powód, a ewidencja pozostaje bez zmian. Zwykły odczyt tekstu z pliku nie dostaje fikcyjnego modelu. Zmiana samych metadanych pliku nie zleca ponownej analizy.

**Granice.** Zbiór COCO wskazany ścieżką na dysku nie trafia do Katalogu tą drogą, bo jego pliki mogą się zmieniać poza TentaFlow. Nagrania i filmy nie są czytane. „Nie wykryto” oznacza, że automat przeczytał cały tekst i nic nie wskazał. Nie dowodzi braku danych osobowych.

**Próby do odbioru.** Na węźle testowym pokazano [różne pliki projektu i wersje pliku S3](wyniki-prob.md#potwierdzone-w-przeglądarce). Nie potwierdza to całej listy poniżej.

1. Dodać nowy dokument i istniejący folder. Każdy plik ma własny wpis, wersję i ocenę.
2. Podmienić treść jednego pliku. Tylko on dostaje nową wersję i nową ocenę, a poprzednie zostają w historii.
3. Wczytać ponownie ten sam, niezmieniony i odczytany plik. Liczba zadań klasyfikacji się nie zmienia.
4. Dodać skan i przezroczysty PNG. Porównać liczbę wywołań OCR z zapisanymi próbami, razem z drugim podejściem.
5. Zapisać decyzję osoby, a potem zmienić wersję OCR lub zestaw reguł detektora. Oceny automatyczne powstają od nowa, decyzja osoby zostaje.
6. Wywołać błąd silnika OCR w trakcie odczytu. Zadanie pokazuje „Błąd”, plik czeka na ponowienie, a dane wykryte wcześniej nie znikają.
7. Wyłączyć detektor i dodać plik. Katalog pokazuje „Oczekuje”, a w ewidencji nie ma zadania.

### Pytanie o zbiór mieszany

W pytaniu o zbiór mieszany rozdzielić dokumenty widoczne w folderze, wyniki wyszukiwarki, wejścia modelu oceniającego trafność i materiały przekazane do odpowiedzi. Każda próba modelowa wskazuje wyłącznie swój zestaw. Dla całego zadania uwzględnić wszystkie przekazane wejścia, w tym te z nieudanych prób.

## 3. Jak rozliczyć wynik

1. Na instalacji odbiorowej spisać włączone źródła, modele, wersje, dodatki i warianty lokalne, zdalne oraz zewnętrzne. Do każdej osiągalnej drogi przypisać opiekuna oraz identyfikator testu. Odnotować też pracę w tle, która nie ma własnego ekranu. Nie traktować listy usług ani tego załącznika jako dowodu kompletności.
2. Przygotować znane wejścia i kontrolowanego wykonawcę rejestrującego przyjęte ID prób, ich modele i wersje wejść niezależnie od ewidencji. Spisać osobno przyjęte zlecenia. Porównać **zbiory identyfikatorów i powiązania**, nie tylko liczności. Jedna zgubiona i jedna powtórzona próba mogą dać pozornie poprawną sumę.
3. Dla każdej rzeczywistej próby musi istnieć dokładnie jedno odpowiadające jej powiązanie w ewidencji. Dla każdej zapisanej próby bez potwierdzenia wykonania ma być znany stan, np. „odrzucono przed wysłaniem” lub „wynik nieznany”. Wątpliwość wymaga wyjaśnienia, zanim test otrzyma wynik pozytywny.
4. Sprawdzić zgodność z kartą zadania i CSV po przełączeniu wersji modelu, zmianie danych, przekazaniu do innego węzła i usunięciu diagnostyki. Zachować wynik próby wraz z wersją aplikacji i konfiguracją środowiska. Próby powtarzać po dodaniu wykonawcy lub nowej ścieżki.

**Przykład rozstrzygający.** Próba A1 przetwarza zbiór D1 w wersji 7 modelem X w wersji 3 i kończy się błędem. Próba A2 używa D1 w wersji 7 oraz D2 w wersji 4 z modelem Y w wersji 8 i kończy się sukcesem. Obie należą do jednego zadania. Zapytanie o D2 i X w wersji 3 daje zero. Zapytanie o D1 i Y w wersji 8 daje jedno zadanie i w CSV wiersz A2 z dwiema parami danych. Pełna karta pozostawia widoczną również A1. Po przejściu D1 do wersji 8 historia obu prób wciąż wskazuje 7.

## 4. Dane przekazane bezpośrednio do modelu

Kod: [material.rs](../../tentaflow-core/src/compliance/governance/material.rs). Dotyczy danych, które nie mają własnego wpisu w Katalogu: listy tekstów w API embeddings, dokumentów do rerankingu, odpowiedzi narzędzi, obrazów, nagrań, stron dokumentów oraz rekordów przekazanych usłudze lub blokowi „Ochrona danych”. Wersja powstaje przed wywołaniem modelu. Jeśli nie da się jej zapisać, wywołanie nie rusza.

**Wpis i wersja.** Katalog dostaje jeden wpis na organizację, kanał i rodzaj danych, np. „Teksty przekazane do modelu · API zewn.”. Każdy inny zestaw jest kolejną niezmienną wersją tego wpisu, a ponowienie z tymi samymi danymi wskazuje tę samą wersję. Pliki, zbiory, kamery, wiadomości TentaBus i fragmenty z wyszukiwania zachowują własne wpisy i nie są rejestrowane drugi raz. Węzeł, który odbiera przekazane wywołanie, niczego nie dopisuje.

**Pliki dołączone w czacie.** Kod: [attachments.rs](../../tentaflow-core/src/compliance/governance/attachments.rs), [stream_handlers.rs](../../tentaflow-core/src/dispatch/stream_handlers.rs), [inspection.rs](../../tentaflow-core/src/compliance/privacy/inspection.rs). Przeglądarka wysyła pliki w osobnym polu żądania, a pod tekst wiadomości wstawia je serwer. Dlatego tekst, który tylko wygląda jak załącznik, pozostaje zwykłą wiadomością.

| Co | Jak działa |
| --- | --- |
| Kontrola na serwerze | Najwyżej 5 plików po 256 KiB, tekst w UTF-8 bez znaku NUL, niepusty, z nazwą do 255 bajtów bez ukośników i znaków niewidocznych. Błąd jednego pliku odrzuca całą wiadomość. Dziennik podaje numer pliku i powód, bez nazwy. |
| Wpis i wersja | Osobne dla każdego pliku. Decydują skrót SHA-256 i rozmiar liczone na serwerze, dlatego plik o innej treści jest osobnym wpisem, a ta sama treść od innej osoby z organizacji wskazuje ten sam. Wpis ma rodzaj i rozmiar, bez nazwy pliku i osoby. |
| Ocena | Każdy plik jest czytany osobno, przy tym samym odczycie, który chroni wywołanie. Plik przeczytany do końca zachowuje swój wynik także wtedy, gdy wywołanie zatrzymał inny plik. |
| Nazwa | Detektor czyta ją w postaci zapisanej i rozdzielonej na słowa. Każde trafienie lub wątpliwość ukrywa całą nazwę poza rozszerzeniem. |
| Zadanie | Wejściem są pliki, które stoją w treści danego wywołania, z zaznaczeniem, czy model dostał całość, początek czy treść zmienioną przez blok. Inicjatorem jest osoba z sesji. Agent uruchomiony z rozmowy ma te pliki na karcie, gdy przekazano mu ich treść. |
| Historia | Obok zapisanej wiadomości są położenie, rozmiar i skrót każdego pliku. Kolejne pytanie wskazuje więc te same wersje, o ile plik zmieścił się w oknie modelu. Zapis niezgodny z treścią wiadomości zatrzymuje pytanie. |

**Granice plików z czatu.** Odpowiedź modelu i streszczenie rozmowy, które powstały na podstawie pliku, nie są tym plikiem i nie wskazują jego wersji. Wywołanie odrzucone jeszcze przed odczytem treści, np. z powodu braku wersji modelu, nie wymienia plików. Blok, który sam układa tekst na nowo, daje zwykły tekst. Wiadomości zapisane przed tą zmianą pozostają zwykłym tekstem.

**Strony dokumentu.** Gdy TentaFlow zamienia PDF na obrazy stron, zapamiętuje skrót każdego obrazu razem ze skrótem i numerem strony oryginału. Wywołanie, które przekazuje taki obraz, wskazuje w ewidencji wersję oryginału i numer strony. O powiązaniu decyduje obraz faktycznie wysłany do modelu, a nie numer lub skrót niesiony przez przepływ. Jeśli zadanie dostało plik projektu, jest to wersja tego pliku. Jeśli plik nie ma własnego wpisu, oryginał jest zapisywany raz jako „Strony dokumentów przekazane do modelu”, a kolejne strony wskazują tę samą wersję. Strony o identycznym obrazie, np. puste, mają numer pierwszej z nich. Każda strona jest osobnym wywołaniem.

**Cały dokument albo błąd.** Kod: [document/mod.rs](../../tentaflow-core/src/services/document/mod.rs), [reply.rs](../../tentaflow-core/src/services/runtime/protection/reply.rs), [pdf_rasterize.rs](../../tentaflow-core/src/flow_engine/node_adapters/pdf_rasterize.rs). Odczyt PDF przez model nie zwraca części stron jako całego dokumentu ani początku strony jako całej strony.

| Sytuacja | Wynik |
| --- | --- |
| Ochrona odrzuciła choć jedną stronę | Cały odczyt kończy się odmową z jej kodem. Dodatek czyta kilka stron naraz, więc odmowa ma tam pierwszeństwo przed zwykłym błędem innej strony. Sam dodatek dostaje ogólny błąd operacji, a kod jest w audycie. |
| Model nie odczytał strony | Cały odczyt kończy się błędem, bez tekstu z pozostałych stron |
| Model przerwał stronę: limit tokenów, filtr treści, brak odpowiedzi albo brak informacji, że skończył | Jak wyżej. Wywołanie ma w ewidencji stan „Błąd”, a urwany tekst nie trafia do wyniku ani do komunikatu. Jeśli alias ma kolejny model, stronę czyta on i jest to osobne wywołanie. |
| Strona jest pusta, a model normalnie skończył | Poprawny wynik bez tekstu |
| Dokument ma ponad 200 stron | Błąd, zanim model dostanie pierwszą stronę |
| W bloku „Rasteryzacja PDF” ustawiono mniej niż 200 stron | Odczyt tylu pierwszych stron. To wybór autora przepływu. |

Ten sam warunek obowiązuje blok „Parsowanie strony (VLM)” i każdy inny odczyt strony przez model. Sprawdzenie odbywa się przed zamknięciem wywołania w ewidencji, więc przerwana strona nigdy nie ma tam stanu zakończonego.

**Granice.** TentaFlow polega na powodzie zakończenia, który podaje usługa modelu. Nie rozpozna strony, którą model sam skończył za wcześnie, ani odmowy napisanej zwykłym zdaniem. Nemotron Parse na limicie dopisuje token końca także do uciętej strony, dlatego jego serwer liczy długość odpowiedzi. Za niepełną uznaje też stronę z przerwanym powtórzeniem lub niedomkniętym fragmentem. Usługa Paddle-OCR i inne usługi OCR z odpowiedzią `/v1/infer` nie podają powodu zakończenia. Gdy stronę czyta przepływ podpięty pod alias, TentaFlow widzi limit tokenów w jego bloku modelu, ale nie filtr treści.

**Parser „PaddleOCR (MLX)” na Macu.** Kod: [paddle_ocr_mlx.rs](../../tentaflow-core/src/vision/paddle_ocr_mlx.rs), [resolver.rs](../../tentaflow-core/src/services/runtime/resolver.rs), [executor.rs](../../tentaflow-core/src/services/runtime/executor.rs). Działa w procesie TentaFlow i dostaje całą stronę bez ukrywania danych, dlatego obowiązują go te same kontrole co modele czatu.

| Kontrola | Działanie |
| --- | --- |
| Wybór usługi | Decyduje silnik wdrożonej usługi, a nie nazwa wpisana w żądaniu. Lista modeli API go pokazuje, ale zwykły czat z tym modelem kończy się odmową. |
| Lokalność | Czyta tylko strony z węzła, na którym jest wdrożony. Strona nie jest wysyłana do takiej usługi na innym węźle. |
| Uprawnienia i tryb ochrony | Sprawdzane przed przekazaniem obrazu. Tryb „Tylko lokalny tekst” odrzuca obraz także tutaj. |
| Model i wersja | Skrót SHA-256 plików zmierzony przy ładowaniu. Pliki zmienione w trakcie ładowania zatrzymują wdrożenie. |
| Źródło | Wersja oryginału i numer strony, jak przy innych modelach |
| Koniec strony | Limit tokenów, błąd silnika albo brak potwierdzenia końca daje stan „Błąd” |

Parser zawsze przepisuje całą stronę. Instrukcja z bloku lub agenta nie ma na niego wpływu i nie zmienia wyniku. Anulowanie zadania zatrzymuje strony czekające w kolejce, ale strona już czytana dochodzi do końca. Z załadowanym modelem wykonano [lokalne próby na kilku stronach](wyniki-prob.md#odczyt-skanu-na-macu), które nie dowodzą niezawodności. Na iOS parser nie jest podłączony.

Strony wysłane przed zatrzymaniem mają w ewidencji własne wywołania i stany. Blok „Mapowanie” z polityką `collect` zbiera zwykłe błędy elementów, ale odmowa ochrony zawsze kończy przepływ.

| Droga | Co jest wejściem |
| --- | --- |
| Czat z plikami tekstowymi | Każdy plik osobno, w swojej wersji |
| Czat z obrazem lub nagraniem | Zestaw obrazów i zestaw nagrań całego żądania. Obraz podany samym adresem jest odrzucany. |
| Narzędzia w czacie | Zestaw odpowiedzi narzędzi, bez tych, które pokazują tylko znane fragmenty |
| Transkrypcja | Plik nagrania |
| Nasłuch bota spotkań | Rozmiar i skrót dźwięku podane przez bota na końcu pracy |
| Reranking | Lista ocenianych dokumentów, bez zapytania |
| Embeddings | Lista tekstów z API lub zapisywane fragmenty, bez zapytań do wyszukiwania |
| Odczyt i analiza dokumentu | Strona oryginału albo przekazany obraz |
| Wywołanie usługi | Rekord JSON. Zwykły tekst jest poleceniem. |
| Blok „Ochrona danych” | Rekord JSON z poprzedniego bloku albo tekst z wybranym formatem strukturalnym. Przy wykrywaniu i pseudonimizacji decyduje format w bloku, przy anonimizacji format zatwierdzonego profilu. Zwykły tekst nie ma wejścia. |

**Blok „Ochrona danych” w przepływie.** Kod: [data_protection.rs](../../tentaflow-core/src/flow_engine/node_adapters/data_protection.rs). Detektor jest tu modelem, który dostaje rekord. Wykrycie, pseudonimizacja i anonimizacja wskazują więc wersję tego rekordu, także gdy próba skończyła się odmową lub błędem. Ocena w Katalogu pochodzi z tego samego odczytu, bez drugiego skanowania. Po odmowie opisuje przeczytaną część, a po awarii detektora nowa wersja ma stan „Błąd”.

Wersja należy tylko do tej jednej kontroli. Następne kroki przepływu jej nie dziedziczą, bo dostają inny zestaw: raport albo treść po ochronie. Każdy z nich zapisuje własne wejście według tej tabeli, a TentaBus rejestruje publikowaną wiadomość pod operacją `bus.anonymize`. Gdy przepływ ma już źródło, np. plik projektu lub wiadomości TentaBus, blok wskazuje to źródło i nie dodaje wpisu danych bezpośrednich. Wynik wyszukiwania podany blokowi jako JSON ma wejścia swoich fragmentów i dodatkowo wersję całego zestawienia, bo ma ono inną treść niż każdy z fragmentów.

**Co nie jest zbiorem danych.** Pojedynczy tekst z API, wiadomość w czacie, zapytanie do wyszukiwarki i tekst do syntezy mowy. Takie zadanie jest w ewidencji bez wejścia. Dotyczy to również dokumentu wklejonego w treść wiadomości lub promptu, ale nie pliku dołączonego w czacie.

| Pytanie | Odpowiedź |
| --- | --- |
| Co potwierdza odcisk | Rodzaj danych, liczbę elementów oraz treść, kolejność i granice każdego z nich, w postaci przyjętej przez TentaFlow, czyli przed ukryciem danych osobowych. |
| Co jest w manifeście | Liczba elementów, łączny rozmiar oraz rozmiar i skrót SHA-256 pierwszych 256 elementów. Tekst krótszy niż 128 bajtów ma tylko rozmiar, bo z jego skrótu można odgadnąć treść. |
| Co można odtworzyć | Nic z treści. Kto ma oryginał, może sprawdzić, że to te same dane. Odcisk zestawu z jednego bardzo krótkiego tekstu, np. samego numeru, można potwierdzić przez próbowanie kolejnych wartości, dlatego dostęp do Katalogu wymaga uprawnień. |
| Co oznacza ocena | Tekst ocenia ten sam odczyt, który chroni wywołanie. Obraz i nagranie dostają stan „Nie odczytano”, bo detektor czyta tylko tekst. |

**Próby do odbioru.** Wysłać listę dwóch dokumentów, powtórzyć ją, zamienić kolejność i przesunąć granicę między nimi: pierwsze dwa wywołania mają jedną wersję, pozostałe inne. Wysłać pojedyncze pytanie: Katalog bez zmian. Dodać dokument do projektu i zapytać o niego: wejściem jest plik projektu, bez wpisu danych bezpośrednich. Przekazać wywołanie na drugi węzeł: jedno zadanie i jedna wersja. Dodać do projektu skan PDF z trzema stronami: trzy wywołania „Odczyt dokumentu”, każde z tą samą wersją pliku i własnym numerem strony. Dodać PDF z 201 stronami: błąd i zero wywołań modelu. Ustawić czytającemu agentowi limit 50 tokenów i dodać skan gęstej strony: błąd pliku, wywołanie ze stanem „Błąd” i brak urwanego tekstu w wiedzy projektu. Przywrócić limit i powtórzyć: pełna strona i wywołanie zakończone.

**Próby bloku „Ochrona danych”.** Uruchomić przepływ „tekst → Ochrona danych → publikacja w TentaBus” z rekordem JSON i profilem JSON: anonimizacja ma jedno wejście „Teksty przekazane do modelu”, a `bus.anonymize` jedno wejście tematu. Powtórzyć z polem spoza profilu: próba odrzucona, nadal z jednym wejściem. Ten sam rekord w trybach wykrycia i pseudonimizacji z formatem JSON: ta sama wersja. Zwykłe pytanie bez formatu strukturalnego: brak wejścia i brak nowej wersji.

**Próby plików z czatu.** W przeglądarce sprawdzono [dwa dokumenty, kolejne pytanie o nie i jego powtórzenie](wyniki-prob.md#czat-z-dwoma-plikami). Wszystkie trzy wykonania wskazały te same wersje plików. Do odbioru pozostaje pełny zakres. Wysłać jedno pytanie z trzema plikami: bez danych, z numerem PESEL i z nazwiskiem w nazwie. Oczekiwane są trzy wpisy z osobnymi ocenami, trzy wejścia jednego zadania i brak nazwiska w treści odebranej przez model. Zadać kolejne pytanie bez plików: te same trzy wersje. Powtórzyć z modelem o małym oknie: tylko pliki, które się zmieściły, a skrócony jako „Początek pliku”. Wysłać ten sam plik z drugiego konta i z drugiej organizacji: ten sam wpis w pierwszym przypadku, osobny w drugim. Wpisać ręcznie tekst naśladujący załącznik: brak wpisu. Wyłączyć detektor: model nieużyty, a wersje pliku ze stanem „Błąd”.

## 5. Operacja i domyślny cel zadania

Kod: [purposes.rs](../../tentaflow-core/src/compliance/governance/jobs/purposes.rs). Jedno zadanie może mieć wiele operacji. Zadanie nosi nazwę tej, dla której je zlecono, a pozostałe widać na jego karcie. Gdy najwyższą rangę ma kilka operacji, decyduje najwcześniejsza.

| Ranga | Operacje |
| --- | --- |
| Zasadnicze | Odpowiedź w czacie, tworzenie i analiza obrazu, klasyfikacja pliku, trening i każda operacja spoza wierszy poniżej |
| Zmiana postaci danych | Transkrypcja, synteza mowy, odczyt i analiza dokumentu, odczyt tekstu z obrazu |
| Przygotowanie danych | Wektoryzacja, sortowanie wyników, OCR w klasyfikacji, praca z grafem wiedzy, streszczenie, wykrywanie mowy na spotkaniu, a w zapisach sprzed usunięcia tej funkcji także rozpoznawanie mówiącego po głosie |
| Ochrona danych | Wykrycie, pseudonimizacja, anonimizacja |
| Kontrole Core | Ochrona wejścia, kontrola odpowiedzi |

**Cel.** Zadanie dostaje regułę swojej operacji w brzmieniu zatwierdzonym w chwili jej pierwszej próby. Reguła operacji pomocniczej nie zastępuje brakującej reguły operacji zasadniczej. Gdy zatwierdzone reguły operacji zasadniczych lub zmieniających postać danych podają różne cele albo odwołania, zadanie zostaje bez celu, trafia do „Do uzupełnienia”, a karta podaje powód. Po ręcznej zmianie cel i odwołanie nie są nadpisywane.

**Dane osobowe.** Oznaczenie zadania wynika z ocen dokładnie tych wersji, które dostały jego wywołania. Kod: [marks.rs](../../tentaflow-core/src/compliance/governance/jobs/marks.rs).

| Sytuacja | Oznaczenie zadania |
| --- | --- |
| Ocena „dane osobowe” istniała przed wywołaniem | „Tak” od początku |
| Powstała w trakcie wywołania lub po nim, także po błędzie | „Tak”, źródło „Metadane użytej wersji”, na karcie data oceny |
| Weryfikator potwierdził dane osobowe później | Jak wyżej, również gdy wcześniej było „Nie” |
| Weryfikator wykluczył dane przed wywołaniem, a detektor wskazał kategorię, której to wykluczenie nie objęło | „Tak”, także gdy wykrycie jest starsze i dotarło później z innego węzła |
| Weryfikator wykluczył dane przed wywołaniem, a detektor wskazał ponownie tę samą kategorię | Bez zmian. Osoba już ją sprawdziła. |
| Weryfikator potwierdził dane przed wywołaniem, ale detektor węzła bez łączności jeszcze o tym nie wiedział i zapisał później „nie wykryto” | „Tak”, bo detektor nie uchyla decyzji osoby |
| Późniejsza ocena „brak danych” lub wykluczenie | Bez zmian. „Tak” zdejmuje tylko osoba z prawem Korekta, a „Nie ustalono” nie przechodzi samo w „Nie”. |
| Osoba zmieniła oznaczenie zadania | Bez zmian. Samo dopisanie celu nie jest taką decyzją. |
| Ocena innej wersji tego samego pliku | Bez zmian |

Uzupełnienie nie zmienia zapisu próby: zostaje w nim ocena znana przy wywołaniu albo jej brak. Nie dodaje też celu ani odwołania i nie trafia do zapisanej historii zmian. Karta wylicza je z ocen, a CSV podaje datę oceny w ostatniej kolumnie `personal_assessed_at`. Każdy węzeł dochodzi do tego samego wyniku bez względu na kolejność odebranych zmian.

**Edycja zadania.** Polecenie zapisu niesie oznaczenie, cel i odwołanie w brzmieniu, z którym otwarto formularz. Węzeł porównuje je z bieżącym stanem w tej samej transakcji, w której zapisuje zmianę. Każda różnica daje konflikt, także przy prawie Korekta i uzasadnieniu. Numer zmiany nie wystarcza, bo liczy tylko ręczne wpisy, a oznaczenie i domyślny cel mogą się zmienić bez nich.

**Która ocena obowiązuje.** Wersja może mieć wiele ocen i żadna nie jest zmieniana ani usuwana. O bieżącej decyduje jedna reguła. Korzystają z niej lista i karta w Katalogu, automatyczna klasyfikacja, ewidencja wywołań, kontrola treningu i ekran S3. Kod: `STANDING` w [catalog.rs](../../tentaflow-core/src/compliance/governance/catalog.rs).

1. **Najnowsza decyzja osoby** jest ważniejsza niż każdy wynik automatu, bez względu na to, kiedy ten wynik powstał i kiedy dotarł. „Potwierdzono” obowiązuje do następnej decyzji osoby.
2. **Wykluczenie ustępuje wykryciu**, jeśli detektor wskazał kategorię, której osoba nie wykluczyła. Czas nie ma tu znaczenia: węzeł bez łączności mógł znaleźć dane wcześniej, a osoba tego nie widziała.
3. **Bez decyzji osoby** obowiązuje najnowszy wynik automatu, więc nowszy detektor może poprawić starszy.

Wykluczenie zapisuje kategorie ze wszystkich ocen tej wersji, bo osoba widzi je na karcie. Karta pokazuje je jako „Kategorie wykluczone po sprawdzeniu”. Jeśli między otwarciem karty a zapisem zmieni się bieżąca ocena albo przybędzie nowa kategoria, zapis kończy się konfliktem i trzeba obejrzeć wpis jeszcze raz.

| Oceny jednej wersji, z dowolnych węzłów i w dowolnej kolejności | Bieżąca ocena | Trening na kopii |
| --- | --- | --- |
| „Potwierdzono”, potem „Nie wykryto”, brak wyniku albo błąd detektora | „Potwierdzono” | Zatrzymany |
| „Potwierdzono”, potem wykluczenie przez osobę | „Wykluczono” | Dozwolony |
| Wykluczenie, potem „Nie wykryto” albo brak wyniku | „Wykluczono” | Dozwolony |
| Wykluczenie i wykrycie nowej kategorii, wcześniejsze lub późniejsze | „Wykryto” | Zatrzymany do ponownej decyzji osoby |
| Wykluczenie i ponowne wykrycie kategorii, którą osoba już wykluczyła | „Wykluczono” | Dozwolony |
| Tylko wyniki automatu | Najnowszy | Dozwolony przy „Nie wykryto” |

**Praca bez łączności.** Reguła patrzy tylko na zapisane oceny, więc po wymianie danych wszystkie węzły z tym samym zestawem ocen wskazują tę samą. Kolejność odbioru niczego nie zmienia. Nowa ocena dostaje czas późniejszy niż oceny już znane na węźle, także gdy jego zegar się spóźnia. Zostaje jeden przypadek do sprawdzenia przez ludzi: gdy dwie osoby na rozłączonych węzłach zdecydują inaczej, obowiązuje decyzja z późniejszą datą, a obie są w historii.

**Bez powtarzania pracy.** Po decyzji osoby detektor nie czyta tej wersji ponownie sam z siebie, także po zmianie zestawu reguł. Gdy treść sprawdzi inna funkcja, na przykład czat, jej wynik trafia do ocen tylko wtedy, gdy wskazuje nową kategorię w wersji bez potwierdzenia. Zapis wywołania zostaje w ewidencji zawsze.

**Skąd bierze się nazwa operacji.** Nadaje ją kod, który zleca pracę, a nie treść promptu, model ani metadane klienta. Bloki `vision_parse`, `vision_parse_pages` i `document_parse` oraz odczyt dokumentu przez dodatek zapisują „Odczyt dokumentu”. Bloki OCR, układu strony i tabel zapisują „Analizę dokumentu”. Streszczenia plików, zbiorcze podsumowanie na żądanie agenta i notatki bota spotkań zapisują „Tworzenie streszczenia”. Lista w „Domyślnych celach zadań” używa tych samych nazw. Ogólny blok rozmowy z modelem wizyjnym pozostaje odpowiedzią w czacie, bo jego zadanie określa tylko prompt.

**Próby do odbioru.** Dla kanału „Czat” ustawić różne reguły dla pseudonimizacji i odpowiedzi w czacie. Przepływ z blokiem ochrony i modelem ma dostać regułę czatu, a sam blok regułę pseudonimizacji. Dodać do przepływu tworzenie obrazu z inną regułą: brak celu i wpis w „Do uzupełnienia”. Porównać kartę zadania na drugim węźle.
