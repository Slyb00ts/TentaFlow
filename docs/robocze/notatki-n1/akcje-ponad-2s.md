# Akcje UI addonów, które mogą przekroczyć 2 s (inwentaryzacja N1, do decyzji o twardym limicie w N2)

Stan po N1 (2026-12-08). Limit w N1 jest mierzony (`tentaflow_addon_ui_action_over_budget_total` + ostrzeżenie w logu), nie przerywa akcji.

## contacts
- Akcje UI: lokalny SQL i ponowny render. Długa praca jest w narzędziach (`lookup_company_online`, `extract_from_text`, `compute_person_insights`), które nie biegną na torze UI.

## rag
- `ask-question`: flow zapytania (embeddingi, wyszukiwanie, reranker, LLM), do minut.
- `run-conflict-scan`, `run-conflict-resolve`, `run-entity-merge-scan`: wsady z wywołaniem modelu na element.
- `approve-escalated` (`run_escalated_apply`).
- `explore-graph`, `explore-neighbor`: SQL grafu.
- `delete-collection`, `delete-document`: rośnie z rozmiarem kolekcji.

## sdk-showcase
- Brak.

## tentavision
- `cameras-refresh` (sondy kolejnych kamer), `camera-add-submit`, `wizard-test`.
- `discover-scan` (ONVIF), `camera-add-show`.
- `search-reindex`, `search-submit`, `search-recent-pick`, `alarm-simulate` (embeddingi i wyszukiwanie wektorowe).
- `zone-select-camera`, `zone-frame-refresh`, `recordings-play`, render panelu nagrań (`host_recording_list`).
- `panel-navigate` do panelu powiązań: `build_storage_status_card` robi embedding i wyszukiwanie przy renderze.
- Do sprawdzenia: `reid-query`, `audit-doc-generate`.

## Notatki, translator
- Przepinane w N1 (strumień przez Core, analiza na tick usługi).

## Uwagi
- Tick biegnie na instancji usługowej z użytkownikiem, który uruchomił addon; komunikaty tła trafiają tylko do jego kart. Rozsyłanie zmian danych do wszystkich uprawnionych połączeń to kolekcje (4.3, N2).
- sdk-showcase i tentavision trzymają część stanu UI w pamięci instancji, wspólnej dla kart użytkownika.
