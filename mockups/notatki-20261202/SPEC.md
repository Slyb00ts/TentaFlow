# Notatki 2.0 - mockupy (2026-12-02) - kontrakt budowy

Nowa aplikacja **Notatki** (addon `tentaflow-core/addons/notes`) zaprojektowana od zera. Plan:
`docs/NOTATKI_PLAN.md`. Zestaw zastępuje `mockups/notes-20260709/` (nie ruszać, zostaje jako historia).

Kontrakt wizualny jest ten sam co `mockups/chat-20261024/` i `mockups/tentaquant-20260903/`:
`shared/styles.css` to dosłowna kopia ich tokenów i shella (sidebar, `.btn`, `.chip`, `.segmented`,
`.search-box`, `.window`, `.screen-header`). Pełna wysokość okna wzorem
`mockups/code-studio-20260814/shared/BUILD_CONTRACT.md` (punkt 4 i "Pułapki"). Responsywność przez
container queries na `.screen-frame` wzorem `chat-20261024/shared/chat.css`.

## Trzy zasady zestawu

1. **Nic, co dzieje się tylko na ekranie, nie czeka.** Zakładka, panel, zaznaczenie, filtr listy, paleta,
   przełączenie notatki - reakcja w tej samej klatce, bez sztucznych opóźnień i bez wskaźników ładowania.
   Jedyne rzeczy rozłożone w czasie to deterministyczne scenariusze (dyktowanie, odpowiedź modelu).
2. **Cały ekran pracuje.** Obszar roboczy zajmuje całą przestrzeń obok paska aplikacji, bez marginesów
   zewnętrznych i bez przewijania strony; przewijają się tylko lista, treść notatki i panel kontekstu.
3. **Markdown jest pod spodem, nie na wierzchu.** Użytkownik widzi sformatowany tekst i pasek narzędzi;
   źródło jest dostępne jednym przełącznikiem.

## Pliki

```
mockups/notatki-20261202/
  SPEC.md                     <- ten plik
  index.html                  <- spis ekranów z parametrami scen (wzór: chat-20261024/index.html)
  shared/styles.css           <- kopia chat-20261024/shared/styles.css (tokeny + shell) - NIE EDYTOWAĆ
  shared/notatki.css          <- obszar roboczy (górny pasek, panel boczny w dwóch układach, pasek ikon sidebara), lista, edytor, panel kontekstu, paleta, okna, powierzchnia .nt-float, breakpointy
  shared/notatki.js           <- zachowanie wspólne (window.NT): tryby i karty specjalne, panele, karty, lista, drzewko z akcjami, przeciąganie, paleta, menu, toasty, mini-graf, rozmiar ramki
  shared/data.js              <- dane przykładowe (window.NT_DATA): notatki, foldery, tagi, osoby, projekty + generatory
  shared/sprite.js            <- sprite ikon wstrzykiwany po <body> (wzór: chat-20261024/shared/sprite.js)
  shared/graf.js              <- silnik grafu WebGL2 + worker układu + generator grafu (N04); mini-grafy to małe płótna 2D z notatki.js
  shared/graf-harness.html    <- stanowisko testowe silnika grafu (skala, czas klatki, wyszukiwanie, filtry); nie jest ekranem
  shared/n02.css, n02.js      <- działający edytor (window.N2): historia cofania, formatowanie, menu "/" i "[[", tabele, obrazy; używa go też N03
  shared/n03.css, n03.js      <- dok dyktowania i stały scenariusz transkrypcji
  shared/n04.css, n04.js      <- powiązanie silnika grafu z obszarem roboczym: filtry, wyszukiwanie, szczegóły, oś czasu
  shared/n05.css, n05.js      <- karta Szukaj: poziom natychmiastowy, wyniki, filtry, zakres "Moje | Moje i udostępnione", odpowiedź z przypisami
  shared/n06.css, n06.js      <- okno udostępniania, "Udostępnione mi" (znacznik "Nowe", wiersz obecności), cudza notatka edytowana razem na żywo
  shared/n07.css, n07.js      <- podpięcie do projektu, zakładka Projekt (mosty), widok spoza projektu, scena bez addonu
  shared/n08.css, n08.js      <- oś wersji z autorami, porównanie bloków i słów, przywracanie, "Oznacz wersję", wspólna edycja na żywo (scenariusz NT.collab)
  shared/n09.css, n09.js      <- pusty start, kreator importu, offline (zmiany tylko w pamięci karty), indeksowanie, brak modelu, kosz
  shared/n10.css, n10.js      <- cztery ramki telefonu: arkusze, rysowana klawiatura, wyszukiwanie w grafie
  n01-obszar-roboczy.html     <- ekran referencyjny i wzorzec szkieletu: sidebar, górny pasek, drzewko, lista, edytor, panel kontekstu
  n02-edytor.html             <- edytor: formatowanie, tabela, obraz, menu "/", wiki-link, tryb źródła
  n03-dyktowanie.html         <- dyktowanie w edytorze
  n04-graf.html               <- graf: tysiące węzłów, wyszukiwanie, filtry, mosty do projektów
  n05-szukaj.html             <- paleta (Ctrl+K) i wyszukiwanie z odpowiedzią
  n06-udostepnianie.html      <- okno udostępniania, "Udostępnione mi", wspólna edycja cudzej notatki
  n07-projekt.html            <- podpięcie do projektu, mosty między notatką a wiedzą projektu
  n08-historia.html           <- historia wersji i wspólna edycja na żywo
  n09-stany.html              <- pusty start, import, offline, indeksowanie, kosz
  n10-telefon.html            <- układ telefonu (ramki 390 x 844)
```

Arkusze i skrypty wersjonowane (`?v=N`), wersja podbijana przy każdej zmianie i taka sama we wszystkich plikach
HTML. Stan końcowy (wszystkie ekrany): `styles.css?v=1`, `sprite.js?v=2`, `data.js?v=6`, `notatki.css?v=7`, `notatki.js?v=7`.

## Szkielet każdego ekranu (kopiować dosłownie)

```html
<!DOCTYPE html>
<html lang="pl">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>TentaFlow - Notatki · <Nazwa ekranu> (Nxx)</title>
<link href="https://fonts.googleapis.com/css2?family=Manrope:wght@400;500;600;700;800&family=JetBrains+Mono:wght@500;700&display=swap" rel="stylesheet">
<link rel="stylesheet" href="shared/styles.css?v=1">
<link rel="stylesheet" href="shared/notatki.css?v=1">
<style>/* tylko style TEGO ekranu */</style>
</head>
<body class="nt-page">
<script src="shared/sprite.js?v=1"></script>
<section class="screen">
  <div class="screen-header">
    <span class="num">N01</span><h2>Obszar roboczy</h2>
    <div class="desc">Jedno zdanie: co pokazuje ekran.</div>
    <!-- tylko mockup: przełącznik ramki Desktop / Telefon 390 oraz przełączniki stanów ekranu -->
  </div>
  <div class="screen-frame">
    <div class="app">
      <div class="mobile-bar">…</div><div class="nav-scrim"></div>
      <aside class="sidebar">… sidebar TentaFlow (znak, nazwa, przycisk zwijania, pozycje z podpowiedziami),
           aktywna pozycja "Notatki" (ikona #i-note) …</aside>
      <main class="main">
        <div class="nt-shell" data-mode="notatki" data-side="open" data-ctx="open" data-side-layout="stacked">
          <aside class="nt-side">…</aside>
          <section class="nt-work"><div class="nt-tabs">… górny pasek …</div> … panele trybów …</section>
          <aside class="nt-ctx">…</aside>
          <nav class="nt-modebar">… tylko telefon: dolny pasek trybów …</nav>
        </div>
      </main>
      <!-- okno = .window-backdrop jako OSTATNIE dziecko .app -->
    </div>
  </div>
</section>
<script src="shared/data.js?v=1"></script>
<script src="shared/notatki.js?v=1"></script>
</body>
</html>
```

