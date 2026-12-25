# Jeden wygląd TentaFlow

Ten katalog mówi, jak ma wyglądać i zachowywać się **każda nowa rzecz** w TentaFlow: ekran,
okno, ustawienie, widok dodatku. Obok opisu jest katalog wszystkich kontrolek, który można
otworzyć i poklikać.

Kontrolki są napisane w Ruście (`tentaflow-view`), a przeglądarka dostaje z nich HTML, CSS
i animacje. Logowanie i „Chat” działają na nich w programie. Pozostałe ekrany są jeszcze w
JavaScripcie, działają po staremu i są zastępowane po kolei.

## Najważniejsze zasady

1. **Ekran tylko układa kontrolki.** Przycisk, pole, okno, tabela, kalendarz, zakładki, menu:
   zawsze z `tentaflow-view`. Ekran nie ma własnego przycisku ani własnego arkusza stylów.
2. **Najpierw obrazek, potem kod.** Każda zmiana widoczna w programie zaczyna się od makiety
   z prawdziwych kontrolek. Kod ekranu powstaje dopiero po wyraźnym „tak” właściciela.
3. **Brakuje funkcji: rozbuduj kontrolkę.** Nie rób jednorazowej wersji na swoim ekranie.
   Rzecz potrzebna w dwóch miejscach staje się kontrolką.
4. **Komputer i telefon naraz.** Rzecz jest gotowa, gdy działa myszą, klawiaturą i palcem,
   a na szerokości 390 px nic nie wystaje.
