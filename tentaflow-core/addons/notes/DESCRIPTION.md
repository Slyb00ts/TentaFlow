# Notatki

Notatki to addon do szybkiego notowania z lokalna analiza tresci. Obszar
roboczy na pelnym ekranie: pasek boczny z widokami, folderami, tagami
i lista notatek, karty notatek w srodku, panel kontekstu po prawej. Tresc
pisze sie we wspolnym edytorze tekstu sformatowanego, w ktorym kilka osob
moze edytowac te sama notatke naraz. Cala tresc zostaje na wlasnej
infrastrukturze.

## Obszar roboczy

- **Karty** - kazda otwarta notatka ma karte; obok stale sa karty Szukaj
  i Graf. Karty, aktywna karta, szerokosci i stan paneli zapamietuje
  przegladarka (bez tresci notatek), wiec przeladowanie wraca do tej samej
  notatki. Klawisze strzalek, Home/End i Enter przelaczaja karty.
- **Pasek boczny** - widoki Wszystkie / Przypiete / Moje / Udostepnione mi /
  Kosz z licznikami, drzewo folderow, lista tagow i lista notatek z filtrem
  i sortowaniem (ostatnio zmienione, utworzone, tytul). Lista moze stac pod
  nawigacja albo obok niej. Wybor widoku, folderu, tagu, filtr i sortowanie
  dzialaja lokalnie w przegladarce, bez zapytania do serwera.
- **Lista per uzytkownik** - kazdy widzi notatki, ktore moze czytac, plus
  wlasne notatki w koszu. Zmiany (wlasne, innych osob, z innych wezlow)
  dochodza do otwartych kart bez przeladowania; ponowne otwarcie dostaje
  tylko brakujace zmiany. Notatka, do ktorej odebrano dostep, znika z listy.
- **Panel kontekstu** - powiazania wychodzace i przychodzace (wiki-linki),
  spis tresci z naglowkow markdownu, wlasciwosci (wlasciciel, zakres,
  folder, tagi) oraz automatyczne powiazania z analizy.
- **Edytor** - tytul i tresc to jeden wspolny dokument notatki, ktory
  utrzymuje Core. Kazdy znak trafia do dokumentu od razu, bez przyciskow
  zapisu i bez konfliktow wersji: zmiany wielu osob lacza sie, widac ich
  kursory. Pasek formatowania, tryby wizualny / zrodlo markdown / czytanie
  (zapamietywany w przegladarce) i stan zapisu na pasku stanu edytora.
  Edycje dostaje wlasciciel i osoby z udzialem "Edycja"; pozostali czytelnicy
  widza notatke tylko do odczytu.
- **Tryby** - karta Szukaj (Slowa albo Znaczenie), karta Graf, tryb skupienia
  (chowa panele, Escape wraca). Skroty: `Ctrl/Cmd+\` pasek boczny,
  `Ctrl/Cmd+Shift+\` panel kontekstu.

## Foldery i kosz

- Drzewo folderow per wlasciciel; w folderze leza tylko jego notatki
  (cudze sa w widoku Udostepnione mi). Nowy folder, podfolder, zmiana nazwy,
  przeniesienie (odmowa, gdy cel lezy wewnatrz przenoszonego folderu),
  przeniesienie notatki. Usuniecie folderu przenosi go razem z podfolderami
  i notatkami do kosza.
- Do kosza przenosi tylko wlasciciel, po potwierdzeniu. Notatka w koszu
  znika u odbiorcow udostepnienia. Przywrocenie przywraca tez foldery na jej
  sciezce. Kosz czysci sie sam po 30 dniach; "Usun trwale" i "Oproznij kosz"
  (zadanie w tle z postepem) zostawiaja pusty nagrobek notatki zamiast
  tresci.

## Tagi

Tag to `#tag` w tresci albo tag jawny dodany przyciskiem (`props_json`).
Lista tagow i liczniki liczy przegladarka z listy notatek; tag bez notatek
znika. Zmiana nazwy (do istniejacego tagu = scalenie) i usuniecie tagu to
zadania w tle z postepem: przepisuja `#tag` w tresci i tagi jawne notatek
uzytkownika jako wlasciciela.

## Wiki-linki

`[[Tytul]]`, `[[Tytul#Naglowek]]`, `[[Tytul|etykieta]]` (poza blokami kodu).
Edytor podpowiada tytuly po wpisaniu `[[` z listy notatek w przegladarce.
Cel jest rozwiazywany osobno dla kazdego czytelnika: tylko notatki, ktore
moze czytac, najpierw wlasne, potem najnowsze. Link do notatki niewidocznej
wyglada jak link do nieistniejacej; klikniecie takiego linku tworzy nowa
notatke z tym tytulem. Dawny tytul zostaje aliasem, wiec stare linki dzialaja
po zmianie tytulu. Klikniecie linku w edytorze pokazuje na pasku stanu
przycisk "Otworz" (albo "Utworz", gdy takiej notatki nie ma), ktory otwiera
cel w nowej karcie; linki otwiera sie tez z panelu kontekstu.

## Wyszukiwanie

- **Slowa (pelnotekstowe)** - SQLite FTS5 po tytule, tresci i tagach; dopasowanie
  po poczatku slowa ("umow" znajduje "umowa", "umowy"), bez znakow
  diakrytycznych, takze `l` dla `ł` ("lodz" znajduje "Łódź"). Do 50 wynikow
  z wyroznionym fragmentem, tylko notatki z prawem odczytu, bez kosza.