Sidebar TentaFlow jak w `tentaquant-20260903/SPEC.md` ("Sidebar"), z pozycją **Notatki** w sekcji
Aplikacje (aktywna) obok Projektów. Zalogowana: **Anna Kowalska (AK)**. Sidebar zwija się do paska ikon
(około 56 px: znak, ikony z podpowiedziami, awatar). Przycisk zwijania (`data-nt-toggle="nav"`) jest
**w samym sidebarze**, przy logo: to kontrolka całej platformy, nie Notatek, więc nie ma jej na górnym
pasku Notatek ani w ich menu. Stan (`.app[data-nt-nav="expanded|collapsed"]`) siedzi w jednym kluczu
platformy `tentaflow.sidebar`. Wzorzec znaczników sidebara (znak `.nt-nav-mark`, etykiety w
`.nt-nav-text`, `data-tip` na pozycjach) jest w `n01-obszar-roboczy.html`; `styles.css` zostaje bez zmian.

Pełna wysokość: `html, body.nt-page { height: 100%; overflow: hidden }`, łańcuch
`.screen -> .screen-frame -> .app -> .main -> .nt-shell` z `flex: 1; min-height: 0`; `.main` bez paddingu.
Nagłówek `.screen-header` zostaje nad ramką (niski, jeden wiersz) i znika poniżej 900 px.

## Układ obszaru roboczego

```
| sidebar TentaFlow 240 albo 56 | panel boczny 288 (albo 220 + 300) | praca (1fr) | kontekst 312 |
```

Nie ma pionowego paska trybów. Jego funkcje są na górnym pasku strefy pracy i w sekcji Widoki.

| Strefa | Klasa | Zawartość |
|---|---|---|
| Panel boczny | `.nt-side` | zależny od trybu. Notatki (`.nt-browse`): nagłówek (tytuł, "Nowa notatka", przełącznik układu, zwiń), sekcje zwijane Widoki / Foldery / Tagi / Projekty z akcjami w nagłówkach sekcji, lista notatek bieżącego zakresu z polem "Filtruj". Graf: legenda. Szukaj: filtry i zakres. Panele innych trybów mają w nagłówku "Wróć do drzewka". |
| Praca | `.nt-work` | górny pasek `.nt-tabs` (zawsze widoczny, także w trybach Szukaj i Graf), pod nim panel trybu: nagłówek notatki, pasek narzędzi, treść, pasek stanu; w trybie Graf płótno; w trybie Szukaj wyniki. |
| Kontekst | `.nt-ctx` | zakładki Powiązania / Spis treści / Graf / Info; w nagłówku przycisk panelu (ikona `panel-right`). |
| Dolny pasek | `.nt-modebar` | tylko telefon: Notatki, Szukaj, Graf, Dla mnie, Nowa. |

**Górny pasek** (`.nt-tabs`, pierwsze dziecko `.nt-work`), od lewej: przycisk szuflady sidebara (tylko
poniżej 1023 px), "wróć" (tylko telefon), przycisk panelu bocznego (tylko gdy panel jest zwinięty),
karty, "+"; od prawej strony: lupa (paleta), a obok niej WYŁĄCZNIE Graf, Tryb skupienia, Ustawienia
oraz przycisk panelu kontekstu (tylko gdy panel jest zwinięty, skrajnie z prawej). Nie ma tu przycisków
"Notatki", "Udostępnione mi" ani "Kosz": te widoki otwiera się z sekcji Widoki w drzewku.

**Przyciski paneli są lustrzane.** Panel otwarty ma przycisk we własnym nagłówku (`panel-left` z lewej,
`panel-right` z prawej, "Zwiń panel boczny" / "Zwiń panel kontekstu" ze skrótem), panel zwinięty ma ten
sam przycisk na odpowiednim końcu górnego paska ("Pokaż panel …"). Nagłówek notatki nie ma przycisku
kontekstu.

**Karty specjalne.** Szukaj i Graf otwierają się jako karty (ikona + tytuł, zamykane, najwyżej jedna
każdego rodzaju; identyfikatory `@szukaj`, `@graf`). Aktywacja takiej karty ustawia `data-mode` na
`szukaj` / `graf`, aktywacja karty notatki na `notatki`. `data-mode` i panele `[data-pane]` zostają
mechanizmem wewnętrznym. Graf otwiera przycisk na górnym pasku, Szukaj paleta ("Szukaj w treści",
"Przejdź do: Szukaj"); na telefonie oba są w dolnym pasku.

**Dwa układy panelu bocznego** (przycisk w nagłówku panelu, zapamiętany): "Lista pod drzewkiem"
(`data-side-layout="stacked"`) i "Lista obok drzewka" (`columns`: drzewko | lista, każda kolumna z własnym
uchwytem, domyślnie 220 + 300). Gdy przy dwóch kolumnach edytor miałby mniej niż 520 px, układ sam wraca
do listy pod drzewkiem i wraca do kolumn, gdy miejsce się znajdzie (preferencja zostaje). Przy 1440 px
dwie kolumny mieszczą się ze zwiniętym kontekstem albo zwiniętym sidebarem: wybranie układu z przycisku
zwija wtedy kontekst (toast z "Cofnij").

**Nagłówek notatki** ma dwa wiersze: tytuł z przypięciem po prawej na wysokości tytułu oraz JEDEN wiersz
meta (autor, obecni w notatce, stan zapisu, odbiorcy + "Udostępnij", projekt, folder jako mały znacznik,
tagi, "⋯"). Nie ma wiersza ścieżki. Klik w znacznik folderu pokazuje folder w drzewku. Gdy wiersz meta się
nie mieści, oddaje kolejno: nazwisko autora (zostaje awatar), ścieżkę nadrzędną folderu, tagi od końca (pod
"+N"), obecnych poza pierwszym (pod "+N"), napis przycisku "Udostępnij", słowa "Zapisano", awatary odbiorców;
zawija się dopiero w bardzo wąskim edytorze i na telefonie. Słowa "Zapisywanie" i "Offline - ..." zostają
zawsze (wtedy wiersz zawija się wcześniej).

**Pasek narzędzi.** W wierszu: cofnij/ponów | styl akapitu | rozmiar | pogrubienie, kursywa, podkreślenie |
lista punktowana, numerowana, zadań | link, obraz, tabela | mikrofon | "więcej". Przekreślenie, wyróżnienie,
kolor, wcięcia, link do notatki, blok wyróżniony i linia są tylko w "więcej" (`data-pri="more"`) i w menu
ukośnika. Progi są dwa: poniżej 520 px szerokości strefy pracy do "więcej" przechodzą listy
(`data-pri="2"`), poniżej 440 px wstawianie (`data-pri="1"`); poniżej 664 px pasek jest zwarty.