5. **Wszystko się rusza i nic nie miga.** Szczegóły w części [Ruch](#ruch).
6. **Prosto i zwarcie.** Lista jest prosta, szczegóły są o krok dalej. Miejsce należy do pracy,
   nie do ozdób.
7. **Nic zbędnego.** Nie ma przycisku „Odśwież” (ekran sam pokazuje, co nowe), pustych kart
   ani pól, których nikt nie używa. Rzadkie działania są w menu „Więcej”.
8. **Równo z siebie.** Wysokości, odstępy i wyrównanie robią kontrolki. Jeśli na ekranie coś
   stoi krzywo, popraw kontrolkę, a nie ten jeden ekran.

## Jak otworzyć katalog

```bash
bash mockups_unified/lib/view.sh            # buduje kontrolki (potrzebne wasm-bindgen)
node mockups_unified/lib/serve.mjs          # wypisze adres
node mockups_unified/lib/single.mjs plik.html   # wszystko w jednym pliku, do wysłania
# prawdziwy program z plikami z tego katalogu i danymi z działającego serwera:
node mockups_unified/lib/serve.mjs 4175 https://127.0.0.1:8090 --www
```

Strony mają adresy `rust.html?co=<nazwa>`. Dodatkowo: `&jezyk=en`, `&wiersze=500000` (grid),
`&widok=cards` (grid), `&ekran=` (program).

## Droga nowej rzeczy

1. **Nazwij, co człowiek chce zrobić**, jednym zdaniem. Jeśli jest już ekran do podobnej rzeczy,
   rozbuduj go, zamiast robić nowy.
2. **Wybierz rodzaj ekranu i kontrolki** z tabel niżej, a to, co się otwiera i gdzie się zapisuje,
   z części [Co kiedy](#co-kiedy).
3. **Zrób makietę** z kontrolek w `tentaflow-view-web/src/drafts/`, z danymi, które wyglądają
   jak prawdziwe, ale są zmyślone. Od razu cały ekran: wszystkie zakładki, każda opcja i jej
   okno, stan zwykły, pusty i błąd, komputer i telefon. Szkic stoi w `Program`, więc każdy ma
   to samo menu. Adres: `rust.html?co=program&ekran=<nazwa>/<stan>`, na przykład
   `ekran=addons/office,rights`. Po „tak” szkic przechodzi do `tentaflow-console`.
4. **Poczekaj na „tak”.** Uwagi popraw i pokaż jeszcze raz.
5. **Napisz ekran** w Ruście. Dane przychodzą przez jedno [źródło](#dane).
6. **Sprawdź** według [listy na końcu](#zanim-pokażesz).

## Rodzaje ekranów

Każdy ekran stoi w ramie (`frame`): menu z lewej ma 240 px, zwinięte 56 px, a na telefonie
wysuwa się z lewej krawędzi. Na górze jest nagłówek (`head`): droga, nazwa, stan, działania,
zakładki.

| Rodzaj | Kiedy | Z czego |
|---|---|---|
| Lista | szukam jednej z wielu rzeczy | `head` + `grid`, szczegóły obok przez `windows::beside`; szerokie tabele z `Head::wide()` |
| Jedna rzecz | ma własne zakładki i w niej pracuję | `head::page` z zakładkami, `parts::card`, `parts::beside` |
| Kilka rzeczy | jest ich najwyżej kilkanaście | `things` w `parts::card` |
| Przegląd | chcę wiedzieć, czy jest dobrze | liczby i alarmy z `cards`, `chart`, `agents` |
| Ustawienia | zmieniam, jak coś działa | `settings`: lista działów, wyszukiwarka i jeden pasek zapisu dla wszystkich zmian, bez „Zapisz” przy pozycjach; w kartach `Form::lines` |
| Nowa rzecz | zakładam coś krok po kroku | `wizard` |
| Praca | piszę, rozmawiam, programuję | `talk`, `writer`, `editor`, `terminal`, `org` na całą wysokość z `Head::tall()` |
| Plan | układam w czasie albo po kolei | `calendar`, `board` |

## Co kiedy

Ta sama czynność wygląda w całym programie tak samo. Zanim coś zaprojektujesz, znajdź ją tutaj.
Jeśli jej nie ma, dopisz zasadę, zamiast robić wyjątek na swoim ekranie.

### Co się otwiera po naciśnięciu

| Człowiek | Otwiera się | Przykłady |
|---|---|---|
| przegląda długą listę albo schemat i patrzy na jedną rzecz po drugiej | **szczegóły obok**: lista zostaje widoczna i działa, wybrany wiersz jest zaznaczony, następne naciśnięcie podmienia szczegóły (`windows::beside`) | Zdarzenia, Katalog danych, Struktura organizacyjna, „Kto używa” w Analityce |
| naciska rzecz na krótkiej liście, żeby ją ustawić | **okno** | system zewnętrzny, odbiorca powiadomień, klucz, katalog, limit |
| dodaje coś, co mieści się w jednym oknie | **okno** | odbiorca, nieobecność, limit |
| dodaje coś, gdzie kolejne pytania zależą od poprzednich albo trzeba coś po drodze sprawdzić | **kreator** (`wizard`) | serwis, dodatek, system zewnętrzny |
| zmienia coś, co już jest | **okno** z tymi samymi polami co przy dodawaniu | „Zmień” w szczegółach |
| wchodzi w rzecz, która ma własne zakładki i w której się pracuje | **osobna strona** z drogą wstecz | dodatek, raport pomiaru, projekt, przepływ |
| robi coś, czego nie da się cofnąć albo co zatrzyma komuś pracę | **pytanie** (`question`): co się stanie i kogo dotknie | usunięcie, odłączenie konta, ponowne uruchomienie |
| wybiera jedno z kilku działań albo okres | **menu** przy przycisku | „Więcej”, „grudzień 2026” |

- Szczegóły nigdy nie zasłaniają listy na komputerze. Panelu wysuwanego na ekran nie ma i kontrolka
  go nie daje. Dopiero gdy nie ma miejsca (telefon, wąskie okno), szczegóły wychodzą na wierzch.
- W szczegółach obok się czyta i zaczyna działania; samo zmienianie jest w oknie. Jedyny wyjątek to
  kolejka, w której o każdej rzeczy podejmuje się tę samą krótką decyzję, jak ocena w Katalogu
  danych: decyzja stoi w szczegółach, a „Zapisz i następny” przechodzi dalej.
- Nad oknem może stanąć tylko pytanie. Okno nie otwiera drugiego okna. Na telefonie okno otwarte ze
  szczegółów zajmuje ich miejsce, a po zamknięciu szczegóły wracają; robi to kontrolka.
- Rzeczy, które mają w sobie następne, są drzewkiem (`Memory::tree`), a nie kolejnymi stronami.

### Gdzie się zapisuje

| Miejsce | Jak |
|---|---|
| Strona z ustawieniami | jeden pasek na dole dla wszystkich zmian (`settings::saves`); nigdy „Zapisz” przy polu albo wierszu |
| Okno | jeden główny przycisk po prawej, nazwany tym, co robi: „Dodaj”, „Zapisz”. Nieczynny, dopóki nic się nie zmieniło |
| Włącznik przy rzeczy na liście | działa od razu; wyłączenie, które komuś coś zatrzyma, najpierw pyta |
| Włącznik między polami ustawień albo w oknie | czeka na zapis razem z resztą |
| Komórka w tabeli do zmieniania | od razu po wyjściu z komórki, z „Cofnij” |

Stopka okna: z prawej „Anuluj” i tuż za nim główny przycisk (`Window::foot`), z lewej, daleko od
niego, tylko to, co rzecz usuwa, odłącza albo odkłada na później (`Window::apart`). W kreatorze
z prawej są „Wstecz” i „Dalej”, więc „Anuluj” stoi z lewej. Krzyżyk i Escape zamykają zawsze;
naciśnięcie obok okna nie zamyka go, gdy coś już wpisano (`Window::keeps`).

### Czym to pokazać

| Mam | Biorę |
|---|---|
| do kilkunastu rzeczy | `things` w karcie |
| więcej rzeczy albo trzeba je szukać, sortować, zaznaczać | `grid` |
| części jednego ekranu | zakładki pod nagłówkiem (`head::tabs`) |
| to samo widziane inaczej albo części okna | przełącznik (`parts::switcher`) |
| coś, czego prawie nikt nie potrzebuje | zwinięta część (`parts::fold`), na przykład „Dane techniczne” |
| to, co dotyczy całego ekranu: okres, serwer, dodawanie | przyciski w nagłówku |
| szukanie i filtry listy | pasek nad tą listą |
| kiedy coś się stało | „dziś 13:58”, „17 gru 13:55” (`Look::Moment`); pełna data z cyframi tylko w polu do wpisania i w tabeli z danymi |

### Jak się o czymś mówi

| Co się stało | Gdzie |
|---|---|
| udało się | krótka wiadomość w rogu (`toasts`), z „Cofnij”, jeśli się da |
| źle wypełnione pole | przy tym polu |
| coś jest nie tak z tą rzeczą i trzeba to załatwić | uwaga w treści (`parts::note`) z przyciskiem, który to załatwia |
| dotyczy całego programu | pasek na samej górze (`parts::banner`) |
| trwa długo | kroki w oknie, które można ukryć; stan widać dalej przy tej rzeczy na liście |
| jeszcze nic nie ma | `parts::nothing`: co tu będzie i przycisk, żeby zacząć |

## Kontrolki

| Potrzeba | Moduł | Strona katalogu |
|---|---|---|
| Menu programu i ekran aplikacji | `frame`, `apps` | `program` |
| Przycisk, stan, etykieta, licznik, wiadomość w treści | `parts` | `buttons` |
| Kilka rzeczy jedna pod drugą, ze stanem i przyciskiem | `things` | `program` |
| Ile czego jest, słupkami jeden pod drugim | `parts::bars` | `program` („Katalog danych”) |
| Przełącznik, część okna, opis osoby, wybór jednej z kart | `parts::{toggle, part, labelled, hero, pick}` | `program` |
| Kilka dróg na początek (karta sama jest przyciskiem) | `parts::way` | `program` |
| Lista, a obok to, co wybrane (na telefonie okno od dołu) | `windows::beside`, `Grid::choose`, `Grid::stands`, `Grid::show`, `Org::quiet` | `program`, `events` |
| Początek długiego tekstu | `parts::peek` | `program`, `events` |
| Pole na każdy rodzaj danych, cały formularz | `form` (rodzaj pola wybiera kontrolkę) | `fields` |
| Okno, pytanie, menu przycisku | `windows` (`Window`, `question`, `menu`) | `windows` |
| Wgrywanie plików i folderów | `files` | `files` |
| Dyktowanie | `voice` | `voice` |
| Krótka wiadomość w rogu | `toasts` (`cx.say(..)`) | `news` |
| Góra ekranu, zakładki, wybór widoku, zwijana część | `head`, `parts` | `heads` |
| Rozmowa z modelem, praca agentów | `talk`, `compose`, `agents` | `talk` |
| Liczby, opis rzeczy, historia, alarmy | `cards` | `cards` |
| Wybór osoby, grupy, agenta | `people` | `cards` |
| Wczytywanie, postęp, błąd, kroki, czekanie na kogoś (`awaits`) | `busy` | `states` |
| Gotowa wartość do skopiowania | `Field::given` w `form` | `program` |
| Wykres | `chart` | `charts` |
| Co ile trwało i w czym (funkcje programu, kroki zadania) | `chart::flame` | `charts` |
| Co kiedy się działo i co kogo wywołało, od całej doby do jednej funkcji | `chart::spans` | `charts`, `program` („Zdarzenia”) |
| Karty w kolumnach | `board` | `boards` |
| Dzień, tydzień, miesiąc | `calendar` | `agenda` |
| Notatka | `writer` | `notes` |
| Kod, zapytanie, plik ustawień | `editor` | `code` |
| Dwie wersje obok siebie, konflikt | `changes` | `versions` |
| Powłoka serwera, dziennik zadania | `terminal`, `output` | `console` |
| Mapa powiązań, kto komu podlega | `relations`, `org` (na `plane`) | `maps` |
| Obwód kwantowy i stan kubitów | `quantum` | `quantum` |
| Wynik komórki notatnika | `outcome` | `outcomes` |
| Rozmowa głosowa, twarz asystenta | `call`, `face` | `call` |
| Nowa rzecz w krokach | `wizard` | `steps` |
| Działy ustawień, pasek niezapisanych zmian | `settings::{Sections, saves}` | `program` („Ustawienia”) |
| Ustawienie w wierszu: nazwa i opis z lewej, kontrolka z prawej | `Form::lines`, `settings::{line, lines}` | `program` („Ustawienia”) |
| Uprawnienia | `FieldKind::Right` w `grid` i `form` | `rights` |
| Tabela, lista, kafle, drzewo | `grid` | `scans`, `slow`, `events`, `buckets`, `detail`, `plain` |

**Grid** ma tylko te funkcje, które właściciel włączy w `Options`: szukanie, sortowanie, filtry,
szerokość i kolejność kolumn, zaznaczanie, dodawanie, zmianę, usuwanie, rozwijanie wiersza.
Zwykła mała lista nie potrzebuje żadnej z nich.

- `Look::Of { whole }` rysuje, jaka część limitu już poszła: żółto od 80%, czerwono od całości.
  Na telefonie ten pasek stoi pod nazwą wiersza.
- `Action::new(..).on(Rows::Any)` albo `Rows::Just(2)` daje przycisk przy zaznaczonych wierszach.
- `Look::Span { from, whole }` rysuje, kiedy coś trwało: w czasie wiersza najwyższego albo, gdy
  podano `whole`, w czasie całości. `Column::blank()` zostawia pustą komórkę zamiast „brak”.
- `Column::aside()` ustępuje, gdy brakuje miejsca, na przykład gdy obok otwarto szczegóły. Kolumny
  znikają od ostatniej, a kolumnę, którą ktoś sam pokazał, grid zostawia.
- Nazwa wiersza wchodzi na sąsiednią kolumnę z `blank()`, gdy ta jest pusta.
- `Look::When` pisze „dziś 13:52”, a w gałęzi drzewa samą godzinę z sekundami. `Look::Moment` pisze
  dzień także w gałęzi.
- `Grid::choose` zaznacza wiersz, o którym mówią szczegóły obok. Gdy wiersze zaznacza się też do
  wspólnych działań, robi to `Grid::stands`, a zaznaczone pola zostają osobno.
- `Options::uncounted` nie pisze, ile jest wierszy: przy drzewku miejsc mówi o tym każde miejsce.
- `Grid::show(nad_nim, wiersz)` rozwija drzewo do wiersza i do niego zjeżdża, także gdy gałęzie
  dopiero przychodzą z serwera. `show_at_first` robi to samo przy wejściu z odnośnika.
- `Options::turns` stawia przed szukaniem przełącznik na inną tabelę tego samego rodzaju, na
  przykład osoby, grupy i konta techniczne.
- Na telefonie liczba pod nazwą wiersza ma przed sobą nazwę kolumny, więc nazwij kolumnę tak,
  żeby dało się to przeczytać: „Tokeny 10 914 000”.

**Oś czasu** (`chart::spans`) bez nazw torów jest jednym polem: `Span::under` wiesza wywołane pod
tym, co je wywołało, a rzeczy równoległe stoją jedna pod drugą. `Spans::clock` daje pod osią
godziny, `choose` podświetla jedną rzecz i zjeżdża na nią, a drugie naciśnięcie daje jej całą
szerokość. `takes_wheel` oddaje osi kółko myszy; bez tego kółko przewija stronę. Oś i lista pod nią
pokazują zawsze to samo i wybór w jednej widać w drugiej.

**Schemat organizacji** (`org`) rysuje osoby albo jednostki. Karta jednostki (`Post::team`) pokazuje,
kto nią kieruje, twarze zespołu i wakaty. Kto nie ma nikogo pod sobą, stoi z sąsiadami w kolumnie,
więc duży schemat mieści się na ekranie bez pomniejszania. `Org::can` mówi, co można zrobić
z wybraną kartą, `Org::turns` stawia nad schematem przełącznik „Jednostki / Osoby”,
a `Post::changed` oznacza to, co zmienia szkic albo plan.

**Uprawnienia** wyglądają wszędzie tak samo. `Right::Has`: ma, nie ma, dziedziczy.
`Right::Level`: brak, odczyt, zapis, usuwanie albo dziedziczy; wyższy poziom zawiera niższe.
Dziedziczona wartość ma przerywaną ramkę, a jej podpowiedź mówi, skąd pochodzi.

**Kreator** działa jak dodawanie serwisu: najpierw wybór kafla, potem krótkie kroki, na końcu
wszystko jeszcze raz przed zapisaniem. Do każdego kroku można wrócić, nic nie przepada.

## Wygląd

Wartości są w jednym miejscu: `tentaflow-view/style/tokens.css`. W arkuszach używa się nazw
(`var(--tf-…)`), nie liczb.

- **Tło** jest ciemne i granatowe, karty odrobinę jaśniejsze, z cienką ramką. Bez poświat
  i bez unoszenia kart pod myszą.
- **Fiolet** (`--tf-accent-1`, `--tf-accent-2`) znaczy: tu można działać albo to jest wybrane.
  Jeden główny przycisk na ekran albo okno, reszta jest zwykła lub cicha.
- **Zielony, żółty, czerwony, niebieski** znaczą tylko stan: dobrze, uwaga, źle, wiadomość.
  Stan to kropka 7 px i spokojny tekst. Kolor nigdy nie jest jedynym znakiem.
- **Rodzaje rzeczy i serie wykresu** mają pięć osobnych kolorów `--tf-data-1..5`. Rzecz ma swój
  kolor na stałe, nie według miejsca na liście.
- **Pismo:** Manrope, a dla kodu JetBrains Mono. Treść 13 px, podpisy 12 px, najmniej 10 px.
  Zwykłe zdania, bez napisów wielkimi literami.
- **Wysokość** przycisku i pola: 32 px, mała 28 px. Pod palcem 40 i 36 px; robi to arkusz,
  kontrolka o tym nie wie.
- **Zaokrąglenia:** 6 px drobne znaki, 9 px przyciski i pola, 14 px karty, 16 px okna.
- **Odstępy:** 14 px między kartami, 8 px między rzeczami w wierszu.
- **Cała wysokość:** ekran z `Head::tall()` wypełnia okno i sam się nie przewija. Gdy w środku jest
  `parts::split`, pierwsza część wypełnia okno, a druga przewija się obok. Na wąskim ekranie obie
  stoją jedna pod drugą.
- **Bez:** kolorowych pasków z lewej strony, emoji zamiast ikon, ramek w ramkach, opisów, które
  powtarzają nazwę.

## Ruch

Czasy: 140 ms (`--tf-quick`) dla odpowiedzi na dotyk, 240 ms (`--tf-calm`) dla pojawiania się,
420 ms (`--tf-slow`) dla dużych powierzchni.

- To, co się pojawia, wchodzi; to, co znika, wychodzi (`leaves`). Zwijanie jest płynne.
- Rzecz przeniesiona jedzie na nowe miejsce, nie przeskakuje.
- **Bez migania:** szary kształt pokazuje się dopiero, gdy na dane czeka się dłużej niż 160 ms,
  i ma ten sam rozmiar co treść. Stare wiersze stoją, aż przyjdą nowe.
- Kto w systemie wybrał mniej ruchu, dostaje obraz, który stoi.
- To, co rusza się stale (twarz, fala głosu), jest sceną (`scene`) i nie dotyka reszty ekranu.

## Telefon

- Okno, menu i lista wyboru wychodzą od dołu jako arkusz.
- Droga w nagłówku skraca się do jednego kroku wstecz. Zakładki przewijają się w bok, a wybrana
  zawsze jest widoczna.
- W `things` dwa przyciski schodzą pod opis, żeby go nie ściskać.
- Przycisk w nagłówku, który nie jest najważniejszy, dostaje `.brief()`: na telefonie zostaje
  z niego sam obrazek.
- Kalendarz pokazuje dzień, schemat organizacji listę, a tabela listę, gdy właściciel wybrał
  ją w `Options::on_phone`. Wybiera się ją prawie zawsze.
- Klawiatura ekranowa nie zasłania pola, w którym się pisze.
- Nic nie zależy od najechania myszą: podpowiedź ma też zwykłą drogę.

## Słowa

- Zwykłe zdania po polsku, bez żargonu i bez nazw z kodu.
- Przycisk mówi, co się stanie: „Usuń zbiór”, nie „OK”.
- Błąd mówi, co się nie udało i co można zrobić.
- Pusta lista mówi, co tu będzie, i daje przycisk, żeby zacząć.
- Nazwy znane z menu zostają po angielsku: Addons, Clusters, Dashboard, Flow Builder, Mesh,
  Playground, Scheduler, Skills.
- Każde słowo kontrolki jest w pięciu językach w `tentaflow-view/words/`. Liczba z rzeczownikiem
  idzie przez `locale.count`, nigdy przez sklejanie.

## Dane

Grid, tablica, kalendarz, formularz i kreator biorą to samo źródło `Source`:

- `fields`: jakie są pola i jakiego rodzaju. Od rodzaju zależy, jak wartość wygląda, jak się ją
  filtruje i czym się ją zmienia.
- `can`: co wolno. Kontrolka nie pokazuje przycisku, który zostałby odrzucony.
- `load`: kawałek wierszy dla pytania z filtrem i sortowaniem.
- `facets`: jakie wartości są w kolumnie i ile ich jest.
- `apply`: dodanie, zmiana, przeniesienie, usunięcie i cofnięcie usunięcia.

Odpowiedź może być od razu (`Reply::Now`) albo później (`Reply::Later`). Dlatego kontrolka nie
wie, czy dane są w przeglądarce, czy na serwerze:

- `Memory` trzyma wiersze w przeglądarce. Dobre do kilkuset tysięcy wierszy, które i tak są
  potrzebne w całości.
- `Remote` (`tentaflow-view-web`) pyta serwer. Pytania i odpowiedzi idą w CBOR (`tentaflow-rows`:
  `Ask`, `Told`), po 100 wierszy naraz. Ekran daje mu tylko pola i funkcję, która wysyła bajty.
- Na serwerze odpowiada `tentaflow_rows::Table`: raz się mówi, gdzie są wiersze, co trzymają
  kolumny i które wiersze dana osoba może widzieć (`only`). Sortowanie, filtry, szukanie bez
  ogonków, drzewo i liczniki działają tak samo jak w `Memory`; test zadaje obu tysiące tych
  samych pytań. Zmiany sprawdza i zapisuje właściciel danych, nie `Table`.

Milion wierszy z bazy można obejrzeć tak:

```bash
cargo run --release -p tentaflow-rows --features sqlite --example million
# w drugim oknie: node mockups_unified/lib/serve.mjs, potem mockups_unified/rust.html?co=remote
```

Gdy serwer nie odpowiada, grid, tablica, kalendarz i wykres zostawiają to, co już wczytały, mówią
o tym i dają przycisk „Spróbuj ponownie”. Same nie pytają w kółko.

## Kontrolka w Ruście

Kontrolka to stan i dwie funkcje: `update` odpowiada na wiadomość, `view` opisuje, co widać.

```rust
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::{Control, Cx, Node};

struct Counter {
    many: u32,
}

#[derive(Clone)]
enum CounterMsg {
    More,
    Save,
}

impl Control for Counter {
    type Msg = CounterMsg;

    fn view(&self) -> Node<CounterMsg> {
        parts::line([
            Button::new(format!("Dodaj ({})", self.many)).icon("plus").sends(CounterMsg::More),
            Button::new("Zapisz").weight(Weight::Main).off(self.many == 0).sends(CounterMsg::Save),
        ])
    }

    fn update(&mut self, message: CounterMsg, cx: &mut Cx<CounterMsg>) {
        match message {
            CounterMsg::More => self.many += 1,
            // The owner decides what saving means.
            CounterMsg::Save => cx.emit("save", Vec::new()),
        }
    }
}
# fn main() {}
```

- **`tentaflow-view`** nie wie, że istnieje przeglądarka, i nie ma żadnych zależności. Rysuje
  przez `Surface`: dziś HTML (`tentaflow-view-web`), w testach zwykły tekst, kiedyś wgpu.
- Kontrolka w kontrolce: `Nested`. To, co wewnętrzna mówi, wraca do zewnętrznej. Czyta się ją
  i zmienia jak samą kontrolkę (`self.talk.put(…)`).
- **To, czego nic nie dotknęło, nie jest liczone od nowa.** `Nested` pilnuje tego samo. Długa
  lista rzeczy, które rzadko się zmieniają, trzyma przy każdej z nich `Look` (wzór: wiadomości
  w `talk.rs`). `view` nie może więc zależeć od niczego, co zmienia się poza `update`.
- Koszt mierzy `tentaflow-console/examples/pace.rs`: litera, porcja odpowiedzi, otwarcie rozmowy.
- Dzieci, które mogą zmienić kolejność albo zniknąć, mają `key`.
- Wiadomość, która nic nie zmienia na ekranie, ustawia `cx.draw = false`. Test pilnuje, żeby nie
  kłamała.
- Klasa ma główną regułę w jednym arkuszu w `tentaflow-view/style/`. Wszystkie klasy zaczynają
  się od `tv-` i żyją w shadow root, więc stary i nowy wygląd nie wchodzą sobie w drogę.
- Kod, nazwy i komentarze są po angielsku.
- Test używa kontrolki jak człowiek (`paper::Desk`): naciska to, co widać, i czyta to, co widać.

Mały, pełny przykład z danymi: `tentaflow-view-web/src/agenda.rs`.

## Ekran w programie

Ekran to kontrolka, która wie też, co dzieje się dookoła (`tentaflow-console/src/screen.rs`):
zaczyna, zmienia język, traci i odzyskuje serwer, schodzi z oczu i wraca. Wszystko, czego
potrzebuje, dostaje w `Of`: serwer, osobę, słowa i adres.

1. **Napisz ekran** w `tentaflow-console`: typ z `Control` i `Screen`.
2. **Pytaj serwer** przez `Server::ask(Pytanie)` albo `follow` dla odpowiedzi w kawałkach. Pytanie
   to jedna struktura w `asks.rs`: jak się nazywa w protokole i co przychodzi w odpowiedzi.
   Zerwane połączenie, ponowne łączenie i koniec sesji załatwia `Server`.
3. **Wstaw go do programu**, dwie linie: ekran w `match id` w `tentaflow-console-web/src/guest.rs`
   i `Router.register('nazwa', rustScreen('nazwa'))` w `www/js/app.js`. Stary moduł, jego style
   i słowa usuń w tej samej zmianie.

Ekran żyje do końca strony: odpowiedź modelu przychodzi dalej, gdy ktoś patrzy na inny ekran.
O innym ekranie mówi programowi `go`, a o tym, że ktoś na coś czeka, `holds`.

- To, czego ekran chce od przeglądarki (zegar, pamięć, pliki, dźwięk), jest w `Place`. W testach
  zastępuje ją `play::Stage`: zegar idzie, gdy test każe, a pytania czekają na odpowiedź testu.
- `Room` i `Door` (`guest.rs`) to ekran i logowanie w dzisiejszym programie. `Program` to cały
  program w Ruście, z menu; zastąpi dzisiejszy, gdy będą w nim wszystkie ekrany.
- Pliki dla przeglądarki buduje `tentaflow-core/build.rs` do `www/js/console/`.

## Czego jeszcze nie ma

- `Remote` podłączonego do połączenia konsoli z serwerem. Dziś pyta tylko serwer próbny.
- Powłoki serwera pod nowym `terminal`.
- Jasnego motywu.
- Prób na prawdziwym telefonie i z czytnikiem ekranu. Firefox i silnik Safari są sprawdzone na
  serwerze bez karty graficznej: wygląd i działanie tak, płynność ruchu nie. Wklejania zdjęć
  ze schowka w tych dwóch nie da się tam sprawdzić.

## Zanim pokażesz

- [ ] Każda rzecz na ekranie jest kontrolką z `tentaflow-view`.
- [ ] Otwieranie, zapisywanie i wiadomości są zgodne z częścią [Co kiedy](#co-kiedy).
- [ ] Widać stan zwykły, pusty, wczytywanie, błąd i brak uprawnień.
- [ ] Szerokości 390, 768 i 1280 px: nic nie wystaje, nic się nie nakłada.
- [ ] Da się wszystko zrobić samą klawiaturą i widać, gdzie ona jest.
- [ ] Długie nazwy, zero, jeden i tysiąc rzeczy wyglądają dobrze.
- [ ] Nic nie miga przy wczytywaniu, zwijaniu i przewijaniu.
- [ ] Słowa są w pięciu językach, a polskie przeczytane na głos brzmią naturalnie.
- [ ] Obejrzane w Chrome, Firefoxie i Safari.
- [ ] Testy: `cargo test -p tentaflow-view` i `cargo test -p tentaflow-rows --features sqlite`.
