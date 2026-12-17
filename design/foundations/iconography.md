# Ikonografia

Ikony TentaFlow to wyłącznie kontury SVG (stroke, nie fill) rysowane z jednego
zestawu geometrii. Zero emoji, zero icon fontów - zasada 4.3 w
[`../README.md`](../README.md). Stan 2026-12-15, zweryfikowany w kodzie: jest
**jeden sprite**, inline w `www/index.html`, wspólny dla powłoki hosta i
protokołu UI addonów. Osobny plik `www/img/icons.svg` (`icon-*`, stroke 1.5)
został usunięty: ładowany przez `<use href="/img/icons.svg#...">` z
`Cache-Control: no-cache` był rewalidowany przez Chrome przy każdym nowym
`<use>` (kilkanaście żądań na jedno otwarcie panelu).

## Jeden sprite, dwa sposoby użycia

| | Powłoka hosta (`tf-*`, strony admin/user) | Protokół UI addonów (`IconRef`) |
|---|---|---|
| Plik geometrii | inline `<svg data-role="sprite">` w `www/index.html` | ten sam sprite |
| Liczba symboli | 221 `<symbol id="i-*">` | podzbiór: każda nazwa `IconName` ma swój `i-*` |
| Konwencja `id` | `i-<name>` | `i-<name>`, nazwa z wire `snake_case` zamieniona na kebab (`arrow_left` → `i-arrow-left`, `components/icon-name.js` `safeIconName`) |
| `stroke-width` | 1.75 (`.icon` w `css/style.css`) | 1.75 (`.tf-icon` w `css/controls.css`: `fill: none`, `stroke: currentColor`) |
| Rozmiary | `.icon` 16px / `.icon-lg` 20px / `.icon-xl` 24px (px, stałe) | `.tf-icon--size-xs…xl` 0.875em…2em (em, względne) |
| Konsument | `tf-*` komponenty (light DOM), CSS `.icon*` po całym `www/css` | `sdk-runtime/icon-renderer.js` → `IconRef.kind === 'named'`; też `tf-empty-state`, `tf-section-card`, `tf-stat-card`, `tf-segmented`, `tf-searchbox` |
| Lista dozwolonych nazw | brak whitelisty - dowolny `id` obecny w sprite'cie | `ICON_NAMES` w `icon-renderer.js`, lustro nazw z `tentaflow-sdk-spec/src/protocol/ui/icon_name.rs` |

`www/js/components/icon-sprite.test.js` pilnuje, że każda nazwa `IconName`
ma symbol `i-<name>` w sprite'cie - brakujący symbol to czerwony test, nie
pusta ikona u addonu. Znana usterka: `www/index.html` ma **dwa**
`<symbol id="i-key">` - duplikat `id` w SVG jest niezdefiniowany w
specyfikacji i zależny od przeglądarki; do naprawienia.

Trzeci, jeszcze inny system rozmiarów istnieje w [`tokens/tokens.json`](../tokens/tokens.json)
→ `control.icon_size` (`xs/sm/md/lg/xl` = 12/16/20/24/32 px) - to jest
**docelowa, kanoniczna skala `IconSize`** współdzielona z `tentaflow-sdk-spec`.
Żadna z dwóch klas rozmiarów (`.icon*` hosta i `.tf-icon--size-*` addonów) nie odwzorowuje jej 1:1 dziś: `.icon`/`.icon-lg`/
`.icon-xl` pokrywa tylko 16/20/24 (brakuje 12 i 32, dorabianych ad-hoc jako
inline `width`/`height` po CSS stron), a `.tf-icon--size-*` używa jednostek
`em` zależnych od `font-size` kontekstu, nie stałych px. Nowy kod powinien
celować w skalę `IconSize` z tokenów, nie w istniejące klasy `.icon-lg`/`.icon-xl`
(ich nazwy nie odpowiadają wartościom tokenów - `.icon-lg` = 20px = token `md`,
`.icon-xl` = 24px = token `lg`).

## Anatomia symbolu

```text
<symbol id="i-<name>" viewBox="0 0 24 24">
  <path d="…"/>       fill: none, stroke: currentColor
</symbol>
```