Stan układu to atrybuty na `.nt-shell`: `data-mode` (`notatki|szukaj|graf|udostepnione|kosz`),
`data-side` (`open|closed`), `data-ctx` (`open|closed`), `data-focus` (`on|off`), `data-side-layout`
(`stacked|columns`), oraz `data-nt-nav` na `.app`. Wartości startowe są w HTML. Szerokości w zmiennych
`--nt-side`, `--nt-ctx`, `--nt-tree`, `--nt-list`; każdy uchwyt przeciąga się myszą (dwuklik przywraca
domyślną), a każda zmiana zapisuje się w `localStorage`:

| Klucz | Zakres | Zawartość |
|---|---|---|
| `tentaflow.sidebar` | cała platforma | `expanded` albo `collapsed` (zwykły tekst) |
| `nt.sideLayout` | wszystkie ekrany Notatek | `stacked` albo `columns` |
| `nt.widths` | wszystkie ekrany Notatek | `{side, ctx, nav, tree, list}`: panel boczny, kontekst, podział drzewko / lista w pionie, kolumna drzewka, kolumna listy |
| `nt.ui.<ekran>` | jeden ekran | `{side, ctx, tabs, active, tab, ctxTab, scope, sort, sections, tree}`: zwinięcie paneli, karty, zakładka kontekstu, zakres i sortowanie listy, zwinięte sekcje i gałęzie drzewka |

"Przywróć układ" (i `?reset=1`) czyści wszystkie cztery, razem z sidebarem.

Progi (container queries na `.screen-frame`): poniżej 1320 px kontekst startuje zwinięty i otwiera się
jako nakładka z prawej; poniżej 1023 px sidebar TentaFlow staje się szufladą (zawsze pełnej szerokości);
poniżej 860 px panel boczny jest szufladą; poniżej 720 px układ telefonu (jedna strefa naraz, dolny pasek
trybów).

Tryb skupienia (`data-focus="on"`): znikają górny pasek, panel boczny, kontekst i sidebar TentaFlow,
zostaje treść o szerokości czytania i cienki pasek z tytułem; `Esc` wychodzi.

## Tokeny i typografia zestawu (`shared/notatki.css`)

```css
--nt-side: 288px; --nt-ctx: 312px; --nt-tree: 220px; --nt-list: 300px; --nt-navbar: 56px; --nt-prose: 760px;
/* osoby we wspólnie edytowanej notatce: stała paleta, jeden kolor na osobę (pierścień obecności, kursor, zaznaczenie) */
--nt-c1: #38bdf8; --nt-c2: #34d399; --nt-c3: #fbbf24; --nt-c4: #f472b6; --nt-c5: #a78bfa; --nt-c6: #fb7185;
/* jedna powierzchnia elementów pływających */
--nt-float-bg: color-mix(in srgb, var(--bg-card) 96%, transparent); --nt-float-blur: blur(18px) saturate(1.3);
--nt-float-border: var(--border-hover); --nt-float-shadow: var(--shadow-lg);
--ease: cubic-bezier(.32,.72,0,1); --ease-emph: cubic-bezier(.16,1,.3,1); --ease-exit: cubic-bezier(.7,0,.84,0);
--dur-fast: 120ms; --dur: 200ms; --dur-slow: 300ms;
/* rodzaje węzłów i znaczników */
--k-note: #818cf8; --k-person: #60a5fa; --k-org: #f59e0b; --k-topic: #34d399; --k-project: #2dd4bf; --k-tag: #f472b6;
```

- Kolory wyłącznie z tokenów `styles.css` i powyższych; żadnych nowych wartości hex w plikach ekranów.
- Interfejs 13 px; treść notatki (proza) 15 px / 1.7, szerokość do `--nt-prose`, wyśrodkowana; tytuł
  notatki 28 px / 800; nagłówki w treści 22 / 18 / 15 px. W `notatki.css` nie ma rozmiarów połówkowych
  (11.5, 12.5); minimum 11 px, etykiety nadrzędne 10 px wersalikami.
- Powierzchnia tekstu jest matowa (`--bg` / `--bg-2`), bez rozmycia tła. Szkło (`backdrop-filter`) wolno
  tylko na elementach pływających: paleta, dok dyktowania, karty podglądu, menu.
- **Elementy pływające muszą być czytelne nad gęstym tekstem.** Każdy (menu, lista wyboru, "więcej" paska
  narzędzi, karta podglądu, paleta, podpowiedź, toast, popover) ma tę samą powierzchnię: klasa `.nt-float`
  albo tokeny `--nt-float-*` (tło około 96% `--bg-card`, rozmycie 18 px, ramka 1 px, duży cień). Ekrany nie
  definiują własnych półprzezroczystych teł dla elementów pływających.
- Akcent interfejsu to indygo `--accent-1`; lila `--accent-2` tylko w gradiencie marki.

## Ruch

- Animujemy wyłącznie `opacity`, `transform` i kolor. Nigdy szerokości ani wysokości: panel zmienia
  rozmiar natychmiast, a jego zawartość wjeżdża (`translateX(8px)` + `opacity`, 120 ms).
- Czasy: 120 ms (najechanie, zaznaczenie, zakładka), 200 ms (panel, menu, karta podglądu), 300 ms (okno,
  paleta: `scale(.97)->1` + `opacity`, krzywa `--ease-emph`).
- Przełączenie notatki: treść pojawia się od razu, z jednym krótkim `opacity .6->1` (120 ms). Bez
  szkieletów i bez kręciołków.
- Nic nie miga w nieskończoność poza wskaźnikami "w toku" (nagrywanie, zapisywanie, indeksowanie).
- Każdy `@keyframes` ma odpowiednik w `@media (prefers-reduced-motion: reduce)`, który kończy animację
  w stanie spoczynku; scenariusze przechodzą wtedy od razu do wyniku.

## Zachowanie wspólne (`shared/notatki.js`) - działa na każdym ekranie

