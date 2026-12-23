# Template Addon

Wzór dodatku wbudowanego w TentaFlow: panel z kodem działającym w przeglądarce
(`#[client]`), funkcje serwera (`#[server]`), narzędzie dla modelu i obsługa
zdarzeń.

Taki dodatek buduje się razem z TentaFlow, jako pakiet w `tentaflow-core/addons/`.
Serwer nie przyjmie go z pliku ZIP, bo kod dla przeglądarki mogą mieć tylko
dodatki wbudowane. Dodatek do instalacji z ZIP zacznij od folderu `../template`,
instrukcja jest w jego `README.md`.

## Struktura

```
template-bundled/
├── Cargo.toml          # pakiet Rust, cecha `client` buduje client.wasm
├── manifest.toml       # nazwa, uprawnienia, sekcja [client]
├── SKILL.md            # kiedy model ma używać narzędzi
├── DESCRIPTION.md      # opis widoczny w katalogu
└── src/
    ├── lib.rs          # panel, funkcje #[server] i #[client]
    └── lifecycle.rs    # start, zatrzymanie, narzędzia, zdarzenia
```