- **Znaczenie** - wyszukiwanie hybrydowe: embeddingi zapytania (k-NN po
  chunkach) + wedrowka po grafie encji, fuzja RRF, kazdy kandydat przechodzi
  ACL przed rankingiem. Nad wynikami streamowana synteza LLM (alias
  `notes-llm`) z chipami zrodel; bez podpietych aliasow - fallback tekstowy.
- **Paleta** `Ctrl/Cmd+K` - notatki, foldery i tagi z lokalnej listy od razu,
  komendy (nowa notatka, Szukaj, Graf, panele, tryb skupienia), a nizej
  wyniki wyszukiwania pelnotekstowego z serwera.

## Dane

- `notes` - wiersz notatki: wlasciciel, folder, przypiecie, tagi jawne, kosz
  (`deleted_at`) i nagrobek (`purged_at`). Kazde pole ma stempel ostatniego
  zapisu (czas + wezel), wiec wezly zbiegaja sie niezaleznie od kolejnosci
  zapisow. Tytul i tresc nie leza w tym wierszu.
- `note_updates` - dokument notatki (tytul i tresc) jako replikowane zmiany
  wspolnego edytora; Core laczy je w jeden stan na kazdym wezle.
- `folders`, `note_title_aliases`, `note_purges` - drzewo folderow, dawne
  tytuly, zadania trwalego usuniecia.
- `note_shares` - zakresy dostepu: prywatna, udostepniona uzytkownikowi,
  grupie albo calej organizacji (odczyt / edycja). Kazda sciezka odczytu
  i zapisu przechodzi przez ten ACL.
- Tabele lokalne wezla (`[[local_table]]`, nie replikowane, kazdy wezel
  liczy je sam): `note_view` (tytul i tresc markdown, ktore wezel ostatnio
  zbudowal z dokumentu; czytaja je lista, wyszukiwanie, analiza i narzedzia),
  indeks tagow `note_tags`, `note_wikilinks`, FTS
  (`note_fts`, `note_fts_keys`), zegar i dziennik rozsylki zmian do list,
  szkice nowych notatek, id wezla.
- `entities`, `note_entities`, `note_links`, `entity_merge_log` - auto-graf
  powiazan; `analysis_queue`, `merge_suggestions`, `note_chunks`,
  `vector_outbox` - stan pipeline'u analizy.

## Auto-graf powiazan

Po zapisie notatka trafia do `analysis_queue` (debounce 3 s - pisanie nigdy
nie czeka na model). Kolejke oproznia wylacznie tick uslugi addonu; klikniecie
w panelu nigdy nie uruchamia analizy:

- tnie tresc na chunki (~512 tokenow, overlap) i embeduje je do przestrzeni
  wektorowej `notes` (alias `notes-embeddings`),
- ekstrahuje encje (person / company / project / topic) LLM-em przez alias
  `notes-llm` (wymuszony JSON, grounding w tekscie zrodlowym),
- laczy notatki: `similar` (k-NN po chunkach, prog 0.55) i `entity`
  (wspolne encje kanoniczne) w `note_links`,
- usuwa nieaktualne wektory przez trwaly `vector_outbox` (takze dla notatek
  w koszu),
- scala duplikaty encji: podobienstwo nazw >= 0.95 przy tym samym typie
  auto-merge (odwracalny przez `entity_merge_log`), pasmo 0.80-0.95 to otwarta
  sugestia w `merge_suggestions` (Scal / Odrzuc, scalenie mozna cofnac).

Karta Graf rysuje interaktywny graf notatek i encji z filtrami zakresu,
typow, progu wagi i glebokosci; "Otworz notatke" otwiera ja w karcie.

## Dyktowanie

Edytor ma przycisk dyktowania, gdy alias `notes-stt` jest podpiety do
dzialajacego modelu i notatke mozna edytowac. Nagranie i transkrypcje
obsluguje Core (uprawnienia `audio.capture` i `stt`); tekst trafia do
dokumentu w miejscu kursora, jak pisanie. Addon nie widzi nagran.

## Udostepnianie

Okno "Udostepnij notatke" (tylko wlasciciel): wyszukiwarka osob i grup,
poziom dostepu Odczyt / Edycja per wpis, przelacznik "cala organizacja -
tylko odczyt". Podmioty sa sprawdzane w katalogu; kazdy udzial zapisuje sie
jako stemplowany wpis, a cofniecie jako nagrobek, wiec rownolegla zmiana na
innym wezle nie wskrzesza cofnietego dostepu. Odbiorca widzi notatke od razu,
bez przyjmowania. Komu odebrano dostep albo prawo edycji, temu otwarty edytor
sie zamyka i po ponownym otwarciu dostaje to, co mu wolno. Notatka w koszu
jest tylko do odczytu dla wszystkich, ktorzy mogli ja czytac, takze dla
wlasciciela; Core pyta addon (eksport `on_collab_access`), kto moze otworzyc
dokument, po kazdej zmianie, ktora mogla zmienic dostep.

## Bloki flow i narzedzia LLM

`blocks.json` rejestruje bloki `notes.search`, `notes.create`, `notes.append`
i `notes.get_related` (FlowEnvelope, payload Json). Te same handlery sa
narzedziami LLM: `search_notes` (wyniki znaczeniowe i slowne laczone RRF,
zakresy all / mine / shared / group / org), `create_note` (tagi
jawne, notatka w katalogu glownym), `append_note` (dopisanie na koncu
dokumentu notatki; rownolegla edycja w edytorze nie ginie), `get_related_notes`. Kazda
sciezka dziala w kontekscie uzytkownika wykonujacego flow i przechodzi przez
ACL.