| Co | Jak |
|---|---|
| Tryby | `[data-mode-set]` (Graf na górnym pasku, "Udostępnione mi" i "Kosz" w Widokach, dolny pasek telefonu) zmienia `data-mode`; panel boczny i strefa pracy przełączają się natychmiast. Szukaj i Graf otwierają przy tym swoją kartę specjalną |
| Panele | `Ctrl/Cmd+\` panel boczny, `Ctrl/Cmd+Shift+\` kontekst, przycisk skupienia na górnym pasku (wyjście `Esc`); przyciski paneli lustrzane (nagłówek panelu albo koniec górnego paska); uchwyty przeciągania, każda szerokość zapamiętana. `Ctrl/Cmd+B/I/U` należą do formatowania w edytorze, a `Ctrl+N`, `Ctrl+P`, `Ctrl+W` zabiera przeglądarka - nie używać |
| Lista notatek | wirtualizowana (renderuje tylko widoczne wiersze, działa płynnie dla 2 400+ pozycji z `data.js`); pole "Filtruj" zawęża lokalnie przy każdym znaku; sortowanie w menu; strzałki góra/dół + Enter |
| Sidebar TentaFlow | przycisk w sidebarze zwija go do paska ikon z podpowiedziami; animuje się tylko `opacity` / `transform` zawartości; stan w kluczu platformy `tentaflow.sidebar` |
| Układ panelu bocznego | przycisk w nagłówku panelu przełącza "Lista pod drzewkiem" / "Lista obok drzewka"; zapamiętany (`nt.sideLayout`), z automatycznym powrotem do listy pod drzewkiem, gdy edytor miałby mniej niż 520 px |
| Otwieranie z listy | klik = otwórz w bieżącej karcie; `Ctrl/Cmd`+klik albo środkowy przycisk = nowa karta; karty zamykane krzyżykiem albo środkowym przyciskiem; aktywna karta zapamiętana |
| Linki do notatek | wiki-link, karta powiązania, notatka podobna, węzeł mini-grafu, karta podglądu: ZAWSZE nowa karta, od razu aktywna; jeśli notatka ma już kartę, aktywuje się tamta. Link nigdy nie podmienia bieżącej karty |
| Drzewko | "+" przy Folderach tworzy folder w miejscu (Enter zatwierdza, Esc anuluje, pod zaznaczonym folderem); wiersz folderu ma "⋯" i menu kontekstowe: Nowy podfolder, Zmień nazwę, Przenieś, Usuń (potwierdzenie, notatki przechodzą do folderu nadrzędnego, toast z "Cofnij"). "+" przy Tagach dodaje tag do otwartej notatki (popover z polem i podpowiedziami); znacznik tagu ma menu: Zmień nazwę we wszystkich notatkach, Scal z…, Usuń tag. Projekty mają podpowiedź, skąd się biorą |
| Przeciąganie | notatkę z listy upuszcza się na folder (przeniesienie, "Cofnij"), tag (dodanie tagu) albo projekt (podpięcie) |
| Tagi zakresu | po wybraniu folderu albo projektu nagłówek listy pokazuje tagi używane w tym zakresie jako szybkie filtry (`data-nt="list-tags"`) |
| Wiki-link | najechanie pokazuje kartę podglądu (tytuł, 3 linie, tagi) po 150 ms; klik otwiera notatkę w nowej karcie |
| Paleta | `Ctrl/Cmd+K` albo klik w pole szukania; filtruje tytuły i tagi przy każdym znaku (dopasowanie rozmyte, wyróżnione litery), sekcje: Notatki, Komendy, "Szukaj w treści"; strzałki, Enter, Esc |
| Menu i okna | `.tf-menu` pod przyciskiem "⋯"; okna `.window-backdrop`; Esc zamyka wierzchnią warstwę; wszystkie elementy pływające mają powierzchnię `.nt-float` |
| Toasty | prawy dolny róg, z "Cofnij" tam, gdzie akcja jest odwracalna (usunięcie, przeniesienie) |
| Rozmiar ramki | przełącznik Desktop / Telefon 390 w `.screen-header`, stan w `?view=` (wzór `chat.js`) |
| Stan zapisu | wskaźnik w nagłówku notatki: "Zapisano 12:41" / "Zapisywanie" / "Offline - 3 zmiany czekają w tej karcie" (bez liczby: "Offline - zmiany czekają w tej karcie"); pisanie w treści przełącza go deterministycznie. Treść żyje tylko w pamięci karty, nic nie jest zapisywane na dysku |
| Niewysłane zmiany | `NT.setUnsentNotice(n)` pokazuje pod górnym paskiem wąski, nieblokujący pasek `.nt-unsent`: "3 niewysłane zmiany są tylko w tej karcie. Nie zamykaj jej przed powrotem połączenia."; `0` go usuwa |
| Współedycja na żywo | `NT.collab` (opis niżej): obecność w wierszu meta, cudze kursory i zaznaczenia w treści, pisanie znak po znaku według stałego scenariusza; lokalne pisanie działa w tym samym czasie |

Skrypty bez zależności zewnętrznych, zwykłe skrypty klasyczne (mockup ma działać z `file://`).
Bez `console.log` w wersji końcowej.

### Współedycja na żywo (`NT.collab`)

Wspólna warstwa demonstracyjna, żeby N06 i N08 wyglądały identycznie. Ekran podaje tylko scenariusz.

```js
NT.collab.start({
  noteId: 'n-euvic',                       // domyślnie otwarta notatka
  people: ['pj', { id: 'mz', color: 3 }],  // identyfikatory z NT_DATA.people; kolor 1..6 wynika z osoby, chyba że podany
  script: [
    { who: 'pj', join: true },                                  // wejście do notatki (obecność "czyta")
    { who: 'pj', caret: { after: 'Okno serwisowe' } },          // ustawienie kursora na kotwicy tekstowej
    { who: 'pj', type: ' Dopisane zdanie.', cps: 14 },          // pisanie przy kursorze; cps: 0 wstawia naraz
    { who: 'mz', join: true, at: 1200 },                        // at: nie wcześniej niż po tylu ms od startu
    { who: 'mz', select: 'dwudniowym wyprzedzeniem' },          // zaznaczenie (tekst albo { from, to })
    { who: 'mz', type: 'tygodniowym wyprzedzeniem' },           // pisanie zastępuje zaznaczenie
    { who: 'pj', del: 3, wait: 600 },                           // kasowanie wstecz; wait: przerwa przed krokiem
    { wait: 800 },                                              // bez who: bariera, czekają wszyscy
    { run: function (collab, shell) { shell.toast('...'); } },  // kod ekranu w tym punkcie scenariusza
    { who: 'mz', leave: true }
  ]
});
NT.collab.stop();      // kursory i obecność znikają, napisany tekst zostaje
NT.collab.restart();   // przywraca treść sprzed startu i odtwarza scenariusz od początku
NT.collab.running();   NT.collab.noteId();   // notatka scenariusza albo null
NT.collab.people();    // [{ id, color, here, state: 'reading' | 'typing' }]
NT.collab.colorOf('pj');                     // 1..6
NT.on('collab', function (d, shell) {});     // d.type: start | join | leave | caret | select | edit | idle | end | stop; d.who, d.noteId
```

- **Tory.** Każda osoba ma własny tor: jej kroki idą po kolei, a różne osoby działają równolegle. Scenariusz jest
  deterministyczny (rytm pisania wynika z indeksów, bez losowania). Kotwice: `'start'`, `'end'`, `{ after: 'tekst', nth }`,
  `{ before: 'tekst', nth }`, `{ block: indeks, edge: 'start' | 'end' }`; tekst jest szukany w treści w chwili wykonania
  kroku, a krok z nieznalezioną kotwicą jest pomijany.
- **Treść.** Zdalne pisanie naprawdę zmienia tekst w treści notatki i trafia do danych (`'note:save'` idzie przed
  zapisem), ale nie rusza wskaźnika zapisu ani lokalnego kursora, zaznaczenia i stosu cofania przeglądarki. Kursory
  i zaznaczenia są rysowane w nakładce, nigdy wewnątrz edytowanej treści, więc nie trafiają do zapisu.
- **Zaznaczenia.** Pisanie na zaznaczeniu i kasowanie zaznaczenia usuwają sam tekst: elementy zostają (komórki
  tabeli, pozycje list), a kursor zostaje w bloku albo komórce, w której zaznaczenie się zaczynało.
- **Zdarzenia.** `'edit'` idzie co znak (`kind: 'insert' | 'delete'`), `'idle'`, gdy osoba przestaje pisać i znów
  czyta. W obsłudze `'stop'` scenariusza już nie ma: `people()` jest puste, `noteId()` zwraca `null`, a identyfikator
  notatki niesie zdarzenie.
- **Offline.** Po `NT.setOnline(false)` powłoka ma `data-net="offline"`, a wspólny arkusz pokazuje pozostałe osoby
  jako ostatni znany stan: kursory zamrożone i przygaszone, każda flaga widoczna z dopiskiem "· brak połączenia",
  obecność przygaszona z szarą, nieruchomą kropką. Ekrany nie stylują tego same.