| Właściwość | Wartość | Token |
|---|---|---|
| `viewBox` | `0 0 24 24` zawsze | - |
| `fill` | `none` | - |
| `stroke` | `currentColor` - dziedziczy kolor tekstu/tone kontenera | `color.themes.dark.tone.*.fg` |
| `stroke-linecap` / `stroke-linejoin` | `round` / `round` | - |
| `stroke-width` domyślny | 1.75 | `control.icon_stroke.default` |
| `stroke-width` przy `≤ 14 px` | 2.0 | `control.icon_stroke.small` |
| `stroke-width` przy `≥ 32 px` | 1.5 | `control.icon_stroke.large` |

Grubszy stroke na małych rozmiarach kompensuje utratę czytelności przy
skalowaniu w dół; cieńszy na dużych zapobiega efektowi "grubej kreski" na
ikonach 32 px+. Reguła jest zdefiniowana w `tokens.json`, ale nie jest jeszcze
zautomatyzowana w CSS - dziś większość reguł `.icon` w `css/*.css` ustawia
`stroke-width` ręcznie per selektor (patrz np. `.nav-section .heading .icon`
→ `stroke-width: 2` przy 13px, `.icon-think` itp.) zamiast liczyć z rozmiaru.

## `IconSize` - skala kanoniczna

| Token | px | Typowe użycie |
|---|---|---|
| `xs` | 12 | ikony w metadanych, chipach, `caption` |
| `sm` | 16 | domyślny rozmiar w przyciskach/inputach (`control.height.sm/md`) |
| `md` | 20 | nagłówki sekcji, `tf-detail-header` |
| `lg` | 24 | ikony akcji, avatary ikon, `tf-empty-state` |
| `xl` | 32 | hero/empty-state duże ikony |

## Użycie w HTML

```html
<svg class="icon" aria-hidden="true">
  <use href="#i-settings"/>
</svg>
```

- Ikona dekoracyjna obok tekstu → `aria-hidden="true"` na `<svg>`, etykieta
  nosi tekst obok.
- Ikona samodzielna (icon-only button) → `aria-hidden="true"` na `<svg>` +
  `aria-label` na przycisku-hoście, nigdy odwrotnie.
- W protokole addonów `IconRef` renderuje się przez `renderIcon()`
  (`sdk-runtime/icon-renderer.js`), które samo nadaje `aria-hidden="true"` i
  `focusable="false"`; etykieta zawsze przychodzi z komponentu-rodzica
  (Button, MenuItem, …), nigdy z `IconRef` samego.

## Pułapka Shadow DOM

`<use href="#i-…">` wewnątrz shadow roota **nie widzi** symboli zdefiniowanych
w light DOM (ograniczenie specyfikacji/przeglądarek - potwierdzone w
komentarzu `shared-styles.js:38-41`). Komponenty renderujące się w shadow DOM
muszą sklonować sprite lokalnie:

```js
import { injectSpriteIntoShadow } from './shared-styles.js';
// w constructor()/connectedCallback() komponentu:
injectSpriteIntoShadow(this.shadowRoot);
```

`injectSpriteIntoShadow()` szuka `svg[data-role="sprite"]` (albo
`body > svg[aria-hidden="true"]`) w dokumencie, klonuje go raz (cache w module
`_cachedSprite`), zeruje `width`/`height` i chowa (`position: absolute`,
`overflow: hidden`). Klon jest tworzony leniwie przy pierwszym komponencie
shadow-DOM, który go zażąda - nie przy starcie aplikacji.

## Dodawanie nowej ikony

### Do powłoki hosta (`i-*`, strony admin/user)

1. Zacznij od źródła w stylu Lucide/Heroicons (ISC/MIT) - outline 24×24,
   jedna rodzina wizualna z resztą sprite'a.
2. Zoptymalizuj SVG (usuń `id`/`class` ze ścieżek, zaokrąglij współrzędne,
   usuń zbędne grupy) - sprite ma pozostać lekki, bo ładuje się inline przy
   każdym starcie strony.
3. Dodaj `<symbol id="i-<name>" viewBox="0 0 24 24">…</symbol>` do
   `www/index.html` w bloku `<svg data-role="sprite">`. Sprawdź, że `id` jest
   unikalny (patrz usterka `i-key` wyżej - nie powielaj).
4. Nie ma osobnego pliku katalogu ikon host-owych do zaktualizowania - jedynym
   miejscem prawdy jest sam sprite w `index.html`. Jeśli dodajesz ikonę do
   nawigacji/komponentu, użyj `<svg class="icon"><use href="#i-<name>"/></svg>`.

### Do protokołu UI addonów (`IconRef`)

