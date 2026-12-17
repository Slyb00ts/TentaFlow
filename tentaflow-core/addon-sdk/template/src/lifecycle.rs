// =============================================================================
// File: lifecycle.rs - TentaFlow template addon: lifecycle hooks, tool
// calling and event handling. Server module only (addon.wasm); client.wasm
// has none of them.
// =============================================================================

use tentaflow_addon_sdk::prelude::*;

// =============================================================================
// Lifecycle hooks - wymagane eksporty WASM
// =============================================================================

/// Wywolywane przy instalacji addonu.
/// Miejsce na jednorazowa inicjalizacje (np. tworzenie kluczy w storage).
#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    log::info("Template addon zainstalowany");

    // Zapisz domyslna konfiguracje w storage
    if let Err(e) = store_set("initialized", "true") {
        log::error(&format!("Blad inicjalizacji storage: {}", e));
        return 1;
    }

    0
}

/// Wywolywane przy uruchomieniu instancji addonu.
/// Rejestracja narzedzi i subskrypcja eventow.
#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    log::info("Template addon uruchomiony");

    // Zarejestruj narzedzie "hello" dla LLM tool calling
    register_tool(
        "hello",
        "Zwraca przykładowe powitanie. Użyj gdy użytkownik prosi o demonstrację addonu.",
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Imię osoby do powitania (opcjonalne)"
                }
            }
        }),
    );

    0
}

/// Wywolywane przy zatrzymaniu instancji addonu.
/// Czyszczenie zasobow, zapisanie stanu.
#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    log::info("Template addon zatrzymany");
    0
}

// =============================================================================
// Obsluga eventow
// =============================================================================

/// Wywolywane periodycznie przez AddonManager gdy manifest deklaruje sekcje
/// `[service]` z `tick_interval_ms`. Persistent state addonu (statyki Rust,
/// guest memory) przezywa miedzy tickami - tu jest miejsce na pull/polling
/// long-running pracy (np. odczyt kolejnej klatki z kamery i jej analiza).
///
/// `timestamp_ms` to UTC unix ms z momentu wywolania.
/// Zwroc 0 dla success, niezero = blad (host loguje + emit'uje event
/// "addon.tick_error", petla kontynuuje).
///
/// Brak eksportu tej funkcji jest OK - host wykryje przez `get_typed_func`
/// i pominie tick (addon dziala wtedy tylko event-driven, ale ma persistent
/// state).
#[no_mangle]
pub extern "C" fn on_tick(_timestamp_ms: i64) -> i32 {
    // Template nie ma service mode - placeholder. Removeable.
    0
}

/// Wywolywane gdy addon otrzyma event z event bus.
/// Parametry: wskaznik i dlugosc CBOR `EventDelivery` w pamieci WASM.
#[no_mangle]
pub extern "C" fn on_event(event_ptr: i32, event_len: i32) -> i32 {
    let event = match read_event_delivery(event_ptr, event_len) {
        Ok(event) => event,
        Err(e) => {
            log::error(&format!("Blad dekodowania eventu: {}", e));
            return 1;
        }
    };

    log::info(&format!("Otrzymano event: {}", event.event_type));

    0
}

// =============================================================================
// Obsluga requestow (tool calls, UI actions)
// =============================================================================

/// Glowny handler requestow z hosta - obsluguje tool calls i akcje UI.
/// Parametry:
/// - input_ptr/input_len: CBOR `ToolRequest` (tool, params, user_id)
/// - out_ptr/out_cap: bufor na odpowiedz (CBOR)
/// - out_len_ptr: wskaznik na dlugosc odpowiedzi (4 bajty LE)
#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    // Params as JSON: the tools below work with serde_json.
    let request = match read_json_tool_request(input_ptr, input_len) {
        Ok(request) => request,
        Err(e) => {
            let error_response = json!({"error": format!("Błąd parsowania requestu: {}", e)});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error_response);
        }
    };
    let (tool_name, params) = (request.tool, request.params);

    // Dispatchuj po nazwie narzedzia
    let result = match tool_name.as_str() {
        "hello" => handle_hello(&params),
        _ => json!({"error": format!("Nieznane narzędzie: {}", tool_name)}),
    };

    write_json_response(out_ptr, out_cap, out_len_ptr, &result)
}

// =============================================================================
// Implementacje narzedzi
// =============================================================================

/// Narzedzie "hello" - zwraca przykladowe powitanie
fn handle_hello(params: &Value) -> Value {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Świecie");

    log::info(&format!("Wywolano hello z parametrem name='{}'", name));

    json!({
        "message": format!("Cześć, {}! Pozdrowienia z Template Addon!", name),
        "status": "ok"
    })
}

// =============================================================================
// Przyklad uzycia proxy sieciowego (Network API)
// =============================================================================

// Wymaga uprawnienia "network" w [permissions] i zatwierdzonych regul w [[network_rules]].
//
// Przyklad polaczenia TCP z baza danych:
// let conn = network_connect("my_database").expect("Polaczenie z baza");
// network_send(conn, b"SELECT 1").expect("Wyslanie zapytania");
// let mut buf = [0u8; 4096];
// let n = network_recv(conn, &mut buf).expect("Odebranie odpowiedzi");
// network_close(conn).expect("Zamkniecie polaczenia");
//
// Kody bledow:
// -8  = regula nie znaleziona w manifescie
// -9  = regula nie zatwierdzona przez admina
// -10 = limit polaczen (max 10) przekroczony
// -11 = polaczenie o podanym ID nie istnieje
// -12 = blad nawiazywania polaczenia (DNS, timeout, odmowa)