- **Cofanie.** Zdalny tekst nie trafia na stos cofania przeglądarki. Edytor N02 ma własną historię opartą na
  migawkach treści, więc tam lokalne "Cofnij" podczas scenariusza mogłoby cofnąć także cudzy tekst; N02 i N03 nie
  uruchamiają żadnego scenariusza, a ekran, który łączy edytor N02 z `NT.collab`, musi tę historię przebudować.
- **Przełączanie notatek.** Scenariusz jest związany z notatką: po przejściu do innej czeka, po powrocie kursory wracają
  w te same miejsca tekstu. Powłoka ma jeden scenariusz naraz (na N10 każda ramka ma własny: `shell.collab`).
- **Ograniczony ruch.** Przy `prefers-reduced-motion` scenariusz od razu przechodzi do stanu końcowego, kursory spoczywają.
- **Bez scenariusza** obecność bierze się z danych: `NT_DATA.presenceOf(noteId)` (pole `present` notatki).

Znaczniki i klasy, które rysuje powłoka (ekrany ich nie tworzą):

| Element | Znaczniki |
|---|---|
| Obecność w wierszu meta | `[data-nt="presence"]` (grupa w `.nt-meta`, zaraz po autorze) > `.nt-presence` > `.nt-av.nt-pres[data-nt-c][data-state="reading|typing"][data-person]` z kropką `.nt-pres-dot`; podpowiedź "Piotr Jarocki - pisze teraz" / "- czyta"; `.nt-pres-more` ("+2"), gdy wiersz meta jest za wąski |
| Kursor zdalny | `.nt-doc > .nt-collab-layer > .nt-rcaret[data-nt-c][data-person]`; `.is-active` pokazuje flagę z imieniem `.nt-rcaret-flag` (gaśnie po około 2 s bez ruchu, zostaje sam kursor); `.is-flip`, `.is-low` przy krawędziach |
| Zaznaczenie zdalne | `.nt-rsel[data-nt-c][data-person] > i` (półprzezroczyste prostokąty w kolorze osoby) |
| Kolor osoby | dowolny element z `data-nt-c="1..6"` dostaje kolor w `--nt-pc` (tokeny `--nt-c1` .. `--nt-c6`); ekran używa tego np. do oznaczenia autora fragmentu w historii |

Wiersz meta oddaje miejsce w kolejności: nazwisko autora, ścieżka folderu, tagi, obecni poza pierwszym (pod "+N"),
napis przycisku "Udostępnij", słowa "Zapisano", awatary odbiorców. Słowa stanu "Zapisywanie" i "Offline - ..." nie
znikają nigdy: gdy mimo wszystko brakuje miejsca, wiersz zawija się do dwóch linii w zwartej postaci.

## Dane przykładowe (`shared/data.js`)

- **Osoby**: Anna Kowalska (AK, zalogowana), Piotr Jarocki (PJ), Marta Zielińska (MZ), Tomasz Wrona (TW),
  Karolina Wójcik (KW). **Grupy**: Zespół Platformy AI (8), Zarząd (4), Dział Sprzedaży (11).
- **Projekty** (addon Projekty): "Platforma AI - przetarg" (PRJ-12, Anna: redaktor), "Wdrożenie Euvic"
  (PRJ-7, Anna: właściciel), "TentaGraf" (PRJ-15, Anna: obserwator).
- **Foldery**: Praca / Spotkania, Praca / Architektura, Praca / Przetargi, Dziennik, Pomysły, Osobiste.
- **Tagi**: #spotkanie, #decyzja, #rag, #tentagraf, #vllm, #przetarg, #pomysł, #do-zrobienia.
- **Notatki pisane ręcznie** (około 40 pozycji metadanych, 8 z pełną treścią), m.in.:
  "Spotkanie z Euvic - 28.11" (udostępniona Zespołowi Platformy AI, podpięta do PRJ-7),
  "Architektura wspólnej wiedzy: notatki i projekty", "Wdrożenie vLLM na klastrze Spark",
  "TentaGraf - jak łączymy grafy", "Przetarg Platforma AI - pytania do OPZ" (podpięta do PRJ-12),
  "Dziennik 2026-12-02", "Pomysły na edytor", "Onboarding - lista kontrolna".
  Pełna treść ma nagłówki, listę zadań, tabelę, cytat, blok wyróżniony, obraz, wiki-linki do innych
  notatek z zestawu i wzmianki osób. Notatki odwołują się do siebie nawzajem, żeby powiązania i graf
  miały prawdziwą strukturę.
- **Generator listy**: deterministyczny (stałe ziarno), dokłada 2 400 pozycji metadanych, żeby lista i
  paleta pokazywały płynność na skali. Liczby w UI: 2 431 notatek, 6 przypiętych, 14 udostępnionych mi,
  3 w koszu.
- **Generator grafu**: deterministyczny, domyślnie 3 000 węzłów / 9 000 krawędzi (rodzaje: notatka, osoba,
  firma, temat, projekt, tag), gromady odpowiadające folderom i projektom; warianty 1 000 / 10 000 /
  20 000 do przełącznika skali na N04. Notatki pisane ręcznie są w grafie pod swoimi tytułami.

## Reguły treści

1. Polski z diakrytykami, zdania z życia zespołu wdrażającego platformę AI; zero "lorem ipsum".
2. Zakazany znak U+2014; wszędzie zwykły łącznik `-`.
3. Interfejs nie pokazuje nazw modeli; mówi "Transkrypcja lokalna", "Indeksowanie", "Odpowiedź z notatek".
4. Daty w formacie `2026-12-02`, godziny `12:41`; liczby z odstępem tysięcy (`2 431`).
5. Każda lista ma stan pusty, każda akcja niszcząca ma "Cofnij" albo potwierdzenie.
6. Przyciski bez działania w mockupie mają komentarz `<!-- otwiera: Nxx -->` albo prowadzą linkiem do
   właściwego ekranu.

## Ekrany

### N01 Obszar roboczy (referencyjny)
Tryb Notatki, otwarta "Spotkanie z Euvic - 28.11", trzy karty. Panel boczny: sekcje Widoki (Wszystkie
2 431, Przypięte 6, Ostatnie, Udostępnione mi 14, Kosz 3), Foldery (drzewo z licznikami), Tagi, Projekty;
lista z podglądem dwóch linii, znacznikami (przypięta, udostępniona, projekt) i datą, w układzie pod
drzewkiem albo obok niego. Górny pasek: karty (także Szukaj i Graf jako karty specjalne), lupa, Graf, Tryb
skupienia, Ustawienia, przyciski paneli. Nagłówek notatki: tytuł z przypięciem i jeden wiersz meta (autor,
obecność: Marta Zielińska czyta tę udostępnioną notatkę, stan zapisu, stos awatarów odbiorców + "Udostępnij",
znacznik projektu, znacznik folderu, tagi, "⋯").
Pasek narzędzi w skróconym składzie (reszta w "więcej"). Sidebar TentaFlow zwijany do paska ikon. Akcje
w drzewku: nowy folder w miejscu, menu folderów i tagów, przeciąganie notatek. Treść z nagłówkami, listą zadań, tabelą, wiki-linkami,
obrazem i blokiem wyróżnionym. Pasek stanu: słowa, czas czytania, wersja, stan indeksu ("Zaindeksowano ·
graf aktualny"), przełącznik trybu (wizualny / źródło / czytanie). Kontekst: Powiązania (linki
przychodzące z fragmentem otoczenia, wychodzące, wzmianki bez linku z akcją "Połącz", podobne z powodem),
Spis treści (klik przewija), Graf (mini-graf sąsiedztwa), Info (właściwości, rozmiar, daty).
Musi działać: wszystko z tabeli "Zachowanie wspólne".