1. Symbol trafia do tego samego sprite'a co ikony hosta, a nazwa do
   whitelisty - inaczej addon dostanie `TypeError: unknown icon`:
   - `www/index.html`: `<symbol id="i-<name>" viewBox="0 0 24 24">…</symbol>`
     (konwencja `id`: nazwa z `_` zamienionym na `-`), jeśli jeszcze nie ma.
   - `tentaflow-sdk-spec/src/protocol/ui/icon_name.rs`: nowy wariant enuma
     `IconName` (właściciel nazwy - decoder protokołu odrzuca nieznane nazwy).
   - `www/js/sdk-runtime/icon-renderer.js`: dopisz `snake_case` nazwę do
     `ICON_NAMES` (lustro whitelisty z `icon_name.rs`; musi być identyczne).
   `icon-sprite.test.js` wykrywa nazwę bez symbolu.
2. Zaktualizuj wpis w `docs/ADDON_UI_COMPONENT_CATALOG_v1.md` (katalog ikon
   dostępnych addonom), jeśli katalog ją wymienia.
3. Addon używa jej przez `IconRef`, nie bezpośrednio przez `<use>`:
   `{ kind: 'named', name: 'my_icon', size: 'md', tone: 'primary' }`.

## Lista ikon

Jedynym źródłem listy jest sam sprite - ręcznie prowadzona tabela rozjeżdża
się z nim. Aktualną listę daje:

```bash
grep -o '<symbol id="i-[a-z0-9-]*"' tentaflow-core/www/index.html | sort -u
```

Host nie ma `i-warning`/`i-danger` jako ikon stanu powłoki - stany
ostrzeżenia/błędu w powłoce hosta idą przez `i-alert` + klasę `tone`.

## Jak ikony rysuje natywny renderer (planowane)

W repozytorium TentaFlow nie ma dziś kodu natywnego renderera ikon - dokument
`docs/TENTAENGINE_INTEGRATION_PLAN.md`, na który wskazuje `design/README.md`,
jeszcze nie istnieje. Poniższe jest planem opartym na zweryfikowanym prior
art z silnika TentaEngine (`crates/tenta-render-gpu/shaders/shader_text.wgsl`),
nie na zaimplementowanym kodzie ikon:

- TentaEngine renderuje dziś tekst przez **atlas pokrycia** (coverage atlas):
  `atlas_tex` to tekstura alpha, `fs_main` próbkuje `s.a` i mnoży przez
  `u.color` - `return vec4(u.color.rgb, u.color.a * s.a)`. Kolor glifu = kolor
  UI, nie kolor zapieczony w atlasie.
- Plan dla ikon: ta sama technika, jeden atlas pokrycia **per `IconSize`**
  (12/16/20/24/32 px), wypiekany offline z tego samego źródła wektorowego co
  sprite web (Lucide-style outline), tintowany `currentColor`/`tone.fg` w
  fragment shaderze - identycznie jak glify tekstu.
- Wektorowe rysowanie ścieżek ikon (bez wypiekania do atlasu, dla dowolnej
  skali) jest odłożone na później - koszt tesselacji per klatka nie jest
  uzasadniony dla stałego, małego zestawu ikon UI.
- Renderer natywny konsumowałby jeden zestaw nazw ikon (docelowo `IconName`
  z `tentaflow-sdk-spec`, bo to jedyna strona, która ma formalną, wersjonowaną
  whitelistę), tak jak dziś robi to sprite w HTML.

## Checklist dla autora strony

- [ ] Ikona pochodzi z istniejącego `id` w sprite'cie (`i-*`; dla UI addonów
      nazwa `IconName`) - nie wklejasz inline SVG per strona.
- [ ] `viewBox="0 0 24 24"`, brak `fill` poza `none`, `stroke="currentColor"`.
- [ ] Rozmiar z `IconSize` (`control.icon_size`), nie dowolny px.
- [ ] Ikona dekoracyjna → `aria-hidden="true"`; ikona samodzielna →
      `aria-label` na hoście (przycisku/linku), nie na `<svg>`.
- [ ] Komponent renderuje się w shadow DOM → wywołany `injectSpriteIntoShadow()`
      przed pierwszym `<use>`.
- [ ] Nowa ikona dostępna addonom ma symbol w sprite'cie i nazwę w
      `icon_name.rs` + `ICON_NAMES`, nie tylko jedno z nich.
- [ ] Brak nowego duplikatu `id` w `index.html` (sprawdź `grep 'id="i-<nazwa>"'`).