### N02 Edytor
Ten sam obszar z panelem bocznym i kontekstem zwiniętymi. Działający edytor (`contenteditable`) z paskiem
narzędzi: styl akapitu, rozmiar S/M/L/XL, pogrubienie, kursywa, podkreślenie, przekreślenie, wyróżnienie,
kolor, listy (punktowana, numerowana, zadań), link, wiki-link, obraz, tabela, blok wyróżniony, linia,
cofnij/ponów. Przełączniki stanów w `.screen-header` (tylko mockup) ustawiają sceny: zaznaczenie z paskiem
kontekstowym; tabela z uchwytami wierszy i kolumn oraz siatka wyboru wymiarów; obraz z uchwytami szerokości
i paskiem postępu wysyłki; otwarte menu "/"; podpowiedzi po wpisaniu `[[`; podział źródło / podgląd; tryb
czytania. Skróty markdownu działają podczas pisania (`# `, `- `, `1. `, `> `, `[ ] `). W treści jest też
jeden obraz z zewnętrznego adresu pokazany jako zaślepka "Obraz z zewnętrznego adresu nie został
załadowany" z przyciskami "Załaduj" i "Zapisz w notatce" (plan 7.3: obrazy zewnętrzne nigdy nie ładują się
same).

### N03 Dyktowanie
Edytor z aktywnym dokiem dyktowania (pływający, dół środka): przycisk mikrofonu, fala, czas, język,
"Transkrypcja lokalna", pauza, zakończ, cofnij zdanie, podpowiedzi komend. Deterministyczny scenariusz:
hipoteza szarą kursywą w miejscu kursora, zatwierdzone zdanie staje się zwykłym tekstem, komenda "nowy
akapit" i "lista" działają i pokazują się jako znacznik w doku. Widać, że stan zapisu przechodzi zwykłą
ścieżką. Scenariusz można uruchomić ponownie i zatrzymać.

### N04 Graf
Tryb Graf. Płótno WebGL2 na całą strefę pracy, 3 000 węzłów / 9 000 krawędzi, układ liczony w workerze,
pozycje zapamiętane (ponowne wejście pokazuje gotowy obraz). Na płótnie: pole "Szukaj w grafie" z
podpowiedziami i dolotem kamery, sterowanie (powiększ, pomniejsz, dopasuj, wstrzymaj układ), legenda
rodzajów, oś czasu. Panel boczny: warstwy z licznikami, kolorowanie (rodzaj / folder / właściciel /
projekt), tagi, osoby, zakres dat, próg wagi, głębokość od zaznaczenia, przełącznik "Mosty do projektów".
Najechanie podświetla sąsiedztwo i przygasza resztę; klik otwiera szczegóły w kontekście (połączenia,
"Otwórz notatkę", "Pokaż ścieżkę do..."). Tylko mockup: przełącznik skali 1 000 / 3 000 / 10 000 / 20 000
i licznik klatek. Etykiety tylko dla najważniejszych węzłów w kadrze. Wszystkie filtry lokalne.

### N05 Paleta i wyszukiwanie
Stan A: paleta otwarta nad obszarem roboczym. Stan B: karta Szukaj - pole zapytania, zakres
"Notatki | Notatki + projekty" oraz przełącznik "Moje | Moje i udostępnione" (wyłącza cudze notatki
z wyników i z odpowiedzi), filtry (tag, folder, autor, data, ma obraz, udostępnione), karta
"Odpowiedź z notatek" strumieniowana deterministycznie z przypisami [1][2], wyniki z wyróżnionymi
fragmentami, znacznik metody (słowa / znaczenie / graf · 2 skoki ze ścieżką) i źródła (notatka albo
projekt · plik), po prawej zawężanie po encjach, tagach i osobach.

### N06 Udostępnianie
Okno nad obszarem (`?scene=okno`): jedno pole "Dodaj osoby, grupy lub projekt" z podpowiedziami opisanymi
rodzajem, lista odbiorców (awatar, nazwa, rodzaj, rola Odczyt / Edycja, usuń), przełącznik "Cała
organizacja - odczyt" opisany jako wymagający uprawnienia, blok "Co zobaczą odbiorcy" z małą animacją
łączenia dwóch grafów przez wspólne encje, "Kopiuj link". Zmiany odbiorców zatwierdza przycisk "Zastosuj"
(to zmiana dostępu, nie zapis treści). Okno mówi wprost, że odbiorcy mają notatkę od razu i że osoby z rolą
Edycja piszą w niej razem, na żywo. Drugi stan (`?scene=dla-mnie`): widok "Udostępnione mi" - zwykła lista
(autor, data, rola) z filtrem po autorze, znacznikiem "Nowe" przy notatkach udostępnionych dzisiaj
i wierszem obecności ("kto jest teraz w notatce"). Udostępniona notatka jest u odbiorcy od razu: do
czytania, w wyszukiwaniu, grafie i odpowiedziach z notatek (decyzja D6); jedno zdanie mówi, gdzie wyłączyć
cudze notatki z odpowiedzi (przełącznik "Moje | Moje i udostępnione" w Szukaj). Trzeci stan
(`?scene=cudza`): cudza notatka edytowana razem na żywo - pasek "Notatka Piotra Jarockiego · możesz
edytować", obecność w wierszu meta, kursor Piotra piszącego znak po znaku (`NT.collab`), a Anna może pisać
w tym samym czasie.

### N07 Projekt
Popover "Podepnij do projektu" z listą projektów Anny i wyjaśnieniem dwóch poziomów (podpięcie /
udostępnienie członkom projektu). Notatka ze znacznikiem projektu; w kontekście zakładka "Projekt":
mosty - encja wspólna i pliki projektu, w których występuje. Mini-graf z gromadą projektu i krawędziami
mostów. Adnotacje mockupu: bez addonu Projekty te elementy nie istnieją; znacznik projektu, węzeł
projektu i mosty widzi tylko członek projektu - odbiorca udostępnionej notatki spoza projektu nie dostaje
żadnego śladu projektu (pokazać obok siebie nagłówek notatki widziany przez Annę i przez osobę spoza
projektu).

### N08 Historia i wspólna edycja
Stan A (`?scene=historia`): historia wersji - oś wersji (czas, rodzaj, osoby, które pisały), porównanie
z wyróżnieniem dodanego i usuniętego, "Przywróć tę wersję" (przywrócenie dokłada zmiany, nic nie ginie).
Wersja powstaje sama, gdy kończy się sesja edycji ("automatyczna"); "Oznacz wersję" nadaje nazwę bieżącemu
punktowi historii ("oznaczona") i niczego nie zapisuje - treść zapisuje się sama. Historia pokazuje, kto co
napisał: fragmenty w porównaniu i wpisy na osi noszą kolor osoby (`data-nt-c`) i jej awatar. Stan B
(`?scene=razem`): wspólna edycja na żywo - Piotr i Marta piszą jednocześnie z Anną w jednej notatce
(`NT.collab`), każde w swoim kolorze; ktoś dołącza i wychodzi; Anna traci połączenie i pisze dalej u siebie
(cudze kursory zamrożone z dopiskiem "brak połączenia"), a po powrocie jej niewysłane zmiany scalają się
same ze zmianami pozostałych i pokazuje się spokojny toast ("Połączono ponownie - scalono ..."). Zmiany
łączą się same, niczego nie trzeba rozstrzygać (decyzje D4, D11, D12).

### N09 Stany
Przełącznik stanów: pusty start (Napisz / Podyktuj / Zaimportuj z plików .md lub sejfu Obsidiana), import
w toku (pliki, linki, załączniki), offline (wskaźnik "Offline - 3 zmiany czekają w tej karcie", pisanie trwa,
zmiany są tylko w pamięci karty; pasek ostrzeżenia `NT.setUnsentNotice(3)` o zamknięciu karty; po powrocie
połączenia zmiany wysyłają się same), indeksowanie (co działa już, co za
chwilę), brak modelu (graf jawny działa), kosz z przywracaniem.

### N10 Telefon
Cztery ramki 390 x 844: lista, edytor z paskiem narzędzi nad klawiaturą, graf, paleta. Dolny pasek trybów.

## Lista jakości (przed oddaniem ekranu)

- Żadnego przewijania strony w ramce desktop; nic nie wystaje poza ramkę przy 1280, 1440 i 1920 px.
- Wszystkie interakcje z tabeli "Zachowanie wspólne" działają na tym ekranie.
- Brak błędów w konsoli; brak zasobów zewnętrznych poza czcionkami.
- Zero U+2014, zero rozmiarów połówkowych w nowych arkuszach, zero nowych wartości hex poza tokenami.
- Ekran sprawdzony zrzutem w ramce Desktop i Telefon 390.

## Sceny i parametry URL

Sceny ustawia się przełącznikami w `.screen-header` (tylko mockup) albo parametrem adresu; każda scena to świeże
wczytanie strony na nietkniętych danych. Parametry wspólne (`shared/notatki.js`): `?view=phone` otwiera ramkę
Telefon 390 (wszystkie ekrany poza N10), `?reset=1` jednorazowo zapomina wszystko, co zapamiętane: układ paneli, karty,
szerokości, układ panelu bocznego i stan sidebara TentaFlow (parametr znika z adresu po użyciu).

| Ekran | Parametry |
|---|---|
| N01 | tylko wspólne |
| N02 | `?scene=formatowanie`, `tabela`, `obraz`, `menu`, `wiki-link`, `zrodlo`, `czytanie`; bez parametru zwykły edytor |
| N03 | `?scene=slucha`, `rozpoznaje`, `komenda`, `pauza`, `brak`; bez parametru scenariusz gra od początku |
| N04 | `?n=1000`, `3000` (domyślnie), `10000`, `20000` skala grafu; `?seed=N` inny deterministyczny graf; `?fresh=1` zapomnij zapamiętany układ; `?nogl=1` stan bez WebGL2 |
| N05 | `?scene=szukaj` (domyślnie), `paleta` |
| N06 | `?scene=okno` (domyślnie), `dla-mnie`, `cudza` (wspólna edycja na żywo) |
| N07 | `?scene=podepnij` (domyślnie), `mosty`, `graf`, `spoza`, `bez-addonu` |
| N08 | `?scene=historia` (domyślnie), `razem` (wspólna edycja na żywo) |
| N09 | `?scene=pusty` (domyślnie), `import`, `offline`, `indeksowanie`, `brak-modelu`, `kosz` |
| N10 | brak; cztery stałe ramki 390 x 844 na jednej przewijanej stronie |

`shared/graf-harness.html` to strona testowa silnika grafu, poza zestawem ekranów.

## Decyzje 2026-12-02

Odstępstwa od pierwszej wersji kontraktu, przyjęte przy odbiorze zestawu:

1. **Liczba notatek.** W `data.js` są 2 434 pozycje (34 pisane ręcznie + 2 400 z generatora), z czego 3 w koszu,
   więc interfejs pokazuje 2 431. Liczniki 2 431 / 6 / 14 / 3 są policzone z danych, nie wpisane.
2. **Przełącznik trybu dokumentu** (wizualny / źródło / czytanie) jest w pasku stanu, nie w pasku narzędzi.
3. **Priorytety paska narzędzi.** Zastąpione decyzją 10 (krótszy pasek, dwa progi).
4. **"Udostępnione mi" i "Kosz" są trybami** (`data-mode`) otwieranymi z sekcji Widoki; nie są zakresem
   głównej listy.
5. **Stan układu.** Zwinięcie paneli, karty, zakładka kontekstu, zakres i sortowanie listy są zapamiętywane osobno
   dla każdego ekranu (wartości startowe z HTML); szerokości paneli i układ panelu bocznego są wspólne dla
   wszystkich ekranów; stan sidebara TentaFlow jest wspólny dla całej platformy (tabela kluczy w "Układ obszaru
   roboczego").
6. **Graf.** Na stronie jest jeden silnik i jeden kontekst WebGL: sąsiedztwo zaznaczenia na N04 to ten sam silnik
   zawężony filtrem głębokości. Mini-grafy (panel kontekstu, N07, N10) to płótna 2D z `notatki.js`.
7. **N06: przyjmowanie udziałów.** Uchylone decyzją 27 (D6): udziałów się nie przyjmuje. Dostęp nadal zmienia
   tylko właściciel.
8. **N07: projekt widzą tylko członkowie.** Znacznik projektu, zakładka Projekt i mosty są widoczne dla członków
   projektu; odbiorca spoza projektu widzi samą notatkę. Bez addonu Projekty te elementy nie istnieją
   (`data-projects="off"` na `.nt-shell`).
9. **N10: dolny pasek ma pięć pozycji** (Notatki, Szukaj, Graf, Dla mnie, Nowa) zamiast czterech z planu.

Decyzje właściciela po przeglądzie N01 w przeglądarce (wiążące dla wszystkich ekranów):

10. **Nagłówek notatki i pasek narzędzi.** Bez wiersza ścieżki: wiersz tytułu (tytuł, przypięcie po prawej) i jeden
    wiersz meta z folderem jako małym znacznikiem. W pasku narzędzi zostają: cofnij/ponów | styl akapitu | rozmiar |
    pogrubienie, kursywa, podkreślenie | trzy listy | link, obraz, tabela | mikrofon | "więcej"; reszta tylko
    w "więcej" i w menu ukośnika. Progów chowania jest dwa zamiast czterech.
11. **Linki otwierają nową kartę.** Wiki-link, karta powiązania, notatka podobna, węzeł mini-grafu i karta podglądu
    otwierają notatkę w nowej, od razu aktywnej karcie albo aktywują kartę, którą notatka już ma. Link nigdy nie
    podmienia bieżącej karty. Klik na liście nadal otwiera w bieżącej karcie.
12. **Sidebar TentaFlow zwija się do paska ikon** (około 56 px). Przycisk jest w sidebarze, bo to kontrolka całej
    platformy; stan w jednym kluczu platformy `tentaflow.sidebar`. Wszystkie szerokości i stany zwinięcia są
    zapamiętywane, a "Przywróć układ" czyści wszystko razem z sidebarem.
13. **Nie ma pionowego paska trybów.** Obok lupy na górnym pasku są tylko Graf, Tryb skupienia i Ustawienia
    (plus przyciski paneli). "Udostępnione mi" i "Kosz" otwiera się z Widoków. Szukaj i Graf są kartami specjalnymi.
    Dolny pasek telefonu zostaje.
14. **Przycisk panelu kontekstu jest lustrem przycisku panelu bocznego**: w nagłówku otwartego panelu albo na
    prawym końcu górnego paska, ta sama rodzina ikon, rozmiar i brzmienie podpowiedzi ze skrótem.
15. **Akcje w drzewku.** Nowy folder w miejscu, menu folderów (podfolder, zmiana nazwy, przeniesienie, usunięcie
    z potwierdzeniem i "Cofnij"), przeciąganie notatek na folder, tag i projekt, dodawanie tagu do otwartej notatki,
    menu tagów (zmiana nazwy wszędzie, scalenie, usunięcie), podpowiedź przy Projektach, tagi zakresu jako szybkie
    filtry nad listą. Tag bez notatek znika z listy; wpisanie `#nazwa` w treści tworzy tag.
16. **Dwa układy panelu bocznego**: lista pod drzewkiem albo obok niego, przełączane przyciskiem w nagłówku
    panelu i zapamiętane, z automatycznym powrotem do listy pod drzewkiem poniżej 520 px szerokości edytora.
17. **Elementy pływające są czytelne.** Jedna powierzchnia `.nt-float` / `--nt-float-*` (około 96% krycia, rozmycie
    18 px, ramka, duży cień) dla menu, list wyboru, "więcej", kart podglądu, palety, podpowiedzi, toastów
    i popoverów na wszystkich ekranach.

Ustalenia po zsynchronizowaniu wszystkich ekranów (zmieniają kontrakt `shared/`):

18. **Dopasowanie wiersza meta jest po stronie powłoki.** Powłoka dopasowuje jednowierszowy wiersz meta PO zdarzeniach
    `'note:open'` i `'note:head'`, więc ekran może w ich obsłudze zmienić grupę meta. Po każdej innej zmianie grupy
    ekran woła `NT.fitMeta()`; własnych kopii dopasowania nie pisze.
19. **`'note:head'` po każdym przerysowaniu nagłówka.** Zdarzenie idzie nie tylko po `refreshNoteHead()`, ale też po
    zmianie metadanych z powłoki: przeniesienie notatki (menu, przeciągnięcie na folder), podpięcie do projektu,
    dodanie, zmiana nazwy, scalenie i usunięcie tagu, tag wpisany w treści, włączenie albo wyłączenie addonu Projekty.
20. **`NT_DATA.registerNote(n, {listed})` przenosi notatkę.** Ponowna rejestracja, także tego samego obiektu, przenosi
    notatkę między zbiorem widocznym a ukrytym; notatka nigdy nie jest w obu, a pozostając na liście zachowuje miejsce.
21. **Mini-graf ma podświetlenie z kodu.** Uchwyt z `NT.miniGraph()` ma `highlight(id | null)`: identyfikator notatki
    albo `tag:<id>`, `project:<id>`, `person:<id>`; zwraca, czy węzeł jest na mapie. Wskaźnik myszy ma pierwszeństwo.
22. **Liczenie słów.** `NT_DATA.wordCount(html)` rozdziela słowa tylko na znacznikach blokowych; element w wierszu
    (link, wzmianka, pogrubienie) przyklejony do interpunkcji nie dodaje słowa. Rysunki SVG nie są liczone.
23. **Telefon ma ten sam krótki pasek narzędzi** z "więcej" (listy i wstawianie przechodzą do "więcej" progami
    szerokości), a strzałka na górnym pasku w trybach Graf i Szukaj nazywa się "Filtry" i ma ikonę filtra.
24. **Komenda wykonuje się raz.** Kliknięcie `[data-cmd]` obsługuje powłoka, w której leży przycisk; obsługa na poziomie
    dokumentu dotyczy tylko przycisków poza `.app` (kontrolki mockupu) i pomija zdarzenia już obsłużone.
25. **Dawny token szkła został usunięty.** Powierzchnie pływające biorą się wyłącznie z `.nt-float` / `--nt-float-*`.

Decyzje właściciela z planu (`docs/NOTATKI_PLAN.md`, sekcja 13), które zmieniają mockupy:

26. **Wspólna edycja na żywo (D4, D11, D12).** Udostępnioną notatkę edytuje kilka osób jednocześnie, znak po znaku,
    z cudzymi kursorami i obecnością, także między węzłami. Nie ma kolizji zapisu do rozstrzygania: N08 zamiast sceny
    "Kolizja" ma "Wspólna edycja" (`?scene=razem`), a N06 w scenie "Cudza notatka" pokazuje pisanie razem. Oba ekrany
    używają wspólnej warstwy `NT.collab`; własnych kursorów i awatarów obecności nie rysują.
27. **Bez przyjmowania udziałów (D6).** Udostępniona notatka jest u odbiorcy od razu w "Udostępnione mi",
    wyszukiwaniu i grafie. N06 nie ma sekcji "Do przyjęcia", a dane (`NT_DATA`) nie mają stanu przyjęcia: odbiorca to
    po prostu odbiorca. Liczniki bez zmian: 2 431 / 6 / 14 / 3.
28. **Treść tylko w pamięci karty (D3).** Nic nie jest zapisywane na dysku. Napis offline: "Offline - zmiany czekają
    w tej karcie" (z liczbą: "Offline - 3 zmiany czekają w tej karcie"); zamknięcie karty z niewysłanymi zmianami
    ostrzega - w mockupie wąskim paskiem `NT.setUnsentNotice(n)` (N09).
29. **Obecność na ekranie referencyjnym.** N01 pokazuje jedną osobę czytającą udostępnioną notatkę (Marta Zielińska,
    z danych: `present` notatki), bez pisania według scenariusza.

30. **Wersja powstaje na końcu sesji edycji.** Numer wersji rośnie, gdy sesja się KOŃCZY: notatka zostaje opuszczona
    (inna notatka w karcie, inna karta, zamknięcie karty, karta Szukaj albo Graf) albo przez 10 minut nikt nie pisze;
    nigdy przy zapisie. Do tego czasu pasek stanu pokazuje ostatni punkt historii. Zdarzenie `'note:session'`
    `{id, version}` ma zmienialny szczegół: ekran z własną historią (N08) wpisuje swój numer w `version`.
31. **Nie ma ręcznego zapisu.** Interfejs nigdzie nie proponuje zapisania treści: paleta nie ma takiej komendy,
    a "Oznacz wersję" (N08) tylko nazywa punkt historii. "Zastosuj" w oknie udostępniania (N06) zatwierdza dostęp.
32. **Stan zapisu w wierszu meta.** Słowa "Zapisywanie" i "Offline - ..." nie ustępują miejsca niczemu; "Zapisano"
    może się zwinąć do ikony.
33. **Wygląd offline we współedycji** jest w `notatki.css` i wynika z `data-net="offline"` na powłoce (`setOnline`).

Pozostałe decyzje z planu (addon i SDK, silnik edytora, ekstrakcja encji z limitem, układ grafu w workerze, skrzynka
audytu, polityka zgodności, `img-src`) nie zmieniają mockupów.

## Mapowanie na plan

| Ekran | `docs/NOTATKI_PLAN.md` |
|---|---|
| N01 | 9.1, 9.2, 7.4 |
| N02 | 7.3-7.5 |
| N03 | 7.6 |
| N04 | 8, 6.8 |
| N05 | 9.2, 9.3 |
| N06 | 9.4, 5.3, 6.5, 4.8 |
| N07 | 6.6, 6.7 |
| N08 | 5.2, 4.8 |
| N09 | 9.5, 7.7 |
| N10 | 9.5 |
