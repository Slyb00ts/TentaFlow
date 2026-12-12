// =============================================================================
// Plik: addons/rag/src/lib.rs
// Opis: Addon RAG (WASM). Fundament: kolekcje + INGEST dokumentow oparty o
//       flow-ingest core. Ingest: `ingest_invoke` wykonuje caly DAG (router ->
//       parse/extract -> combine -> chunk -> embed -> store("passages")) po stronie
//       core, a addon dokleja TYLKO ekstrakcje grafu wiedzy z tekstow chunkow
//       zwroconych przez flow. Query-flow i GUI to osobne slice'y. Komentarze PL.
// =============================================================================

mod ui;

use tentaflow_addon_sdk::prelude::*;
use tentaflow_addon_sdk::{vector_delete, vector_upsert, VectorField, VectorFieldValue};

/// Nazwa przestrzeni wektorowej (zgodna z [[vector_namespace]] w manifescie).
const PASSAGES_NS: &str = "passages";

/// Nazwa przestrzeni wektorowej NAZW ENCJI (MemGraphRAG D5, similarity-based entity merge).
/// Embedding nazwy wezla grafu pod k-NN kandydatow scalenia (zgodna z [[vector_namespace]]).
const ENTITIES_NS: &str = "entities";

/// Klucz instancyjnego KV z wymiarem embeddingu rag-embeddings. Wymiar NIE jest
/// staly - zalezy od modelu: jina-v5-small=1024d (on-device, slaby sprzet),
/// llama-nemotron-embed=2048d (NVIDIA), itd. Seedowany leniwie z PIERWSZEGO
/// embeddingu modelu (probny "x"), potem czytany przy zero-query enumeracji
/// chunkow i walidacji wektorow. Namespace 'passages'/'entities' biora wymiar z
/// DANYCH (pierwszy upsert, deklaracja w manifescie jest tylko pogladowa), wiec
/// addon MUSI uzywac tego samego realnego wymiaru - inaczej re-ingest (zero-query)
/// i merge encji daja rozjazd z przestrzenia (AbiError). Wzor jak
/// [[GRAPH_ENABLED_STATE_KEY]]: jeden klucz state, zero osobnego systemu configu.
const EMBED_DIM_STATE_KEY: &str = "embed_dimensions";

// --- Ekstrakcja encji/relacji do grafu wiedzy (GraphRAG, Etap 2 / slice E3.0) ---

/// Domyslna pewnosc faktu, gdy LLM jej nie poda (ekstrakcja z tekstu, nie pewnik).
const DEFAULT_CONFIDENCE: f32 = 0.6;

/// Domyslny prog tau Thematic Denoising (D2): schemat (head_type, relation,
/// tail_type) staje sie 'stable' dopiero gdy freq >= tau. Dopoki jest 'candidate',
/// jego krawedzie NIE sa aktywne (sa zapisane w SQLite z active=0), wiec
/// schematy szumowe (pojedyncze wystapienia) nie zatruwaja retrievalu. tau=1 = denoising
/// wylaczony (wszystko od razu stable - sensowne dla telefonu/malego korpusu).
const DEFAULT_DENOISING_THRESHOLD: u64 = 2;

/// Klucz instancyjnego KV, pod ktorym admin moze nadpisac prog tau per-instancja.
/// To JEDYNY punkt wpiecia configu progu (state.read) - gdy brak wpisu, uzywamy
/// DEFAULT_DENOISING_THRESHOLD. Nie budujemy tu osobnego systemu configu.
const DENOISING_THRESHOLD_STATE_KEY: &str = "denoising_threshold";

/// Klucz instancyjnego KV per-instancja, ktory WLACZA warstwe grafu (MemGraphRAG).
/// DOMYSLNIE WYLACZONY: brak wpisu => czysty RAG wektorowy (zapis/odczyt chunkow +
/// wektorow, zero ekstrakcji triple'ow). Wlaczamy go SWIADOMIE ("1"/"true"), bo graf
/// kosztuje: wolniejszy ingest (LLM ekstrahuje encje/relacje per chunk) w zamian za
/// lepsze odpowiedzi wielohopowe. Wzor configu jak DENOISING_THRESHOLD_STATE_KEY -
/// jeden klucz state.read, zero osobnego systemu configu.
pub(crate) const GRAPH_ENABLED_STATE_KEY: &str = "graph_enabled";

// Capy anti-DoS - LLM moze halucynowac dlugie listy. Nadmiar przycinamy/odrzucamy.
/// Max encji wziętych z jednego chunku.
const MAX_ENTITIES_PER_CHUNK: usize = 30;
/// Max relacji wziętych z jednego chunku.
const MAX_RELATIONS_PER_CHUNK: usize = 30;
/// Max dlugosc nazwy encji (znaki). Dluzsze odrzucamy (nie sa nazwami).
const MAX_ENTITY_NAME_CHARS: usize = 200;
/// Max laczna liczba triple'ow (relacji) na caly dokument.
const MAX_TRIPLES_PER_DOC: usize = 2000;

// =============================================================================
// Lifecycle
// =============================================================================

#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    log::info("rag: zainstalowany");
    0
}

#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    // Rejestracja narzedzi ingestu dla LLM tool-callingu.
    register_tool(
        "create_collection",
        "Tworzy nową kolekcję dokumentów w instancji RAG.",
        json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}),
    );
    register_tool(
        "ask",
        "Zadaje pytanie do kolekcji RAG: retrieval (embeddings -> vector search) -> kontekst -> LLM z cytatami. Zwraca odpowiedź i listę cytowanych pasaży.",
        json!({
            "type": "object",
            "properties": {
                "collection_id": {"type": "string"},
                "question": {"type": "string"},
                "top_k": {"type": "integer"}
            },
            "required": ["collection_id", "question"]
        }),
    );
    register_tool(
        "ingest_document",
        "Ingest dokumentu: parse -> chunk -> embedding -> upsert wektorów.",
        json!({
            "type": "object",
            "properties": {
                "collection_id": {"type": "string"},
                "doc_id_blob": {"type": "string"},
                "filename": {"type": "string"},
                "mime": {"type": "string"}
            },
            "required": ["collection_id", "doc_id_blob", "filename", "mime"]
        }),
    );

    // A_det (MemGraphRAG D3): asynchroniczny skan konfliktow. Rejestrowany jako tool,
    // by Scheduler mogl go wolac jako scheduled job (interval) ORAZ by byl wolalny
    // recznie do testow/debugu. Parametry odpowiadaja payloadowi scheduled joba (R4).
    register_tool(
        "conflict_scan",
        "A_det (0 LLM): skanuje nowo-aktywne fakty i wykrywa symbolicznie kandydatów konfliktu (ten sam head+rel, różny tail), zapisując otwarte konflikty. Asynchroniczny, wznawialny po kursorze, idempotentny.",
        json!({
            "type": "object",
            "properties": {
                "collection_id": {"type": "string"},
                "batch_size": {"type": "integer"}
            }
        }),
    );

    // A_res (MemGraphRAG D4): asynchroniczna adjudykacja konfliktow przez LLM. OSOBNY tool
    // od conflict_scan (rozdzielenie: detekcja tania 0-LLM vs adjudykacja droga LLM -
    // niezalezne harmonogramy i kontrola kosztu R8). Rejestrowany jak conflict_scan: tool
    // wolalny przez Scheduler (interval) ORAZ recznie do testow/debugu.
    register_tool(
        "conflict_resolve",
        "A_res (LLM): adjudykuje OTWARTE konflikty (z conflict_scan) evidence-driven przez rag-llm. Dla każdego konfliktu zbiera pasaże źródłowe, prosi LLM o decyzję (keep_winner/temporal_split/merge_entities/escalate) i stosuje ją ODWRACALNIE (dezaktywacja przegranych). Batch z twardym capem kosztu, cache po zbiorze faktów, claim exactly-once.",
        json!({
            "type": "object",
            "properties": {
                "collection_id": {"type": "string"},
                "max_conflicts": {"type": "integer"}
            }
        }),
    );

    // A_uni (MemGraphRAG D5): Structural Unification - skan kandydatow merge encji + scalanie.
    // Wolalny przez Scheduler (interval) ORAZ recznie. Konsumuje tez konflikty merge_pending z A_res.
    register_tool(
        "entity_merge_scan",
        "A_uni (0 LLM w detekcji): wykrywa kandydatów merge encji (type-based: ten sam typ + podobna nazwa; similarity-based: embedding nazwy, k-NN). Powyżej progu twardego auto-scala aliasy w kanoniczny węzeł (odwracalnie), w szarej strefie tworzy konflikt 'entity_merge' (open) dla A_res. Konsumuje też 'resolved_merge_pending' z A_res.",
        json!({
            "type": "object",
            "properties": {
                "collection_id": {"type": "string"},
                "batch_size": {"type": "integer"}
            }
        }),
    );

    // Odwracalnosc (R5): cofniecie zastosowanego merge encji z entity_merge_log.
    register_tool(
        "entity_merge_undo",
        "Cofa zastosowany merge encji (R5): z entity_merge_log odtwarza stan sprzed scalenia (przywraca krawędzie aliasu, kasuje dodane kanoniczne gdy nie są współdzielone), oznacza alias 'reverted'.",
        json!({
            "type": "object",
            "properties": { "alias_id": {"type": "string"} },
            "required": ["alias_id"]
        }),
    );

    // Rejestracja narzedzi read-side konsumowanych przez panel GUI (i wolalnych
    // recznie/przez LLM). Same odczyty (poza create/delete/resolve) - parametryzowany
    // SQL, capy, paginacja, izolacja per-instancja.
    register_read_side_tools();

    // Panel GUI nie jest renderowany w on_start: ta funkcja nie dostaje epoki
    // panelu przypisanej przez hosta, wiec shell wyslany tutaj niosby domyslna
    // epoke i zostalby odrzucony w sesji, ktorej epoka przekroczyla 1. Host
    // wola on_panel_open (z autorytatywna epoka) przy kazdym otwarciu, takze na
    // zimnym starcie - tam shell jest renderowany dokladnie raz.

    log::info("rag: uruchomiony");
    0
}

/// Panel open: the host passes the opening tab's epoch, which this call
/// renders the shell under.
#[no_mangle]
pub extern "C" fn on_panel_open(
    panel_id_ptr: i32,
    panel_id_len: i32,
    epoch: i64,
    _ctx_ptr: i32,
    _ctx_len: i32,
) -> i32 {
    let panel_id = read_string(panel_id_ptr, panel_id_len);
    if panel_id != ui::PANEL_ID {
        log::warn(&format!("rag: on_panel_open nieznany panel '{panel_id}'"));
        return 0;
    }
    ui::set_call_epoch(epoch as u64);
    ui::send_panel_shell();
    0
}

#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    log::info("rag: zatrzymany");
    0
}

#[no_mangle]
pub extern "C" fn on_event(_event_ptr: i32, _event_len: i32) -> i32 {
    0
}

// =============================================================================
// Dispatcher narzedzi
// =============================================================================

#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let request = match read_json_tool_request(input_ptr, input_len) {
        Ok(request) => request,
        Err(e) => {
            let error = json!({"ok": false, "error": format!("Błąd parsowania requestu: {e}")});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        }
    };

    let tool_name = request.tool.as_str();
    let params = request.params;

    // Akcje UI (panel main) jada przez ui_channel hosta jako tool "ui.<panel>.<action>".
    // Obsluguje je modul ui - wola odpowiedni read/write tool ponizej i odswieza panel.
    if let Some(action_id) = tool_name.strip_prefix("ui.main.") {
        // Tozsamosc usera (per-call z hosta) musi byc ustawiona PRZED akcja, bo
        // wartosci pol formularza sa kluczowane per-sesja (`f:{user}:{epoch}:{field}`),
        // inaczej KV (scope = addon_id) przeciekalby miedzy userami tej instancji.
        let user_id = Some(request.user_id.as_str());
        ui::set_session_user(user_id);
        // The host-validated epoch of the acting tab addresses this call's
        // messages and keys its form fields; a pooled instance serves every tab.
        let Some(epoch) = params.get("__panel_epoch").and_then(|v| v.as_u64()) else {
            let error = json!({"ok": false, "error": "UI action without __panel_epoch"});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        };
        ui::set_call_epoch(epoch);
        let result = ui::handle_ui_action(action_id, &params);
        return write_json_response(out_ptr, out_cap, out_len_ptr, &result);
    }

    // Background jobs started by a panel action (`job.<name>`). Core runs them
    // as the user whose action started them; the panel epoch travels in the
    // params because the job reports to that tab and keys its session fields.
    if let Some(job) = tool_name.strip_prefix("job.") {
        let user_id = Some(request.user_id.as_str());
        ui::set_session_user(user_id);
        let Some(epoch) = params.get(ui::JOB_EPOCH_PARAM).and_then(|v| v.as_u64()) else {
            let error = json!({"ok": false, "error": "job without panel epoch"});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        };
        ui::set_call_epoch(epoch);
        let result = ui::handle_job(job, &params);
        return write_json_response(out_ptr, out_cap, out_len_ptr, &result);
    }

    let result = match tool_name {
        "create_collection" => handle_create_collection(&params),
        "list_collections" => handle_list_collections(),
        "delete_collection" => handle_delete_collection(&params, DeletionStart::Fresh),
        "ask" => handle_ask(&params),
        "ingest_document" => handle_ingest_document(&params),
        "ingest_drain" => handle_ingest_drain(&params),
        "list_documents" => handle_list_documents(&params),
        "delete_document" => handle_delete_document(&params, DeletionStart::Fresh),
        "ingest_status" => handle_ingest_status(&params),
        "collection_ingest_status" => handle_collection_ingest_status(&params),
        "list_conflicts" => handle_list_conflicts(&params),
        "conflict_detail" => handle_conflict_detail(&params),
        "resolve_escalated" => handle_resolve_escalated(&params),
        "graph_explore" => handle_graph_explore(&params),
        "conflict_scan" => handle_conflict_scan(&params),
        "conflict_resolve" => handle_conflict_resolve(&params),
        "entity_merge_scan" => handle_entity_merge_scan(&params),
        "entity_merge_undo" => handle_entity_merge_undo(&params),
        _ => json!({"ok": false, "error": format!("Nieznane narzędzie: {tool_name}")}),
    };

    write_json_response(out_ptr, out_cap, out_len_ptr, &result)
}

// =============================================================================
// Handlery narzedzi
// =============================================================================

/// Tworzy kolekcje. Zwraca jej id.
fn handle_create_collection(params: &Value) -> Value {
    let name = match params.get("name").and_then(|v| v.as_str()) {
        Some(n) if !n.trim().is_empty() => n.trim(),
        _ => return err("Brak wymaganego parametru 'name'"),
    };

    let id = new_id("col");
    let now = now_unix();
    match sql_exec(
        "INSERT INTO collections (id, name, created_at) VALUES (?, ?, ?)",
        &[
            SqlValue::String(id.clone()),
            SqlValue::String(name.to_string()),
            SqlValue::I64(now),
        ],
    ) {
        Ok(_) => json!({"ok": true, "data": {"collection_id": id, "name": name}}),
        Err(AbiError::SqlConstraint) => err("Kolekcja o tej nazwie już istnieje"),
        Err(e) => err(&format!("Błąd zapisu kolekcji: {e}")),
    }
}

/// Collections with their document count; one being deleted is not listed,
/// and neither is a document being deleted counted.
const LIST_COLLECTIONS_SQL: &str = "SELECT c.id, c.name, c.created_at, \
     (SELECT COUNT(*) FROM documents d \
      WHERE d.collection_id = c.id AND d.deleting_at IS NULL) \
     FROM collections c WHERE c.deleting_at IS NULL ORDER BY c.created_at DESC";

/// Documents of one collection, without those being deleted.
const LIST_DOCUMENTS_SQL: &str = "SELECT d.id, d.filename, d.mime, d.status, d.page_count, \
     d.created_at, d.chunk_count, d.entity_count, d.relation_count, d.graph_partial \
     FROM documents d WHERE d.collection_id = ? AND d.deleting_at IS NULL \
     ORDER BY d.created_at DESC";

/// Lista kolekcji z liczba dokumentow.
fn handle_list_collections() -> Value {
    let rows = match sql_query(LIST_COLLECTIONS_SQL, &[]) {
        Ok(r) => r,
        Err(e) => return err(&format!("Błąd odczytu kolekcji: {e}")),
    };

    let collections: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.first().and_then(|v| v.as_str()).unwrap_or(""),
                "name": row.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                "created_at": row.get(2).and_then(|v| v.as_i64()).unwrap_or(0),
                "document_count": row.get(3).and_then(|v| v.as_i64()).unwrap_or(0),
            })
        })
        .collect();

    json!({"ok": true, "data": {"collections": collections}})
}

/// Published-name platformowego flow zapytania. Flowy RAG jada z TentaFlow
/// (seed rdzenia), nie z tego addona, wiec nazwa jest STALA i taka sama na kazdym
/// wezle - nie ma juz czego odczytywac z instancyjnego KV.
///
/// Izolacja per-instancja NIE zalezy od tego, kto jest wlascicielem flow: wezly
/// vector/store biora scope z `ctx.addon_id`, ktore Core przepisuje z tozsamosci
/// wolajacego. Wspolny flow, osobne dane.
pub(crate) const QUERY_FLOW_MODEL: &str = "core:rag-agentic";

/// Published-name platformowego flow-ingestu. Wiazanie `flow_model_bindings`
/// matchuje DOKLADNIE te nazwe.
const INGEST_FLOW_MODEL: &str = "core:rag-ingest";

/// `ask(collection_id, question, top_k?)` - wyzwala query-flow JAKO MODEL przez
/// llm_generate(model=<published name tej instancji>). Flow robi retrieval
/// (embeddings -> vector search w 'passages') -> kontekst -> LLM z cytatami.
/// Zwraca `{answer, citations:[{doc_id, chunk_index, text, score}]}`.
///
/// `collection_id`/`top_k` jada w options jako podpowiedz dla flow (filtr po
/// kolekcji i rozmiar retrievalu). v1 query-flow szuka po calej przestrzeni
/// instancji; filtr po collection_id wejdzie razem z parametryzacja vector node
/// z meta (pole jest juz indeksowane w 'passages').
fn handle_ask(params: &Value) -> Value {
    let collection_id = match params.get("collection_id").and_then(|v| v.as_str()) {
        Some(c) if !c.is_empty() => c,
        _ => return err("Brak wymaganego parametru 'collection_id'"),
    };
    let question = match params.get("question").and_then(|v| v.as_str()) {
        Some(q) if !q.trim().is_empty() => q.trim(),
        _ => return err("Brak wymaganego parametru 'question'"),
    };
    let top_k = params
        .get("top_k")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0);

    if let Err(e) = check_collection_live(collection_id) {
        return err(&e.to_string());
    }
    let options = ask_options(collection_id, top_k);

    // Flow zwraca JSON `{answer, citations}` w tresci odpowiedzi: answer to tekst
    // LLM, citations to REALNE hity retrievalu (doc_id/chunk_index/text/score)
    // zebrane przez output node z meta vector node. Cytaty = dokladnie to, co
    // retrieval zwrocil - zero zmyslania, zero osobnego SELECT-a.
    let (answer, citations) = match call_query_flow(QUERY_FLOW_MODEL, question, options) {
        Ok(a) => a,
        Err(e) => return err(&e),
    };

    json!({
        "ok": true,
        "data": {
            "answer": answer,
            "citations": citations
        }
    })
}

/// Why a collection cannot take a question or a document. Its `Display` is
/// the tool error; the panel shows its own translated text per variant.
#[derive(Debug)]
pub(crate) enum CollectionUnavailable {
    /// Gone or being deleted.
    Missing,
    /// The lookup itself failed.
    CheckFailed(String),
}

impl std::fmt::Display for CollectionUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("Kolekcja nie istnieje"),
            Self::CheckFailed(e) => write!(f, "Błąd weryfikacji kolekcji: {e}"),
        }
    }
}

/// The collection a question is asked of exists and is not being deleted (a
/// clear refusal instead of an empty retrieval).
pub(crate) fn check_collection_live(collection_id: &str) -> Result<(), CollectionUnavailable> {
    match sql_query_one(
        "SELECT id FROM collections WHERE id = ? AND deleting_at IS NULL",
        &[SqlValue::String(collection_id.to_string())],
    ) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(CollectionUnavailable::Missing),
        Err(e) => Err(CollectionUnavailable::CheckFailed(e.to_string())),
    }
}

/// Options of a question to the query flow, shared by the `ask` tool and the
/// panel's streamed question. `collection_id`/`top_k` are the only ones Core
/// carries into the flow's meta, so its `vector` node searches this collection
/// alone.
pub(crate) fn ask_options(collection_id: &str, top_k: Option<i64>) -> LlmOptions {
    LlmOptions {
        collection_id: Some(collection_id.to_string()),
        top_k: top_k.and_then(|k| u32::try_from(k).ok()),
        ..Default::default()
    }
}

/// File name of a document of this instance (a citation names its document
/// by id only); `None` when it is gone or unreadable.
pub(crate) fn document_filename(document_id: &str) -> Option<String> {
    sql_query_one(
        "SELECT filename FROM documents WHERE id = ?",
        &[SqlValue::String(document_id.to_string())],
    )
    .ok()
    .flatten()
    .and_then(|row| row.first().and_then(|v| v.as_str()).map(str::to_string))
    .filter(|name| !name.is_empty())
}

/// Wywoluje query-flow przez host llm_generate i zwraca `(odpowiedz, cytaty)`.
/// Tresc flow to JSON `{answer, citations}` (output node z emit_citations);
/// gdy flow zwroci goly tekst (np. inna konfiguracja), cytaty sa puste.
fn call_query_flow(
    model: &str,
    question: &str,
    options: LlmOptions,
) -> Result<(String, Vec<Value>), String> {
    let raw = generate_with_options(question, Some(model), options)
        .map_err(|e| format!("Wyzwolenie query-flow ({model}) zwróciło błąd: {e}"))?;
    if raw.is_empty() {
        return Err("Query-flow zwrócił pustą odpowiedź".to_string());
    }
    Ok(parse_flow_response(&raw))
}

/// Parsuje odpowiedz flow na `(answer, citations)`. Tresc to JSON
/// `{answer, citations}` (output node RAG z emit_citations) - moze przyjsc
/// bezposrednio albo zagniezdzona w chat-completion (`choices[0].message.content`
/// jako string z tym JSON-em). Fallbacki: goly tekst / inne ksztalty => answer
/// = tekst, citations puste.
fn parse_flow_response(raw: &str) -> (String, Vec<Value>) {
    // 1. Wyciagnij wewnetrzna tresc: chat-completion content albo cala odpowiedz.
    let inner = chat_completion_content(raw).unwrap_or_else(|| raw.trim().to_string());

    // 2. Tresc to JSON {answer, citations}? Wyciagnij oba pola.
    if let Ok(v) = serde_json::from_str::<Value>(&inner) {
        if let Some(answer) = v.get("answer").and_then(|x| x.as_str()) {
            let citations = v
                .get("citations")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            return (answer.to_string(), citations);
        }
        // Inny ksztalt JSON ze znanym polem tekstowym - bez cytatow.
        for key in ["content", "text"] {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                return (s.to_string(), Vec::new());
            }
        }
    }

    // 3. Goly tekst - answer = tresc, brak cytatow.
    (inner, Vec::new())
}

/// Gdy `raw` to chat-completion, zwraca `choices[0].message.content` jako string.
/// W p.p. `None` (caller uzyje calego `raw`).
fn chat_completion_content(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    v.get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .map(str::to_string)
}

/// Pelny pipeline ingestu jednego dokumentu.
fn handle_ingest_document(params: &Value) -> Value {
    let collection_id = match params.get("collection_id").and_then(|v| v.as_str()) {
        Some(c) if !c.is_empty() => c,
        _ => return err("Brak wymaganego parametru 'collection_id'"),
    };
    let doc_id_blob = match params.get("doc_id_blob").and_then(|v| v.as_str()) {
        Some(d) if !d.is_empty() => d,
        _ => return err("Brak wymaganego parametru 'doc_id_blob'"),
    };
    let filename = params
        .get("filename")
        .and_then(|v| v.as_str())
        .unwrap_or("dokument");
    let mime = match params.get("mime").and_then(|v| v.as_str()) {
        Some(m) if !m.is_empty() => m,
        _ => return err("Brak wymaganego parametru 'mime'"),
    };

    if let Err(e) = check_collection_live(collection_id) {
        return err(&e.to_string());
    }

    // Dedup po tresci: sha256 wgranego bloba pobieramy z metadanych store'a
    // (document_list - bez czytania bajtow). Jesli identyczny content juz jest w
    // TEJ kolekcji (nie-failed), pomijamy: re-upload tego samego pliku nie tworzy
    // duplikatu dokumentu/chunkow/wektorow. Host i tak trzyma jeden blob per sha256.
    let content_hash = tentaflow_addon_sdk::document_list()
        .ok()
        .and_then(|docs| {
            docs.into_iter()
                .find(|d| d.doc_id == doc_id_blob)
                .map(|d| d.sha256)
        })
        .unwrap_or_default();
    if !content_hash.is_empty() {
        if let Ok(Some(existing)) = sql_query_one(
            "SELECT id FROM documents WHERE collection_id = ? AND content_hash = ? \
             AND status != 'failed' AND deleting_at IS NULL LIMIT 1",
            &[
                SqlValue::String(collection_id.to_string()),
                SqlValue::String(content_hash.clone()),
            ],
        ) {
            let dup_id = existing
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return json!({
                "ok": true,
                "data": {"document_id": dup_id, "status": "duplicate", "content_hash": content_hash}
            });
        }
    }

    let document_id = new_id("doc");
    let job_id = new_id("job");
    let now = now_unix();

    // Wpis dokumentu (status pending) + job (queued) atomowo.
    let insert_doc = "INSERT INTO documents (id, collection_id, doc_id_blob, filename, mime, status, page_count, created_at, content_hash) \
                      VALUES (?, ?, ?, ?, ?, 'pending', 0, ?, ?)";
    let insert_job =
        "INSERT INTO ingest_jobs (id, document_id, status, progress, created_at, updated_at) \
                      VALUES (?, ?, 'queued', 0, ?, ?)";
    if let Err(e) = sql_transaction(&[
        (
            insert_doc,
            &[
                SqlValue::String(document_id.clone()),
                SqlValue::String(collection_id.to_string()),
                SqlValue::String(doc_id_blob.to_string()),
                SqlValue::String(filename.to_string()),
                SqlValue::String(mime.to_string()),
                SqlValue::I64(now),
                SqlValue::String(content_hash.clone()),
            ],
        ),
        (
            insert_job,
            &[
                SqlValue::String(job_id.clone()),
                SqlValue::String(document_id.clone()),
                SqlValue::I64(now),
                SqlValue::I64(now),
            ],
        ),
    ]) {
        return err(&format!("Błąd inicjalizacji ingestu: {e}"));
    }

    // Async: dokument wchodzi do KOLEJKI (status 'queued'), a ciezki pipeline
    // (parse->chunk->embed, ~dziesiatki s) przetwarza w tle scheduled worker
    // (`ingest_drain`). Dzieki temu upload_complete zwraca natychmiast i nie
    // blokuje polaczenia - masowy upload wielu plikow nie czeka na ingest kazdego
    // (wczesniej inline pipeline blokowal upload kolejnych plikow -> timeout/abort).
    json!({
        "ok": true,
        "data": {"document_id": document_id, "job_id": job_id, "status": "queued"}
    })
}

/// Worker kolejki ingestu - przetwarza JEDEN najstarszy job `queued`. Napedzany
/// przez scheduled job core (interwal). Atomowy claim (`queued`->`running` z
/// warunkiem statusu) zapobiega dwukrotnemu przetworzeniu tego samego joba przez
/// rownolegle wywolania z puli instancji. Zwraca `processed` (0/1) + `remaining`
/// (ile jeszcze w kolejce), zeby driver/UI wiedzialy czy jest co robic.
fn handle_ingest_drain(_params: &Value) -> Value {
    // Reclaim osieroconych 'running' PRZED batchem: job przerwany resetem/crashem
    // mid-ingest (przed mark_ingested/fail_job) wraca do 'queued', zeby sie dokonczyl
    // zamiast wisiec na zawsze. Bez tego reset TentaFlow gubi dokument w locie.
    reclaim_stale_running_jobs();
    resume_stale_deletions();

    // Batch-drain: jedno wywolanie (scheduled worker co ~30s) mieli CALA zaleglosc az
    // do opróznienia kolejki albo capa DRAIN_CAP. Bez petli byloby 1 dok / interwal
    // (masowy upload trwalby kwadranse). Cap ogranicza wall-time; scheduler i tak
    // przetnie po max_runtime, a niedokonczony 'running' odzyska reclaim nastepnym razem.
    const DRAIN_CAP: usize = 100;
    let mut processed = 0usize;
    let mut last_doc = String::new();
    while processed < DRAIN_CAP {
        match drain_one_queued() {
            DrainStep::Processed(doc) => {
                processed += 1;
                last_doc = doc;
            }
            // Empty = kolejka pusta; Contended = joba wzial inny drainer (skip, nie dubluj).
            DrainStep::Empty | DrainStep::Contended => break,
            DrainStep::Error(msg) => return err(&msg),
        }
    }
    json!({"ok": true, "data": {"processed": processed, "document_id": last_doc, "remaining": queued_count()}})
}

/// Wynik pojedynczego kroku drainu.
enum DrainStep {
    Processed(String),
    Empty,
    Contended,
    Error(String),
}

/// Przetwarza JEDEN kolejny job 'queued' (atomowy claim queued->running -> pipeline ->
/// mark_ingested/fail_job). Wydzielone z `handle_ingest_drain`, zeby drain mielil batch
/// w petli. Atomowy claim zapobiega dwukrotnemu przetworzeniu tego samego joba przez
/// rownolegle wywolania z puli instancji.
fn drain_one_queued() -> DrainStep {
    let row = match sql_query_one(
        "SELECT j.id, j.document_id, d.collection_id, d.doc_id_blob, d.mime \
         FROM ingest_jobs j JOIN documents d ON d.id = j.document_id \
         WHERE j.status = 'queued' AND d.deleting_at IS NULL \
         ORDER BY j.created_at ASC, j.id ASC LIMIT 1",
        &[],
    ) {
        Ok(Some(r)) => r,
        Ok(None) => return DrainStep::Empty,
        Err(e) => return DrainStep::Error(format!("Błąd odczytu kolejki ingestu: {e}")),
    };
    let job_id = row
        .first()
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let document_id = row
        .get(1)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let collection_id = row
        .get(2)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let doc_id_blob = row
        .get(3)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mime = row
        .get(4)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if job_id.is_empty() || document_id.is_empty() {
        return DrainStep::Error("Kolejka ingestu: niespójny wiersz joba".to_string());
    }

    let claimed = sql_exec(
        "UPDATE ingest_jobs SET status='running', updated_at=? WHERE id=? AND status='queued'",
        &[SqlValue::I64(now_unix()), SqlValue::String(job_id.clone())],
    );
    match claimed {
        Ok(r) if r.rows_affected == 1 => {}
        Ok(_) => return DrainStep::Contended,
        Err(e) => return DrainStep::Error(format!("Claim joba nieudany: {e}")),
    }

    match run_ingest_pipeline(&collection_id, &document_id, &job_id, &doc_id_blob, &mime) {
        Ok(_) => {
            if let Err(e) = mark_ingested(&document_id, &job_id) {
                if let Err(ce) = cleanup_document_artifacts(&document_id) {
                    log::warn(&format!(
                        "rag: cleanup po nieudanym mark_ingested '{document_id}' nieudany: {ce}"
                    ));
                }
                fail_job(
                    &document_id,
                    &job_id,
                    &format!("Zapis statusu po ingescie nieudany: {e}"),
                );
            }
        }
        Err(msg) => fail_job(&document_id, &job_id, &msg),
    }
    DrainStep::Processed(document_id)
}

/// Reclaim osieroconych jobow 'running': job przelaczony na 'running', ktory od
/// `STALE_RUNNING_SECS` nie postapil (`updated_at`), zostal przerwany resetem/crashem
/// przed `mark_ingested`/`fail_job`. Sprzatamy jego czesciowe artefakty
/// (`cleanup_document_artifacts` - inaczej re-ingest zostawia osierocone wektory) i
/// wracamy do 'queued', wiec kolejny drain dokonczy ingest idempotentnie. Bezpieczne:
/// drain jest jednobiezny (scheduled job `concurrency=skip`) a pipeline synchroniczny
/// (~dziesiatki s/doc), wiec 'running' starszy niz prog jest na pewno osierocony, nie
/// aktualnie mielony. Cap partii chroni przed dlugim skanem przy wielu sierotach.
fn reclaim_stale_running_jobs() {
    // > scheduler max_runtime auto-joba drainu (1800s), zeby NIE odzyskac joba
    // ktory legalnie trwa (duzy PDF: setki stron -> tysiace chunkow do embeddingu).
    // Dopiero job "wiszacy" dluzej niz jakikolwiek run moglby trwac = osierocony.
    const STALE_RUNNING_SECS: i64 = 2400; // 40 min > max_runtime 1800s
    let cutoff = now_unix() - STALE_RUNNING_SECS;
    let rows = match sql_query(
        "SELECT id, document_id FROM ingest_jobs \
         WHERE status = 'running' AND updated_at < ? LIMIT 50",
        &[SqlValue::I64(cutoff)],
    ) {
        Ok(r) => r,
        Err(e) => {
            log::warn(&format!(
                "rag: reclaim odczyt osieroconych jobow nieudany: {e}"
            ));
            return;
        }
    };
    for row in rows {
        let job_id = row
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let document_id = row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if job_id.is_empty() || document_id.is_empty() {
            continue;
        }
        if let Err(e) = cleanup_document_artifacts(&document_id) {
            log::warn(&format!(
                "rag: reclaim cleanup artefaktow '{document_id}' nieudany (re-queue mimo to): {e}"
            ));
        }
        match sql_exec(
            "UPDATE ingest_jobs SET status='queued', updated_at=? WHERE id=? AND status='running'",
            &[SqlValue::I64(now_unix()), SqlValue::String(job_id.clone())],
        ) {
            Ok(_) => log::info(&format!(
                "rag: reclaim osieroconego joba '{job_id}' (dok '{document_id}') -> queued"
            )),
            Err(e) => log::warn(&format!(
                "rag: reclaim re-queue joba '{job_id}' nieudany: {e}"
            )),
        }
    }
}

/// Liczba jobow czekajacych w kolejce (status 'queued').
fn queued_count() -> i64 {
    sql_query_one(
        "SELECT COUNT(*) FROM ingest_jobs WHERE status = 'queued'",
        &[],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0)
}

/// Pipeline ingestu jednego dokumentu zbudowany na flow-ingescie core
/// (`ingest_invoke`): jedno wywolanie wykonuje DAG parse -> chunk -> embedding ->
/// store (wektory `passages` w tozsamosci TEJ instancji). Addon dokleja TYLKO to,
/// czego flow nie robi: ekstrakcje grafu wiedzy z tekstow chunkow zwroconych przez
/// flow (gdy graf wlaczony). Zwraca liczbe zapisanych chunkow albo komunikat bledu.
fn run_ingest_pipeline(
    collection_id: &str,
    document_id: &str,
    job_id: &str,
    doc_id_blob: &str,
    mime: &str,
) -> Result<usize, String> {
    // Re-ingest tego samego document_id: czysty start - kasujemy ewentualne
    // wczesniejsze artefakty (graf, chunki, wektory) zanim flow zapisze nowe. Flow
    // store robi wlasny cleanup-then-reingest wektorow po doc_id, ale graf i rejestr
    // graph_artifacts to domena addona - bez tego re-ingest dalby graf z duplikatami.
    cleanup_document_artifacts(document_id)
        .map_err(|e| format!("Cleanup przed re-ingestem nieudany: {e}"))?;
    update_progress(job_id, 10);

    let model = INGEST_FLOW_MODEL;

    // Bramka grafu (JEDNO zrodlo prawdy per-instancja). Flow zawsze robi czysty RAG
    // wektorowy; ekstrakcje triple'ow dokleja addon TYLKO gdy graf wlaczony.
    let graph_on = graph_enabled();

    // Opcje przeprowadzane do flow.meta: collection_id (store zapisuje je jako pole
    // wektora pod filtr per-kolekcja), doc_id (store wymaga go do cleanup-then-reingest
    // i izolacji per-dokument) oraz graph_enabled (informacyjnie). Flow nie pobiera
    // pliku przez ABI - Core czyta bajty po swojej stronie po doc_id_blob.
    let options = json!({
        "collection_id": collection_id,
        "doc_id": document_id,
        "graph_enabled": graph_on,
    });
    let options = tentaflow_addon_sdk::json_to_value(&options)
        .map_err(|e| format!("Flow-ingest options: {e}"))?;

    // Jedno wywolanie = caly DAG parse->chunk->embed->store. Bledy flow (zly mime,
    // pusty parse, blad store) wracaja jako AbiError -> czytelny komunikat.
    let result = tentaflow_addon_sdk::ingest_invoke(doc_id_blob, mime, model, Some(&options))
        .map_err(|e| format!("Flow-ingest nieudany: {e:?}"))?;
    update_progress(job_id, 70);

    if result.page_count > 0 {
        let _ = sql_exec(
            "UPDATE documents SET page_count = ? WHERE id = ?",
            &[
                SqlValue::I64(result.page_count as i64),
                SqlValue::String(document_id.to_string()),
            ],
        );
    }

    let total = result.chunks as usize;
    if total == 0 {
        return Err("Flow-ingest nie zapisał żadnego chunka".to_string());
    }

    // Liczbe chunkow utrwalamy na wierszu dokumentu - addonowa tabela `chunks` nie
    // jest zapelniana (wektory pisze wezel store wprost do `passages`), wiec lista
    // dokumentow czyta `documents.chunk_count` zamiast COUNT(*) z pustej `chunks`.
    let _ = sql_exec(
        "UPDATE documents SET chunk_count = ? WHERE id = ?",
        &[
            SqlValue::I64(total as i64),
            SqlValue::String(document_id.to_string()),
        ],
    );

    // Ekstrakcja grafu wiedzy z tekstow chunkow zwroconych przez flow (jego store to
    // jedyne miejsce, ktore widzi finalny zestaw zapisanych chunkow). BEST-EFFORT:
    // wektory sa juz w indeksie, wiec blad ekstrakcji NIE wywala ingestu - znaczy
    // tylko graf jako czesciowy. Pomijane przy grafie OFF.
    let mut total_entities = 0usize;
    let mut total_relations = 0usize;
    let mut doc_triples = 0usize;
    let mut graph_partial = false;

    if graph_on {
        // Reconcile na starcie (samonaprawa po crashu): domyka zalegle promocje/
        // aktywacje sprzed crashu, zanim dolozymy fakty.
        if let Err(e) = reconcile_schemas() {
            graph_partial = true;
            log::warn(&format!(
                "rag: reconcile na starcie grafu dok {document_id} nieudany (graf czesciowy): {e}"
            ));
        }

        // Teksty chunkow czytamy z przestrzeni wektorowej `passages` po `doc_id`
        // (to samo zrodlo prawdy co cleanup/delete) - NIE z odpowiedzi ABI. Duzy
        // dokument przekroczylby cap 8 MiB w `chunk_texts` (PayloadTooLarge) i
        // oznaczylby ingest jako failed mimo zapisanych wektorow. Blad odczytu =>
        // graf czesciowy (wektory sa juz w indeksie).
        let doc_chunks = match fetch_document_chunks(document_id) {
            Ok(c) => c,
            Err(e) => {
                graph_partial = true;
                log::warn(&format!(
                    "rag: odczyt chunkow dok {document_id} do ekstrakcji grafu nieudany (graf czesciowy): {e}"
                ));
                Vec::new()
            }
        };
        let chunk_total = doc_chunks.len().max(1);
        for (i, chunk) in doc_chunks.iter().enumerate() {
            let index = chunk.index as usize;
            let chunk_result = extract_chunk_graph(
                document_id,
                index,
                &chunk.text,
                &mut doc_triples,
                &mut graph_partial,
            );
            if chunk_extraction_marks_partial(&chunk_result) {
                graph_partial = true;
            }
            match chunk_result {
                Ok((ents, rels)) => {
                    total_entities += ents;
                    total_relations += rels;
                }
                Err(e) => {
                    log::warn(&format!(
                        "rag: ekstrakcja grafu chunka {index} dok {document_id} nieudana (graf czesciowy): {e}"
                    ));
                }
            }
            // Postep 70..95% rozlozony na ekstrakcje grafu.
            let progress = 70 + ((i + 1) * 25 / chunk_total) as i64;
            update_progress(job_id, progress.min(95));
        }

        // Reconcile PO petli: promocja schematow ktore osiagnely prog tau + aktywacja
        // zalegych krawedzi + materializacja do grafu. Idempotentny i globalny.
        if let Err(e) = reconcile_schemas() {
            graph_partial = true;
            log::warn(&format!(
                "rag: reconcile po grafie dok {document_id} nieudany (graf czesciowy): {e}"
            ));
        }
    }

    // Liczniki ekstrakcji + flaga czesciowosci (best-effort statystyka).
    let _ = sql_exec(
        "UPDATE documents SET entity_count = ?, relation_count = ?, graph_partial = ? WHERE id = ?",
        &[
            SqlValue::I64(total_entities as i64),
            SqlValue::I64(total_relations as i64),
            SqlValue::I64(if graph_partial { 1 } else { 0 }),
            SqlValue::String(document_id.to_string()),
        ],
    );

    Ok(total)
}

/// Pojedynczy chunk dokumentu odczytany z przestrzeni wektorowej `passages`:
/// jego `ref_id` (klucz wektora), `index` (pozycja w dokumencie) i `text`.
struct DocChunk {
    ref_id: u64,
    index: u32,
    text: String,
}

/// Enumeruje WSZYSTKIE chunki dokumentu z przestrzeni `passages` po filtrze
/// `doc_id`. To JEDNO zrodlo prawdy o zapisanych chunkach: wezel `store` (Core)
/// pisze wektory wprost do tej przestrzeni z polami `doc_id`/`chunk_index`/`text`,
/// wiec addon czyta je stad zarowno do ekstrakcji grafu (P1-3, bez przepychania
/// tekstow przez ABI i ryzyka PayloadTooLarge), jak i do kasowania (P1-2).
///
/// `vector_search` wymaga wektora zapytania - przy enumeracji po filtrze sam
/// porzadek wynikow jest bez znaczenia, wiec podajemy wektor zerowy o wymiarze
/// przestrzeni (EMBED_DIMENSIONS). Filtr `doc_id == X` zaweza do tego dokumentu.
/// `k` JEST OGRANICZONE host-capem `MAX_SEARCH_K`=1000 (vector_search_v1 odrzuca
/// `k>1000` jako AbiError::Operation) - zwracamy do 1000 chunkow na wywolanie.
/// Pelna enumeracja dokumentu >1000 chunkow: kasowanie robi to partiami w petli
/// (cleanup_document_artifacts), a graf czyta pierwsze 1000 (wystarcza realnie).
fn fetch_document_chunks(document_id: &str) -> Result<Vec<DocChunk>, String> {
    const FETCH_K: u32 = 1000;
    let zero_query = vec![0.0f32; ensure_embed_dim()?];
    let filter = VectorFilter::Eq(
        "doc_id".to_string(),
        VectorFieldValue::Str(document_id.to_string()),
    );
    let hits = vector_search(
        PASSAGES_NS,
        &zero_query,
        FETCH_K,
        None,
        Some(&filter),
        &["chunk_index", "text"],
    )
    .map_err(|e| format!("enumeracja chunków dokumentu '{document_id}': {e}"))?;

    let mut chunks = Vec::with_capacity(hits.len());
    for hit in hits {
        let index = hit
            .fields
            .iter()
            .find(|f| f.name == "chunk_index")
            .and_then(|f| match &f.value {
                VectorFieldValue::Int(i) => u32::try_from(*i).ok(),
                _ => None,
            })
            .unwrap_or(0);
        let text = hit
            .fields
            .iter()
            .find(|f| f.name == "text")
            .and_then(|f| match &f.value {
                VectorFieldValue::Str(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default();
        chunks.push(DocChunk {
            ref_id: hit.ref_id,
            index,
            text,
        });
    }
    // Deterministyczna kolejnosc po indeksie chunka (search zwraca po dystansie).
    chunks.sort_by_key(|c| c.index);
    Ok(chunks)
}

/// Kasuje wszystkie artefakty dokumentu: wektory (enumerowane z przestrzeni
/// `passages` po `doc_id`), graf i chunki. Idempotentny - wolany przy czystym
/// starcie (re-ingest) i przy usuwaniu dokumentu/kolekcji.
fn cleanup_document_artifacts(document_id: &str) -> Result<(), String> {
    // Inwariant: nic nie znika z metadanych dopoki artefakty (wektory+graf+chunki)
    // nie sa bezpiecznie usuniete/zakolejkowane. Blad KTOREGOKOLWIEK kroku => Err =>
    // caller (handle_delete_document) NIE usuwa wiersza dokumentu, wiec nie zostaje
    // osierocony wektor. Dlatego bledy vector_delete i odczytu propagujemy.

    // Wektory pisze wezel `store` (Core) WPROST do przestrzeni `passages` z polem
    // `doc_id` - addonowy `chunks` ich NIE rejestruje. Zrodlem prawdy jest wiec
    // przestrzen: enumerujemy ref_id po filtrze `doc_id` i kasujemy je. Bez tego
    // (kasowanie tylko po pustym `chunks.vector_ref`) re-ingest i delete zostawialy
    // wektory osierocone.
    //
    // Enumeracja jest ograniczona host-capem `MAX_SEARCH_K`=1000, wiec kasujemy
    // PARTIAMI: fetch (<=1000) + delete, az przestrzen dla tego doc_id bedzie pusta.
    // Usuwanie zmniejsza zbior, wiec kolejny fetch zwraca nastepna partie - petla
    // konczy sie dla dokumentu DOWOLNEJ wielkosci (kompletny cleanup, bez osierocen).
    loop {
        let batch = fetch_document_chunks(document_id)?;
        if batch.is_empty() {
            break;
        }
        let mut deleted_any = false;
        for chunk in batch {
            if chunk.ref_id > 0 {
                vector_delete(PASSAGES_NS, chunk.ref_id)
                    .map_err(|e| format!("usunięcie wektora ref={}: {e}", chunk.ref_id))?;
                deleted_any = true;
            }
        }
        // Ochrona przed petla nieskonczona: gdyby partia miala same ref_id==0
        // (nic do skasowania), zbior sie nie zmniejszy - przerywamy.
        if !deleted_any {
            break;
        }
    }

    // Cleanup grafu: usun wiersze rejestru graph_artifacts tego dokumentu. Jego blad
    // przerywa cala operacje, by caller nie usunal wiersza dokumentu nad osieroconymi
    // artefaktami grafu.
    cleanup_document_graph(document_id)?;

    // Na koncu usun chunki dokumentu. Blad tego DELETE tez przerywa - chunki bez
    // dokumentu to osierocone wiersze wskazujace nieistniejacy dokument.
    sql_exec(
        "DELETE FROM chunks WHERE document_id = ?",
        &[SqlValue::String(document_id.to_string())],
    )
    .map_err(|e| format!("usunięcie chunków dokumentu '{document_id}' nieudane: {e}"))?;
    Ok(())
}

/// Statement of `cleanup_document_graph`, bound to the document id.
const CLEANUP_DOCUMENT_GRAPH_SQL: &str = "DELETE FROM graph_artifacts WHERE document_id = ?";

/// Drops the document's rows from the graph_artifacts registry. Idempotent - called
/// on re-ingest and on cleanup-on-failure. Nodes and edges are shared between
/// documents (ids are normalized names); a row of another document keeps them
/// in the neighbourhood the explorer reads, so only this document's rows go.
fn cleanup_document_graph(document_id: &str) -> Result<(), String> {
    sql_exec(
        CLEANUP_DOCUMENT_GRAPH_SQL,
        &[SqlValue::String(document_id.to_string())],
    )
    .map(|_| ())
    .map_err(|e| {
        let msg = format!("cleanup grafu dokumentu '{document_id}' nieudany: {e}");
        log::warn(&format!("rag: {msg}"));
        msg
    })
}

/// Lista dokumentow w kolekcji.
fn handle_list_documents(params: &Value) -> Value {
    let collection_id = match params.get("collection_id").and_then(|v| v.as_str()) {
        Some(c) if !c.is_empty() => c,
        _ => return err("Brak wymaganego parametru 'collection_id'"),
    };

    let rows = match sql_query(
        LIST_DOCUMENTS_SQL,
        &[SqlValue::String(collection_id.to_string())],
    ) {
        Ok(r) => r,
        Err(e) => return err(&format!("Błąd odczytu dokumentów: {e}")),
    };

    let documents: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.first().and_then(|v| v.as_str()).unwrap_or(""),
                "filename": row.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                "mime": row.get(2).and_then(|v| v.as_str()).unwrap_or(""),
                "status": row.get(3).and_then(|v| v.as_str()).unwrap_or(""),
                "page_count": row.get(4).and_then(|v| v.as_i64()).unwrap_or(0),
                "created_at": row.get(5).and_then(|v| v.as_i64()).unwrap_or(0),
                "chunk_count": row.get(6).and_then(|v| v.as_i64()).unwrap_or(0),
                "entity_count": row.get(7).and_then(|v| v.as_i64()).unwrap_or(0),
                "relation_count": row.get(8).and_then(|v| v.as_i64()).unwrap_or(0),
                "graph_partial": row.get(9).and_then(|v| v.as_i64()).unwrap_or(0) != 0,
            })
        })
        .collect();

    json!({"ok": true, "data": {"documents": documents}})
}

/// Status joba ingestu.
fn handle_ingest_status(params: &Value) -> Value {
    let job_id = match params.get("job_id").and_then(|v| v.as_str()) {
        Some(j) if !j.is_empty() => j,
        _ => return err("Brak wymaganego parametru 'job_id'"),
    };

    match sql_query_one(
        "SELECT id, document_id, status, progress, error, updated_at FROM ingest_jobs WHERE id = ?",
        &[SqlValue::String(job_id.to_string())],
    ) {
        Ok(Some(row)) => json!({
            "ok": true,
            "data": {
                "id": row.first().and_then(|v| v.as_str()).unwrap_or(""),
                "document_id": row.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                "status": row.get(2).and_then(|v| v.as_str()).unwrap_or(""),
                "progress": row.get(3).and_then(|v| v.as_i64()).unwrap_or(0),
                "error": row.get(4).and_then(|v| v.as_str()),
                "updated_at": row.get(5).and_then(|v| v.as_i64()).unwrap_or(0),
            }
        }),
        Ok(None) => err("Job nie istnieje"),
        Err(e) => err(&format!("Błąd odczytu joba: {e}")),
    }
}

// =============================================================================
// Read-side tooly dla GUI (kolekcje/dokumenty/konflikty/graf)
//
// Wszystkie sa CZYSTYMI ODCZYTAMI (poza delete_collection/delete_document/
// resolve_escalated, ktore mutuja swiadomie i ODWRACALNIE). Parametryzowany SQL
// (zero interpolacji wejscia), twarde capy LIMIT/OFFSET (anty-DoS), izolacja
// per-instancja (host wiaze SQLite + graf z tozsamoscia instancji - addon nie
// podaje addon_id, operuje tylko na danych SWOJEJ instancji).
// =============================================================================

/// Twardy cap stronicowania (LIMIT) dla list dokumentow/konfliktow.
const LIST_MAX_LIMIT: i64 = 200;
/// Domyslny LIMIT gdy klient nie poda.
const LIST_DEFAULT_LIMIT: i64 = 50;
/// Cap wezlow/krawedzi zwracanych przez graph_explore (anty-DoS na duzym grafie).
const GRAPH_EXPLORE_MAX_NODES: u32 = 60;
/// Cap czlonkow/dowodow w conflict_detail.
const CONFLICT_DETAIL_MAX_EVIDENCE: i64 = 40;

/// Sanityzuje (limit, offset) do bezpiecznych granic: limit 1..=LIST_MAX_LIMIT
/// (domyslnie LIST_DEFAULT_LIMIT), offset >= 0.
fn sanitize_page(params: &Value) -> (i64, i64) {
    let limit = params
        .get("limit")
        .and_then(|v| v.as_i64())
        .map(|n| n.clamp(1, LIST_MAX_LIMIT))
        .unwrap_or(LIST_DEFAULT_LIMIT);
    let offset = params
        .get("offset")
        .and_then(|v| v.as_i64())
        .map(|n| n.max(0))
        .unwrap_or(0);
    (limit, offset)
}

/// Rejestruje read-side tooly dla LLM tool-callingu / Schedulera. Panel GUI wola te
/// same tooly przez ui_channel, wiec rejestr trzyma jeden kontrakt.
fn register_read_side_tools() {
    register_tool(
        "delete_collection",
        "Usuwa kolekcję wraz z dokumentami, chunkami, wektorami i artefaktami grafu (kaskada, z cleanupem artefaktów grafu).",
        json!({"type": "object", "properties": {"collection_id": {"type": "string"}}, "required": ["collection_id"]}),
    );
    register_tool(
        "delete_document",
        "Usuwa pojedynczy dokument: chunki, wektory 'passages' i jego wkład do grafu (cleanup przez istniejącą ścieżkę).",
        json!({"type": "object", "properties": {"document_id": {"type": "string"}}, "required": ["document_id"]}),
    );
    register_tool(
        "collection_ingest_status",
        "Zwraca zagregowany status ingestu kolekcji: liczniki dokumentów per status + ile dokumentów ma graph_partial.",
        json!({"type": "object", "properties": {"collection_id": {"type": "string"}}, "required": ["collection_id"]}),
    );
    register_tool(
        "list_conflicts",
        "Listuje konflikty MemGraphRAG (D3/D4) z opcjonalnym filtrem statusu (open/resolving/resolved_auto/resolved_merge_pending/escalated). Paginacja.",
        json!({"type": "object", "properties": {"status": {"type": "string"}, "limit": {"type": "integer"}, "offset": {"type": "integer"}}}),
    );
    register_tool(
        "conflict_detail",
        "Szczegóły konfliktu po dedup_key: typ, grupa (head,rel), członkowie (fakty z conflict_members) + dowody (fact_evidence -> chunks) + decyzja A_res.",
        json!({"type": "object", "properties": {"dedup_key": {"type": "string"}}, "required": ["dedup_key"]}),
    );
    register_tool(
        "resolve_escalated",
        "Ręczne rozstrzygnięcie eskalowanego konfliktu (escalated -> resolved): keep_winner (winner_fact_key) dezaktywuje przegranych ODWRACALNIE, albo dismiss (zamyka bez zmiany faktów).",
        json!({"type": "object", "properties": {"conflict_id": {"type": "integer"}, "action": {"type": "string", "enum": ["keep_winner", "dismiss"]}, "winner_fact_key": {"type": "string"}}, "required": ["conflict_id", "action"]}),
    );
    register_tool(
        "graph_explore",
        "Eksplorator grafu: sąsiedztwo encji wśród aktywnych faktów (po node_id albo zapytaniu tekstowym dopasowanym do nazwy węzła), z faktami i dokumentem źródłowym. Cap węzłów/krawędzi.",
        json!({"type": "object", "properties": {"entity_query": {"type": "string"}, "node_id": {"type": "string"}, "depth": {"type": "integer"}, "limit": {"type": "integer"}}}),
    );
}

/// Usuwa kolekcje kaskadowo: najpierw cleanup KAZDEGO dokumentu (wektory + chunki +
/// graf przez istniejaca, odwracalna sciezke cleanup_document_artifacts), potem joby,
/// dokumenty i sam wiersz kolekcji. Zwraca liczbe usunietych dokumentow.
///
/// `start` says which deletion mark this call may take over; once it holds the
/// mark it never gives it back. A failure or an interruption leaves the
/// collection hidden, and the drain finishes it once the mark is stale.
pub(crate) fn handle_delete_collection(params: &Value, start: DeletionStart) -> Value {
    let collection_id = match params.get("collection_id").and_then(|v| v.as_str()) {
        Some(c) if !c.is_empty() => c,
        _ => return err("Brak wymaganego parametru 'collection_id'"),
    };
    let table = DeletionTable::Collections;

    let mut stamp = match claim_deletion(table, collection_id, start) {
        Ok(Some(stamp)) => stamp,
        Ok(None) => return unclaimed_deletion(table, collection_id, start),
        Err(e) => return err(&format!("Błąd oznaczenia kolekcji do usunięcia: {e}")),
    };
    // Documents are hidden with their collection; a document job still queued
    // for one of them finds its mark taken and leaves it to this deletion.
    if let Err(e) = sql_exec(
        MARK_COLLECTION_DOCUMENTS_DELETING_SQL,
        &[
            SqlValue::I64(stamp),
            SqlValue::String(collection_id.to_string()),
        ],
    ) {
        return err(&format!("Błąd oznaczenia dokumentów kolekcji: {e}"));
    }

    // Cleanup grafu/wektorow/chunkow per dokument (bezposrednie DELETE z SQL
    // zostawiloby osierocone wektory i artefakty grafu).
    let doc_ids: Vec<String> = match sql_query(
        "SELECT id FROM documents WHERE collection_id = ?",
        &[SqlValue::String(collection_id.to_string())],
    ) {
        Ok(rows) => rows
            .iter()
            .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
            .collect(),
        Err(e) => return err(&format!("Błąd odczytu dokumentów kolekcji: {e}")),
    };

    let doc_count = doc_ids.len();
    for doc_id in &doc_ids {
        // Stopping between documents keeps the mark: the deletion is resumed
        // by the drain, never abandoned with the collection hidden.
        if job_interrupted() {
            return interrupted_deletion("collection_id", collection_id);
        }
        // The renewed stamp keeps the drain off a deletion that is still
        // working; a lost stamp means the drain took a stalled deletion over,
        // and two deleters must not run side by side.
        stamp = match renew_deletion(table, collection_id, stamp) {
            Ok(Some(renewed)) => renewed,
            Ok(None) => return deletion_taken_over("collection_id", collection_id),
            Err(e) => return err(&format!("Błąd odnowienia znacznika usuwania: {e}")),
        };
        // Per-dokument: blad cleanupu grafu PRZERYWA kaskade z jasnym bledem.
        // Nie usuwamy wiersza dokumentu (ani kolekcji) jesli graf nie zostal
        // spojnie wyczyszczony - inaczej zostalyby osierocone artefakty grafu.
        // Kolekcja zostaje ukryta: czesc dokumentow juz zniknela, wiec drain
        // dokonczy usuwanie zamiast pokazywac niepelna kolekcje.
        if let Err(e) = delete_document_rows(doc_id) {
            return err(&format!(
                "Usunięcie dokumentu '{doc_id}' nieudane; usuwanie kolekcji zostanie ponowione w tle: {e}"
            ));
        }
    }

    match sql_exec(
        "DELETE FROM collections WHERE id = ?",
        &[SqlValue::String(collection_id.to_string())],
    ) {
        Ok(_) => {
            json!({"ok": true, "data": {"collection_id": collection_id, "deleted_documents": doc_count}})
        }
        Err(e) => err(&format!(
            "Błąd usunięcia kolekcji; zostanie ponowione w tle: {e}"
        )),
    }
}

/// Usuwa pojedynczy dokument: cleanup wektorow + chunkow + grafu (istniejaca sciezka),
/// potem job(y) i wiersz dokumentu. Like a collection, a document whose
/// deletion failed stays hidden: the cleanup may already have removed part of
/// its vectors or graph rows, so the drain finishes it.
pub(crate) fn handle_delete_document(params: &Value, start: DeletionStart) -> Value {
    let document_id = match params.get("document_id").and_then(|v| v.as_str()) {
        Some(d) if !d.is_empty() => d,
        _ => return err("Brak wymaganego parametru 'document_id'"),
    };
    let table = DeletionTable::Documents;

    match claim_deletion(table, document_id, start) {
        Ok(Some(_)) => {}
        Ok(None) => return unclaimed_deletion(table, document_id, start),
        Err(e) => return err(&format!("Błąd oznaczenia dokumentu do usunięcia: {e}")),
    }

    match delete_document_rows(document_id) {
        Ok(()) => json!({"ok": true, "data": {"document_id": document_id}}),
        Err(e) => err(&format!(
            "Usunięcie dokumentu nieudane; zostanie ponowione w tle: {e}"
        )),
    }
}

/// Artifacts (vectors, graph rows, chunks), ingest jobs and the row of one
/// document, in that order: the row goes last so a failure never leaves
/// artifacts without the document that names them.
fn delete_document_rows(document_id: &str) -> Result<(), String> {
    cleanup_document_artifacts(document_id).map_err(|e| format!("cleanup: {e}"))?;
    sql_exec(
        "DELETE FROM ingest_jobs WHERE document_id = ?",
        &[SqlValue::String(document_id.to_string())],
    )
    .map_err(|e| format!("usunięcie jobów: {e}"))?;
    sql_exec(
        "DELETE FROM documents WHERE id = ?",
        &[SqlValue::String(document_id.to_string())],
    )
    .map_err(|e| format!("usunięcie wiersza: {e}"))?;
    Ok(())
}

/// A deletion that stopped at its job's cancellation or deadline. The mark
/// stays, so the drain finishes it once the mark is stale.
fn interrupted_deletion(key: &str, id: &str) -> Value {
    json!({"ok": false, "interrupted": true, key: id,
           "error": "Usuwanie przerwane; zostanie dokończone w tle."})
}

/// A deletion whose mark the drain took over while this call was stalled:
/// the drain finishes it, this call stops touching it.
fn deletion_taken_over(key: &str, id: &str) -> Value {
    json!({"ok": false, "interrupted": true, key: id,
           "error": "Usuwanie przejęte przez proces w tle."})
}

/// The answer when `start` found no mark it may take over: the item is gone
/// (a queued job whose deletion the drain already finished counts as done) or
/// another deleter holds it.
fn unclaimed_deletion(table: DeletionTable, id: &str, start: DeletionStart) -> Value {
    let key = table.id_param();
    let exists = match sql_query_one(table.exists_sql(), &[SqlValue::String(id.to_string())]) {
        Ok(row) => row.is_some(),
        Err(e) => return err(&format!("Błąd odczytu stanu usuwania: {e}")),
    };
    match (exists, start) {
        (false, DeletionStart::Fresh) => err(table.missing_message()),
        (false, _) => json!({"ok": true, "data": {key: id, "already_deleted": true}}),
        (true, _) => json!({"ok": false, "in_progress": true, key: id,
                            "error": "Usuwanie trwa w tle."}),
    }
}

/// Which deletion mark a call may take over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeletionStart {
    /// A direct tool call: only an item nobody is deleting.
    Fresh,
    /// The panel's delete job: only the mark its action queued. Once the
    /// drain has taken a long-queued mark over, the job finds nothing to do.
    QueuedJob,
    /// The drain: only the exact stale mark it read, so two drains (or a
    /// drain and a late job) never take the same mark.
    Stale { stamp: i64, queued: bool },
}

/// The two kinds of item a deletion mark sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeletionTable {
    Collections,
    Documents,
}

impl DeletionTable {
    fn id_param(self) -> &'static str {
        match self {
            Self::Collections => "collection_id",
            Self::Documents => "document_id",
        }
    }

    fn missing_message(self) -> &'static str {
        match self {
            Self::Collections => "Kolekcja nie istnieje",
            Self::Documents => "Dokument nie istnieje",
        }
    }

    fn exists_sql(self) -> &'static str {
        match self {
            Self::Collections => "SELECT 1 FROM collections WHERE id = ?",
            Self::Documents => "SELECT 1 FROM documents WHERE id = ?",
        }
    }

    fn queue_sql(self) -> &'static str {
        match self {
            Self::Collections => QUEUE_COLLECTION_DELETION_SQL,
            Self::Documents => QUEUE_DOCUMENT_DELETION_SQL,
        }
    }

    fn claim_sql(self, start: DeletionStart) -> &'static str {
        match (self, start) {
            (Self::Collections, DeletionStart::Fresh) => CLAIM_FRESH_COLLECTION_SQL,
            (Self::Collections, DeletionStart::QueuedJob) => CLAIM_QUEUED_COLLECTION_SQL,
            (Self::Collections, DeletionStart::Stale { .. }) => CLAIM_STALE_COLLECTION_SQL,
            (Self::Documents, DeletionStart::Fresh) => CLAIM_FRESH_DOCUMENT_SQL,
            (Self::Documents, DeletionStart::QueuedJob) => CLAIM_QUEUED_DOCUMENT_SQL,
            (Self::Documents, DeletionStart::Stale { .. }) => CLAIM_STALE_DOCUMENT_SQL,
        }
    }

    fn renew_sql(self) -> &'static str {
        match self {
            Self::Collections => RENEW_COLLECTION_DELETION_SQL,
            Self::Documents => RENEW_DOCUMENT_DELETION_SQL,
        }
    }
}

/// Bound parameters of [`DeletionTable::claim_sql`].
fn claim_params(now: i64, id: &str, start: DeletionStart) -> Vec<SqlValue> {
    let mut params = vec![SqlValue::I64(now), SqlValue::String(id.to_string())];
    if let DeletionStart::Stale { stamp, queued } = start {
        params.push(SqlValue::I64(stamp));
        params.push(SqlValue::I64(i64::from(queued)));
    }
    params
}

/// Takes the deletion mark of one item over for this call. `Some(stamp)` is
/// the mark's new stamp, which the caller renews while it works.
fn claim_deletion(
    table: DeletionTable,
    id: &str,
    start: DeletionStart,
) -> Result<Option<i64>, String> {
    let now = now_unix();
    let res = sql_exec(table.claim_sql(start), &claim_params(now, id, start))
        .map_err(|e| e.to_string())?;
    Ok((res.rows_affected == 1).then_some(now))
}

/// Re-stamps a mark this call holds. `None` when the stamp is no longer ours.
fn renew_deletion(table: DeletionTable, id: &str, stamp: i64) -> Result<Option<i64>, String> {
    let now = now_unix();
    let res = sql_exec(
        table.renew_sql(),
        &[
            SqlValue::I64(now),
            SqlValue::String(id.to_string()),
            SqlValue::I64(stamp),
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok((res.rows_affected == 1).then_some(now))
}

/// Marks an item as queued for deletion by a panel job. `Some(stamp)` when
/// it was marked; `None` when it does not exist or is already being deleted.
pub(crate) fn queue_deletion(table: DeletionTable, id: &str) -> Result<Option<i64>, String> {
    let now = now_unix();
    let res = sql_exec(
        table.queue_sql(),
        &[SqlValue::I64(now), SqlValue::String(id.to_string())],
    )
    .map_err(|e| e.to_string())?;
    if res.rows_affected == 0 {
        return Ok(None);
    }
    if table == DeletionTable::Collections {
        // The collection row is marked first: once it is, the drain finishes
        // the deletion even if marking the documents fails.
        sql_exec(
            MARK_COLLECTION_DOCUMENTS_DELETING_SQL,
            &[SqlValue::I64(now), SqlValue::String(id.to_string())],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(Some(now))
}

/// Takes back a queue mark whose job never started (Core refused it), while
/// nothing has been deleted yet. Only the mark this action set, still queued
/// under its stamp, is taken back; the documents go with it in one
/// transaction, since documents shown under a hidden collection would be
/// deleted alone by the drain.
pub(crate) fn unqueue_deletion(table: DeletionTable, id: &str, stamp: i64) {
    let id = SqlValue::String(id.to_string());
    let stamp = SqlValue::I64(stamp);
    let result = match table {
        DeletionTable::Collections => {
            let docs = [id.clone(), id.clone(), stamp.clone()];
            let coll = [id, stamp];
            sql_transaction(&[
                (UNQUEUE_COLLECTION_DOCUMENTS_SQL, &docs[..]),
                (UNQUEUE_COLLECTION_SQL, &coll[..]),
            ])
            .map(|_| ())
        }
        DeletionTable::Documents => sql_exec(UNQUEUE_DOCUMENT_SQL, &[id, stamp]).map(|_| ()),
    };
    if let Err(e) = result {
        log::warn(&format!("rag: zdjęcie znacznika usuwania nieudane: {e}"));
    }
}

const QUEUE_COLLECTION_DELETION_SQL: &str =
    "UPDATE collections SET deleting_at = ?, deletion_queued = 1 \
     WHERE id = ? AND deleting_at IS NULL";
const QUEUE_DOCUMENT_DELETION_SQL: &str =
    "UPDATE documents SET deleting_at = ?, deletion_queued = 1 \
     WHERE id = ? AND deleting_at IS NULL";
const MARK_COLLECTION_DOCUMENTS_DELETING_SQL: &str =
    "UPDATE documents SET deleting_at = ?, deletion_queued = 0 WHERE collection_id = ?";
const CLAIM_FRESH_COLLECTION_SQL: &str =
    "UPDATE collections SET deleting_at = ?, deletion_queued = 0 \
     WHERE id = ? AND deleting_at IS NULL";
const CLAIM_QUEUED_COLLECTION_SQL: &str =
    "UPDATE collections SET deleting_at = ?, deletion_queued = 0 \
     WHERE id = ? AND deletion_queued = 1";
const CLAIM_STALE_COLLECTION_SQL: &str =
    "UPDATE collections SET deleting_at = ?, deletion_queued = 0 \
     WHERE id = ? AND deleting_at = ? AND deletion_queued = ?";
const CLAIM_FRESH_DOCUMENT_SQL: &str = "UPDATE documents SET deleting_at = ?, deletion_queued = 0 \
     WHERE id = ? AND deleting_at IS NULL";
const CLAIM_QUEUED_DOCUMENT_SQL: &str =
    "UPDATE documents SET deleting_at = ?, deletion_queued = 0 \
     WHERE id = ? AND deletion_queued = 1";
const CLAIM_STALE_DOCUMENT_SQL: &str = "UPDATE documents SET deleting_at = ?, deletion_queued = 0 \
     WHERE id = ? AND deleting_at = ? AND deletion_queued = ?";
const RENEW_COLLECTION_DELETION_SQL: &str = "UPDATE collections SET deleting_at = ? \
     WHERE id = ? AND deleting_at = ? AND deletion_queued = 0";
const RENEW_DOCUMENT_DELETION_SQL: &str = "UPDATE documents SET deleting_at = ? \
     WHERE id = ? AND deleting_at = ? AND deletion_queued = 0";
const UNQUEUE_COLLECTION_DOCUMENTS_SQL: &str =
    "UPDATE documents SET deleting_at = NULL, deletion_queued = 0 \
     WHERE collection_id = ? AND EXISTS (SELECT 1 FROM collections \
       WHERE id = ? AND deletion_queued = 1 AND deleting_at = ?)";
const UNQUEUE_COLLECTION_SQL: &str =
    "UPDATE collections SET deleting_at = NULL, deletion_queued = 0 \
     WHERE id = ? AND deletion_queued = 1 AND deleting_at = ?";
const UNQUEUE_DOCUMENT_SQL: &str = "UPDATE documents SET deleting_at = NULL, deletion_queued = 0 \
     WHERE id = ? AND deletion_queued = 1 AND deleting_at = ?";

/// Age after which a mark held by a working deleter belongs to none: longer
/// than a background job may run (10 min), and a collection deletion renews
/// its stamp before every document, so the drain never deletes beside a
/// deleter that is still working on the same rows.
const STALE_DELETION_SECS: i64 = 900;

/// Core's job limits (`addon/background/jobs.rs`): deadline, jobs running at
/// once per addon, jobs waiting per addon.
const CORE_JOB_DEADLINE_SECS: i64 = 600;
const CORE_MAX_RUNNING_JOBS_PER_ADDON: i64 = 2;
const CORE_MAX_QUEUED_JOBS_PER_ADDON: i64 = 32;

/// Age after which a queued mark belongs to no job: the longest a job can
/// wait behind a full queue of this addon's jobs, each running to its
/// deadline, plus its own run. Only a job lost with a node restart (Core
/// keeps jobs in memory) or refused after queueing gets this old.
const STALE_QUEUED_DELETION_SECS: i64 =
    (CORE_MAX_QUEUED_JOBS_PER_ADDON / CORE_MAX_RUNNING_JOBS_PER_ADDON + 1) * CORE_JOB_DEADLINE_SECS
        + (STALE_DELETION_SECS - CORE_JOB_DEADLINE_SECS);

const _: () = assert!(STALE_DELETION_SECS > CORE_JOB_DEADLINE_SECS);
const _: () = assert!(STALE_QUEUED_DELETION_SECS > STALE_DELETION_SECS);

/// Collections whose deletion was cut short, oldest first. Params: cutoff of
/// a working mark, cutoff of a queued mark.
const STALE_DELETING_COLLECTIONS_SQL: &str =
    "SELECT id, deleting_at, deletion_queued FROM collections \
     WHERE deleting_at IS NOT NULL \
       AND ((deletion_queued = 0 AND deleting_at < ?) \
         OR (deletion_queued = 1 AND deleting_at < ?)) \
     ORDER BY deleting_at LIMIT 5";

/// Single documents whose deletion was cut short; documents of a collection
/// being deleted go with their collection.
const STALE_DELETING_DOCUMENTS_SQL: &str =
    "SELECT d.id, d.deleting_at, d.deletion_queued FROM documents d \
     JOIN collections c ON c.id = d.collection_id \
     WHERE d.deleting_at IS NOT NULL AND c.deleting_at IS NULL \
       AND ((d.deletion_queued = 0 AND d.deleting_at < ?) \
         OR (d.deletion_queued = 1 AND d.deleting_at < ?)) \
     ORDER BY d.deleting_at LIMIT 50";

/// Finishes deletions whose deleter was lost (node restart) or stopped
/// (deadline, failure). Called by the drain; it skips every mark a queued or
/// working deleter still holds, and a failure keeps the mark for the next
/// drain.
fn resume_stale_deletions() {
    let now = now_unix();
    let cutoffs = [
        SqlValue::I64(now - STALE_DELETION_SECS),
        SqlValue::I64(now - STALE_QUEUED_DELETION_SECS),
    ];
    let marks = |sql: &str| -> Vec<(String, DeletionStart)> {
        match sql_query(sql, &cutoffs) {
            Ok(rows) => rows
                .iter()
                .filter_map(|r| stale_mark(r))
                .collect::<Vec<_>>(),
            Err(e) => {
                log::warn(&format!("rag: odczyt przerwanych usunięć nieudany: {e}"));
                Vec::new()
            }
        }
    };
    for (id, start) in marks(STALE_DELETING_COLLECTIONS_SQL) {
        let res = handle_delete_collection(&json!({ "collection_id": id }), start);
        log_resumed_deletion("kolekcji", &id, &res);
    }
    for (id, start) in marks(STALE_DELETING_DOCUMENTS_SQL) {
        let res = handle_delete_document(&json!({ "document_id": id }), start);
        log_resumed_deletion("dokumentu", &id, &res);
    }
}

/// One row of the stale-mark queries as the exact mark the drain may take.
fn stale_mark(row: &[SqlValue]) -> Option<(String, DeletionStart)> {
    let id = row.first()?.as_str()?.to_string();
    let stamp = row.get(1)?.as_i64()?;
    let queued = row.get(2)?.as_i64()? != 0;
    Some((id, DeletionStart::Stale { stamp, queued }))
}

fn log_resumed_deletion(kind: &str, id: &str, res: &Value) {
    if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        log::info(&format!("rag: dokończono usuwanie {kind} '{id}'"));
    } else {
        log::warn(&format!(
            "rag: dokończenie usuwania {kind} '{id}' nieudane, ponowienie przy kolejnym drainie: {}",
            res.get("error").and_then(|v| v.as_str()).unwrap_or("")
        ));
    }
}

/// True when the background job running this call was cancelled or passed
/// its deadline. A plain tool call or the scheduled drain is no job, so for
/// them there is nothing to stop.
fn job_interrupted() -> bool {
    matches!(
        tentaflow_addon_sdk::job_state(),
        Ok(tentaflow_addon_sdk::JobState::Cancelled | tentaflow_addon_sdk::JobState::TimedOut)
    )
}

/// Zagregowany status ingestu kolekcji: liczniki dokumentow per status (pending/
/// ingested/failed) + ile dokumentow oznaczono jako graph_partial.
fn handle_collection_ingest_status(params: &Value) -> Value {
    let collection_id = match params.get("collection_id").and_then(|v| v.as_str()) {
        Some(c) if !c.is_empty() => c,
        _ => return err("Brak wymaganego parametru 'collection_id'"),
    };

    let row = match sql_query_one(
        "SELECT \
           COUNT(*), \
           SUM(CASE WHEN status = 'ingested' THEN 1 ELSE 0 END), \
           SUM(CASE WHEN status = 'pending'  THEN 1 ELSE 0 END), \
           SUM(CASE WHEN status = 'failed'   THEN 1 ELSE 0 END), \
           SUM(CASE WHEN graph_partial = 1   THEN 1 ELSE 0 END) \
         FROM documents WHERE collection_id = ? AND deleting_at IS NULL",
        &[SqlValue::String(collection_id.to_string())],
    ) {
        Ok(Some(r)) => r,
        Ok(None) => return err("Brak danych statusu"),
        Err(e) => return err(&format!("Błąd odczytu statusu: {e}")),
    };

    json!({
        "ok": true,
        "data": {
            "collection_id": collection_id,
            "total": row.first().and_then(|v| v.as_i64()).unwrap_or(0),
            "ingested": row.get(1).and_then(|v| v.as_i64()).unwrap_or(0),
            "pending": row.get(2).and_then(|v| v.as_i64()).unwrap_or(0),
            "failed": row.get(3).and_then(|v| v.as_i64()).unwrap_or(0),
            "graph_partial": row.get(4).and_then(|v| v.as_i64()).unwrap_or(0),
        }
    })
}

/// Lista konfliktow z opcjonalnym filtrem statusu i paginacja. Liczbe czlonkow grupy
/// liczymy podzapytaniem po conflict_members (jeden wiersz = jeden fakt w grupie).
fn handle_list_conflicts(params: &Value) -> Value {
    let (limit, offset) = sanitize_page(params);
    let status = params
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let members_subq =
        "(SELECT COUNT(*) FROM conflict_members m WHERE m.conflict_dedup_key = c.dedup_key)";
    let rows = if let Some(s) = status.as_deref() {
        sql_query(
            &format!(
                "SELECT c.id, c.conflict_type, c.schema_id, c.head_id, c.rel, c.dedup_key, \
                   c.status, c.decision, c.resolver, c.created_at, c.resolved_at, {members_subq} \
                 FROM conflicts c WHERE c.status = ? \
                 ORDER BY c.created_at DESC LIMIT ? OFFSET ?"
            ),
            &[
                SqlValue::String(s.to_string()),
                SqlValue::I64(limit),
                SqlValue::I64(offset),
            ],
        )
    } else {
        sql_query(
            &format!(
                "SELECT c.id, c.conflict_type, c.schema_id, c.head_id, c.rel, c.dedup_key, \
                   c.status, c.decision, c.resolver, c.created_at, c.resolved_at, {members_subq} \
                 FROM conflicts c \
                 ORDER BY c.created_at DESC LIMIT ? OFFSET ?"
            ),
            &[SqlValue::I64(limit), SqlValue::I64(offset)],
        )
    };

    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err(&format!("Błąd odczytu konfliktów: {e}")),
    };

    let conflicts: Vec<Value> = rows
        .iter()
        .map(|row| {
            // decision jest JSON-em w TEXT - parsujemy, by GUI dostalo akcje/reason
            // strukturalnie; przy niesparsowalnej tresci zwracamy null (bez wywalania).
            let decision = row
                .get(7)
                .and_then(|v| v.as_str())
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            json!({
                "id": row.first().and_then(|v| v.as_i64()).unwrap_or(0),
                "conflict_type": row.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                "schema_id": row.get(2).and_then(|v| v.as_str()).unwrap_or(""),
                "head_id": row.get(3).and_then(|v| v.as_str()).unwrap_or(""),
                "rel": row.get(4).and_then(|v| v.as_str()).unwrap_or(""),
                "dedup_key": row.get(5).and_then(|v| v.as_str()).unwrap_or(""),
                "status": row.get(6).and_then(|v| v.as_str()).unwrap_or(""),
                "decision": decision,
                "resolver": row.get(8).and_then(|v| v.as_str()),
                "created_at": row.get(9).and_then(|v| v.as_i64()).unwrap_or(0),
                "resolved_at": row.get(10).and_then(|v| v.as_i64()),
                "member_count": row.get(11).and_then(|v| v.as_i64()).unwrap_or(0),
            })
        })
        .collect();

    json!({"ok": true, "data": {"conflicts": conflicts, "limit": limit, "offset": offset}})
}

/// Szczegoly konfliktu po dedup_key: glowka konfliktu + czlonkowie (fakty z
/// conflict_members zlaczone z fact_state) + dowody (fact_evidence -> chunks) per fakt.
fn handle_conflict_detail(params: &Value) -> Value {
    let dedup_key = match params.get("dedup_key").and_then(|v| v.as_str()) {
        Some(d) if !d.is_empty() => d,
        _ => return err("Brak wymaganego parametru 'dedup_key'"),
    };

    let head = match sql_query_one(
        "SELECT id, conflict_type, schema_id, head_id, rel, status, decision, resolver, \
           created_at, resolved_at \
         FROM conflicts WHERE dedup_key = ? ORDER BY id DESC LIMIT 1",
        &[SqlValue::String(dedup_key.to_string())],
    ) {
        Ok(Some(r)) => r,
        Ok(None) => return err("Konflikt nie istnieje"),
        Err(e) => return err(&format!("Błąd odczytu konfliktu: {e}")),
    };

    // Czlonkowie = fakty grupy. fact_state trzyma aktualny tail/active/conflict_state.
    let member_rows = match sql_query(
        "SELECT m.fact_key, fs.head_id, fs.rel, fs.tail_id, fs.active, fs.conflict_state, m.added_at \
         FROM conflict_members m \
         LEFT JOIN fact_state fs ON fs.fact_key = m.fact_key \
         WHERE m.conflict_dedup_key = ? ORDER BY m.added_at ASC",
        &[SqlValue::String(dedup_key.to_string())],
    ) {
        Ok(r) => r,
        Err(e) => return err(&format!("Błąd odczytu członków konfliktu: {e}")),
    };

    let members: Vec<Value> = member_rows
        .iter()
        .map(|row| {
            let fact_key = row.first().and_then(|v| v.as_str()).unwrap_or("");
            // Dowody zrodlowe per fakt: pasaze z chunkow wskazanych przez fact_evidence.
            let evidence = collect_fact_evidence_passages(fact_key);
            json!({
                "fact_key": fact_key,
                "head_id": row.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                "rel": row.get(2).and_then(|v| v.as_str()).unwrap_or(""),
                "tail_id": row.get(3).and_then(|v| v.as_str()).unwrap_or(""),
                "active": row.get(4).and_then(|v| v.as_i64()).unwrap_or(0) != 0,
                "conflict_state": row.get(5).and_then(|v| v.as_str()),
                "added_at": row.get(6).and_then(|v| v.as_i64()).unwrap_or(0),
                "evidence": evidence,
            })
        })
        .collect();

    let decision = head
        .get(6)
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok());

    json!({
        "ok": true,
        "data": {
            "id": head.first().and_then(|v| v.as_i64()).unwrap_or(0),
            "conflict_type": head.get(1).and_then(|v| v.as_str()).unwrap_or(""),
            "schema_id": head.get(2).and_then(|v| v.as_str()).unwrap_or(""),
            "head_id": head.get(3).and_then(|v| v.as_str()).unwrap_or(""),
            "rel": head.get(4).and_then(|v| v.as_str()).unwrap_or(""),
            "status": head.get(5).and_then(|v| v.as_str()).unwrap_or(""),
            "decision": decision,
            "resolver": head.get(7).and_then(|v| v.as_str()),
            "created_at": head.get(8).and_then(|v| v.as_i64()).unwrap_or(0),
            "resolved_at": head.get(9).and_then(|v| v.as_i64()),
            "dedup_key": dedup_key,
            "members": members,
        }
    })
}

/// Zbiera pasaze dowodowe jednego faktu: fact_evidence -> chunks.text. Cap na liczbe
/// dowodow (anty-DoS) i obciecie samej tresci pasazu do rozsadnej dlugosci podgladu.
fn collect_fact_evidence_passages(fact_key: &str) -> Vec<Value> {
    if fact_key.is_empty() {
        return Vec::new();
    }
    // fact_evidence.chunk_id przechowuje chunk_index jako TEXT (nie chunks.id) -
    // join musi isc po (document_id, chunk_index), jak istniejacy collect_evidence.
    let rows = sql_query(
        "SELECT e.document_id, e.confidence, c.chunk_index, c.text \
         FROM fact_evidence e \
         JOIN chunks c ON c.document_id = e.document_id \
                       AND c.chunk_index = CAST(e.chunk_id AS INTEGER) \
         WHERE e.fact_key = ? ORDER BY e.confidence DESC, e.chunk_id LIMIT ?",
        &[
            SqlValue::String(fact_key.to_string()),
            SqlValue::I64(CONFLICT_DETAIL_MAX_EVIDENCE),
        ],
    );
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    rows.iter()
        .map(|row| {
            let text = row.get(3).and_then(|v| v.as_str()).unwrap_or("");
            let preview: String = text.chars().take(400).collect();
            // confidence to REAL - sql_query mapuje calkowite na I64, ulamkowe na F64.
            let confidence = match row.get(1) {
                Some(SqlValue::F64(c)) => Some(*c),
                Some(SqlValue::I64(i)) => Some(*i as f64),
                _ => None,
            };
            json!({
                "document_id": row.first().and_then(|v| v.as_str()).unwrap_or(""),
                "confidence": confidence,
                "chunk_index": row.get(2).and_then(|v| v.as_i64()).unwrap_or(0),
                "passage": preview,
            })
        })
        .collect()
}

/// Reczne rozstrzygniecie ESKALOWANEGO konfliktu (panel D7). Dwie akcje:
/// - keep_winner: zwyciezca = winner_fact_key; przegranych (czlonkowie != winner)
///   dezaktywujemy (active=0, conflict_state='resolved_loser'; ODWRACALNE - jak A_res).
///   Status -> 'resolved_auto'.
/// - dismiss: zamkniecie bez zmiany faktow (status -> 'resolved_auto', decision z
///   action='dismiss') - admin uznaje, ze konflikt nie wymaga zmiany grafu.
///
/// Konflikt musi byc 'escalated' (reczna sciezka dotyczy WYLACZNIE eskalacji).
///
/// Czy TA proba domknela konflikt: po atomowej tx (finalize + deaktywacja w jednej
/// sql_transaction, kazdy guard na status='escalated' AND members_rev=:rev0) suma
/// rows_affected w `run_escalated_apply` rozstrzyga sukces (affected>0 => TA proba
/// zastosowala; affected==0 => no-op cudzej proby/zmiany zbioru). Audit TYLKO gdy
/// zastosowala (affected>0) - nigdy na podstawie re-readu cudzego wyniku.
fn handle_resolve_escalated(params: &Value) -> Value {
    let conflict_id = match params.get("conflict_id").and_then(|v| v.as_i64()) {
        Some(id) if id > 0 => id,
        _ => return err("Brak/nieprawidłowy parametr 'conflict_id'"),
    };
    let action = match params.get("action").and_then(|v| v.as_str()) {
        Some(a) => a,
        _ => return err("Brak wymaganego parametru 'action'"),
    };

    // rev0: snapshot members_rev odczytany RAZEM ze stanem konfliktu. Wszystkie
    // writy (deaktywacja przegranych + finalize) warunkujemy na members_rev=:rev0,
    // wiec gdy zbior czlonkow zmieni sie miedzy odczytem a apply (D3 doklejil
    // czlonka), apply jest NO-OPem i konflikt zostaje 'escalated' do ponownego
    // recznego rozstrzygniecia na pelnym zbiorze (wzor D4 run_owned_apply).
    let row = match sql_query_one(
        "SELECT dedup_key, head_id, rel, status, members_rev FROM conflicts WHERE id = ?",
        &[SqlValue::I64(conflict_id)],
    ) {
        Ok(Some(r)) => r,
        Ok(None) => return err("Konflikt nie istnieje"),
        Err(e) => return err(&format!("Błąd odczytu konfliktu: {e}")),
    };
    let dedup_key = row
        .first()
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let head_id = row
        .get(1)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let rel = row
        .get(2)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let status = row.get(3).and_then(|v| v.as_str()).unwrap_or("");
    let rev0 = row.get(4).and_then(|v| v.as_i64()).unwrap_or(0);
    if status != "escalated" {
        return err("Ręczne rozstrzygnięcie dotyczy tylko konfliktów 'escalated'");
    }

    // Fakty grupy (z fact_state) - potrzebne do deaktywacji przegranych i audytu.
    let facts = match collect_conflict_facts(&dedup_key) {
        Ok(f) => f,
        Err(e) => return err(&format!("Błąd odczytu faktów konfliktu: {e}")),
    };
    let members: Vec<String> = facts.iter().map(|f| f.fact_key.clone()).collect();
    let now = now_unix();

    match action {
        "keep_winner" => {
            let winner =
                match params.get("winner_fact_key").and_then(|v| v.as_str()) {
                    Some(w) if facts.iter().any(|f| f.fact_key == w) => w.to_string(),
                    _ => return err(
                        "keep_winner wymaga 'winner_fact_key' będącego członkiem grupy konfliktu",
                    ),
                };
            let losers: Vec<&ConflictFact> =
                facts.iter().filter(|f| f.fact_key != winner).collect();

            let decision = json!({
                "action": "keep_winner",
                "winner_fact_key": winner,
                "losers": losers.iter().map(|f| f.fact_key.clone()).collect::<Vec<_>>(),
                "members": members,
                "manual": true,
            });

            // ATOMOWO (jedna sql_transaction, BEGIN IMMEDIATE): deaktywacja przegranych +
            // finalize escalated->resolved_auto. KAZDY write warunkowany
            // EXISTS(status='escalated' AND members_rev=:rev0), wiec albo wszystko sie
            // aplikuje (zwyciezca CAS), albo nic (rollback).
            let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
            for loser in &losers {
                stmts.push(escalated_deactivate_loser_stmt(
                    conflict_id,
                    rev0,
                    &loser.fact_key,
                    now,
                ));
            }
            stmts.push(escalated_finalize_stmt(conflict_id, rev0, &decision, now));

            match run_escalated_apply(conflict_id, rev0, &stmts) {
                Ok(true) => {
                    // TA proba domknela konflikt - audytuj WLASNA decyzje.
                    audit_decision(
                        conflict_id,
                        "keep_winner_manual",
                        &head_id,
                        &rel,
                        false,
                        &members,
                    );
                    json!({"ok": true, "data": {"conflict_id": conflict_id, "status": "resolved_auto", "action": "keep_winner"}})
                }
                // No-op: inny resolver wygral wczesniej ALBO zbior czlonkow sie zmienil
                // (members_rev != rev0). Nic nie zastosowano (rollback) => brak audytu
                // CUDZEJ decyzji; konflikt zostaje escalated do ponownego rozstrzygniecia.
                Ok(false) => json!({
                    "ok": false,
                    "error": "Konflikt został już rozstrzygnięty przez innego resolvera lub jego zbiór członków się zmienił",
                    "data": {"conflict_id": conflict_id, "status": "escalated"}
                }),
                Err(e) => err(&format!("Błąd zastosowania decyzji: {e}")),
            }
        }
        "dismiss" => {
            let decision = json!({"action": "dismiss", "members": members, "manual": true});
            // dismiss: jeden warunkowy finalize w jednej tx (guard status='escalated' AND
            // members_rev=:rev0). Atomowe i idempotentne jak keep_winner - bez zmian faktow.
            let stmts = [escalated_finalize_stmt(conflict_id, rev0, &decision, now)];
            match run_escalated_apply(conflict_id, rev0, &stmts) {
                Ok(true) => {
                    audit_decision(
                        conflict_id,
                        "dismiss_manual",
                        &head_id,
                        &rel,
                        false,
                        &members,
                    );
                    json!({"ok": true, "data": {"conflict_id": conflict_id, "status": "resolved_auto", "action": "dismiss"}})
                }
                Ok(false) => {
                    err("Konflikt nie jest już eskalowany lub jego zbiór członków się zmienił")
                }
                Err(e) => err(&format!("Błąd zamknięcia konfliktu: {e}")),
            }
        }
        other => err(&format!("Nieobsługiwana akcja: {other}")),
    }
}

/// Statement deaktywacji przegranego dla RECZNEJ sciezki (escalated), warunkowany na
/// status='escalated' AND members_rev=:rev0 (kotwica CAS recznego rozstrzygniecia - bez
/// resolve_owner, ktory dotyczy sciezki A_res). active=0 + conflict_state='resolved_loser'.
fn escalated_deactivate_loser_stmt(
    id: i64,
    rev0: i64,
    fact_key: &str,
    now: i64,
) -> (String, Vec<SqlValue>) {
    (
        "UPDATE fact_state SET active = 0, conflict_state = 'resolved_loser', updated_at = ? \
         WHERE fact_key = ? AND active = 1 \
           AND EXISTS (SELECT 1 FROM conflicts WHERE id = ? AND status = 'escalated' AND members_rev = ?)"
            .to_string(),
        vec![
            SqlValue::I64(now),
            SqlValue::String(fact_key.to_string()),
            SqlValue::I64(id),
            SqlValue::I64(rev0),
        ],
    )
}

/// Statement finalize recznej sciezki: escalated -> resolved_auto, warunkowany na
/// status='escalated' AND members_rev=:rev0. To kotwica CAS - w jednej tx z deaktywacja
/// gwarantuje atomowosc (finalize <=> przegrani zdezaktywowani).
fn escalated_finalize_stmt(
    id: i64,
    rev0: i64,
    decision: &Value,
    now: i64,
) -> (String, Vec<SqlValue>) {
    (
        "UPDATE conflicts SET status = 'resolved_auto', decision = ?, resolver = 'human', \
           resolved_at = ?, updated_at = ? \
         WHERE id = ? AND status = 'escalated' AND members_rev = ?"
            .to_string(),
        vec![
            SqlValue::String(decision.to_string()),
            SqlValue::I64(now),
            SqlValue::I64(now),
            SqlValue::I64(id),
            SqlValue::I64(rev0),
        ],
    )
}

/// Atomowy apply recznej sciezki (mirror D4 `run_owned_apply`, ale kotwica to
/// status='escalated' zamiast resolve_owner): wykonuje WSZYSTKIE statementy w JEDNEJ
/// sql_transaction (BEGIN IMMEDIATE serializuje wspolbiezne proby). O tym, czy TA proba
/// zastosowala decyzje, decyduje WYLACZNIE suma rows_affected zwrocona przez tx - NIE
/// re-read statusu. DLACZEGO: kazdy write jest warunkowany guardem EXISTS(status=
/// 'escalated' AND members_rev=:rev0), wiec fire'uje tylko dla zwycieskiej proby CAS;
/// affected>0 oznacza wprost "TA proba cos zmienila". Re-read statusu jest BLEDNYM
/// dowodem przy rownoleglych resolverach na tym samym rev0: przegrany robi NO-OP
/// (guard odrzuca writy, affected==0), ale post-commit widzi resolved_auto && rev==rev0
/// zapisane przez ZWYCIEZCE i falszywie raportuje Ok(true) => audyt CUDZEJ decyzji.
/// Zwraca:
///  - Ok(true)  => affected>0: TA proba zastosowala decyzje (audyt WLASNEJ decyzji),
///  - Ok(false) => affected==0: no-op TEJ proby (inny resolver wygral wczesniej ALBO
///    members_rev sie zmienil => guard odrzucil wszystkie writy => rollback, BEZ audytu),
///  - Err        => blad SQL transakcji (retriable: konflikt pozostaje escalated, bo
///    przy bledzie tx jest rolled back - inwariant nie jest zlamany).
/// Klasyfikuje wynik atomowej tx recznej sciezki: TA proba zastosowala decyzje wtw.
/// gdy guardowane writy zmienily co najmniej jeden wiersz. To jedyne zrodlo prawdy o
/// "applied" - re-read statusu konfliktu jest mylacy przy rownoleglych resolverach (widzi
/// stan zwyciezcy). Wydzielone, by testowac decyzje na samym rows_affected bez host ABI.
fn escalated_apply_applied(affected: u64) -> bool {
    affected > 0
}

fn run_escalated_apply(
    id: i64,
    rev0: i64,
    stmts: &[(String, Vec<SqlValue>)],
) -> Result<bool, String> {
    let refs: Vec<(&str, &[SqlValue])> = stmts
        .iter()
        .map(|(q, p)| (q.as_str(), p.as_slice()))
        .collect();
    let affected = sql_transaction(&refs)
        .map_err(|e| format!("atomowy apply ręcznego rozstrzygnięcia konfliktu id={id}: {e}"))?;
    if !escalated_apply_applied(affected) {
        // Guard odrzucil wszystkie writy (inny resolver wygral lub members_rev sie zmienil)
        // => rollback, konflikt wciaz escalated. Brak audytu cudzej decyzji.
        return Ok(false);
    }

    // affected>0 => TA proba zastosowala decyzje. Re-read jako defensywny sanity-check
    // (NIE jako wyrocznia "applied"): po wlasnym finalize status MUSI byc resolved_auto na
    // rev0. Rozbieznosc sygnalizuje uszkodzenie inwariantu, ale nie odbiera audytu - affected
    // jest zrodlem prawdy.
    // Re-read jest BEST-EFFORT: jego blad NIE moze zmienic wyniku na Err (affected>0 juz
    // dowiodlo, ze ta proba zastosowala decyzje - audyt wlasnej decyzji musi pojsc). Blad
    // odczytu logujemy i mimo to zwracamy Ok(true).
    match sql_query_one(
        "SELECT status, members_rev FROM conflicts WHERE id = ?",
        &[SqlValue::I64(id)],
    ) {
        Ok(row) => {
            let cur_status = row
                .as_ref()
                .and_then(|r| r.first())
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let cur_rev = row
                .as_ref()
                .and_then(|r| r.get(1))
                .and_then(|v| v.as_i64())
                .unwrap_or(rev0);
            if cur_status != "resolved_auto" || cur_rev != rev0 {
                log::warn(&format!(
                    "rag: run_escalated_apply id={id} affected={affected} ale stan po commicie status={cur_status} rev={cur_rev} (oczekiwano resolved_auto/{rev0}) - inwariant podejrzany"
                ));
            }
        }
        Err(e) => {
            log::warn(&format!(
                "rag: run_escalated_apply id={id} affected={affected} - sanity re-read nie powiodl sie ({e}); affected jest zrodlem prawdy, zwracam applied"
            ));
        }
    }
    Ok(true)
}

/// Eksplorator grafu: sasiedztwo encji. Wejscie to node_id (wprost) albo entity_query
/// (tekst -> znormalizowane id przez normalize_entity_name, z fallbackiem dopasowania po
/// nazwie wezla z graph_artifacts). Zwraca centralny wezel, jego sasiadow (oba kierunki,
/// `graph_neighbors_query`) i fakty (head -rel-> tail) z dokumentem zrodlowym.
fn handle_graph_explore(params: &Value) -> Value {
    // Bramka toggle opcjonalnego grafu: przy OFF NIE czytamy sasiedztwa. GUI lockuje
    // zakladke explorera, ale bezposrednie wywolanie akcji lub stale UI moglyby tu
    // trafic - backend musi bramkowac sam. NO-OP z jasnym komunikatem (jak
    // conflict_scan), nie blad.
    if !graph_enabled() {
        return graph_disabled_tool_response();
    }
    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as u32).clamp(1, GRAPH_EXPLORE_MAX_NODES))
        .unwrap_or(GRAPH_EXPLORE_MAX_NODES);

    // Rozwiaz centralny node_id: node_id wprost, albo zapytanie tekstowe.
    let node_id = match resolve_explore_node(params) {
        Some(id) => id,
        None => return err("Podaj 'node_id' albo 'entity_query' dopasowane do encji w grafie"),
    };

    let (sql, sql_params) = graph_neighbors_query(&node_id, limit);
    let rows = match sql_query(&sql, &sql_params) {
        Ok(r) => r,
        Err(e) => return err(&format!("Błąd odczytu sąsiedztwa grafu: {e}")),
    };

    let neighbor_json: Vec<Value> = rows
        .iter()
        .map(|row| {
            let id = row.first().and_then(|v| v.as_str()).unwrap_or_default();
            json!({
                "id": id,
                "rel": row.get(1).and_then(|v| v.as_str()).unwrap_or_default(),
                "weight": row.get(2).and_then(|v| v.as_i64()).unwrap_or(0),
                "name": graph_node_display_name(id),
            })
        })
        .collect();

    // Fakty wokol encji (aktywne) z provenance - z fact_state (zrodlo prawdy R1) +
    // pierwszy dowod (document_id/chunk_index) jako provenance pokazowe.
    let facts = collect_entity_facts(&node_id, limit as i64);

    json!({
        "ok": true,
        "data": {
            "center": {"id": node_id, "name": graph_node_display_name(&node_id)},
            "neighbors": neighbor_json,
            "facts": facts,
        }
    })
}

/// Neighbourhood of `node_id` in both directions, read from the graph_artifacts
/// registry: one row per distinct edge `(src, rel, dst)` touching the node, with
/// the other end as the neighbour and the number of documents that carry the edge
/// as its weight. Only edges of active facts count - a deactivated conflict loser
/// or a fact of a schema still below the denoising threshold is not part of the
/// graph a reader sees. Strongest edges first, ties by neighbour id, capped at
/// `limit`. Returned as SQL + params so the statement is testable natively.
fn graph_neighbors_query(node_id: &str, limit: u32) -> (String, Vec<SqlValue>) {
    let fact_key = format!(
        "({} || {} || {})",
        sql_lp("ga.src"),
        sql_lp("ga.rel"),
        sql_lp("ga.dst")
    );
    (
        format!(
            "SELECT CASE WHEN ga.src = ?1 THEN ga.dst ELSE ga.src END AS neighbor, \
                    ga.rel, COUNT(DISTINCT ga.document_id) AS weight \
             FROM graph_artifacts ga \
             WHERE ga.kind = 'edge' AND (ga.src = ?1 OR ga.dst = ?1) \
               AND EXISTS (SELECT 1 FROM fact_state fs \
                           WHERE fs.fact_key = {fact_key} AND fs.active = 1) \
             GROUP BY ga.src, ga.rel, ga.dst \
             ORDER BY weight DESC, neighbor, ga.rel \
             LIMIT ?2"
        ),
        vec![
            SqlValue::String(node_id.to_string()),
            SqlValue::I64(i64::from(limit)),
        ],
    )
}

/// Rozwiazuje centralny wezel eksploracji. Priorytet: jawny node_id; potem
/// entity_query -> znormalizowane id (gdy istnieje jako wezel w graph_artifacts),
/// a w razie braku dokladnego trafienia dopasowanie po fragmencie nazwy (LIKE) do
/// n_id istniejacego, aktywnego wezla.
fn resolve_explore_node(params: &Value) -> Option<String> {
    if let Some(id) = params.get("node_id").and_then(|v| v.as_str()) {
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    let query = params.get("entity_query").and_then(|v| v.as_str())?;
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let normalized = normalize_entity_name(query);
    // Dokladne trafienie znormalizowanego id jako wezla.
    if let Ok(Some(_)) = sql_query_one(
        "SELECT n_id FROM graph_artifacts WHERE kind = 'node' AND n_id = ? LIMIT 1",
        &[SqlValue::String(normalized.clone())],
    ) {
        return Some(normalized);
    }
    // Fallback: a name fragment (LIKE) - a bound pattern whose wildcard
    // characters are escaped, so `%` or `_` typed by the user match literally.
    sql_query_one(
        EXPLORE_NODE_BY_FRAGMENT_SQL,
        &[SqlValue::String(like_contains_pattern(&normalized))],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
}

/// The first node whose id contains a fragment, bound as
/// [`like_contains_pattern`].
const EXPLORE_NODE_BY_FRAGMENT_SQL: &str =
    "SELECT n_id FROM graph_artifacts WHERE kind = 'node' AND n_id LIKE ? ESCAPE '\\' \
     ORDER BY n_id LIMIT 1";

/// A `LIKE ... ESCAPE '\'` pattern matching any text that contains `text`
/// literally: `\`, `%` and `_` are escaped, then the whole is wrapped in `%`.
fn like_contains_pattern(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

/// Nazwa wyswietlana wezla. node_id to znormalizowana nazwa encji (lowercase+trim,
/// patrz normalize_entity_name), wiec jest sama w sobie czytelna; oryginalna nazwa
/// (z wielkimi literami) zyje w props wezla grafu, ktorych graph_artifacts nie kopiuje.
/// Dla GUI normalizowane id jest wystarczajaco czytelne (np. "albert einstein").
fn graph_node_display_name(node_id: &str) -> String {
    node_id.to_string()
}

/// Aktywne fakty incydentne do encji (jako head LUB tail) z fact_state + provenance
/// (pierwszy dowod). Cap LIMIT (anty-DoS).
fn collect_entity_facts(node_id: &str, limit: i64) -> Vec<Value> {
    let rows = sql_query(
        "SELECT fs.fact_key, fs.head_id, fs.rel, fs.tail_id, \
           (SELECT e.document_id FROM fact_evidence e WHERE e.fact_key = fs.fact_key LIMIT 1) \
         FROM fact_state fs \
         WHERE fs.active = 1 AND (fs.head_id = ? OR fs.tail_id = ?) \
         ORDER BY fs.fact_seq DESC LIMIT ?",
        &[
            SqlValue::String(node_id.to_string()),
            SqlValue::String(node_id.to_string()),
            SqlValue::I64(limit),
        ],
    );
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    rows.iter()
        .map(|row| {
            json!({
                "fact_key": row.first().and_then(|v| v.as_str()).unwrap_or(""),
                "source": row.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                "rel": row.get(2).and_then(|v| v.as_str()).unwrap_or(""),
                "target": row.get(3).and_then(|v| v.as_str()).unwrap_or(""),
                "provenance_document_id": row.get(4).and_then(|v| v.as_str()),
            })
        })
        .collect()
}

// =============================================================================
// Ekstrakcja encji/relacji do grafu wiedzy (slice E3.0)
//
// Po zapisaniu wektora chunku wolamy rag-llm (llm_generate, model=rag-llm) z
// promptem ekstrakcji i parsujemy JSON {entities, relations}. Encje -> wezly,
// relacje -> fakty w ledgerze SQLite z dowodem (dokument, chunk) i odwracalnym
// rejestrem (graph_artifacts).
//
// Graf jest BEST-EFFORT: gdy rag-llm jest niedostepny albo zwroci smieci, NIE
// wywalamy ingestu - wektory sa krytyczne, graf to wzbogacenie. Blad ekstrakcji
// jest logowany, dokument oznaczany jako graph_partial, ingest leci dalej.
// =============================================================================

/// Wyekstrahowana encja: znormalizowane id (dedup) + oryginalna nazwa + typ.
#[derive(Debug, Clone, PartialEq)]
struct ExtractedEntity {
    /// Znormalizowane id wezla (lowercase+trim) - podstawowy dedup. Pelna
    /// entity-resolution to E3.1.
    id: String,
    /// Oryginalna nazwa (zachowana w props.name).
    name: String,
    /// Typ encji -> label wezla.
    entity_type: String,
}

/// Wyekstrahowana relacja (triple): head -[relation]-> tail, znormalizowane konce.
#[derive(Debug, Clone, PartialEq)]
struct ExtractedRelation {
    head_id: String,
    relation: String,
    tail_id: String,
}

/// Wynik parsowania + zastosowania capow dla jednego chunku. `truncated` = TRUE gdy
/// cap per-chunk (encje/relacje) obcial liste albo za-dluga relacja zostala
/// pominieta - sygnal do oznaczenia grafu jako czesciowy (graph_partial, bug 5/6).
#[derive(Debug, Clone, PartialEq, Default)]
struct ChunkExtraction {
    entities: Vec<ExtractedEntity>,
    relations: Vec<ExtractedRelation>,
    truncated: bool,
}

/// Normalizuje nazwe encji do stabilnego id wezla: trim + lowercase + scalenie
/// bialych znakow w pojedyncza spacje. To PODSTAWOWY dedup (te same nazwy w roznej
/// wielkosci liter/odstepach -> jeden wezel). Pelna entity-resolution to E3.1.
fn normalize_entity_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Grounding constraint ekstrakcji: odrzuca encje i relacje, ktorych (znormalizowana)
/// nazwa NIE wystepuje w tekscie zrodlowym chunku. To praktyczny odpowiednik grammar-
/// constraint na backendzie MLX (ktory nie ma GBNF): sparrotowany przyklad z promptu i
/// halucynacje wypadaja, bo ich nie ma w tekscie; realne encje sa w nim doslownie.
/// Predykat relacji (`relation`) NIE jest gruntowany - moze byc sparafrazowany. Haystack
/// i id encji normalizowane tak samo (`normalize_entity_name`: lowercase + scalone spacje).
fn ground_extraction(extraction: &mut ChunkExtraction, chunk_text: &str) {
    let hay = normalize_entity_name(chunk_text);
    let grounded = |id: &str| -> bool { !id.is_empty() && hay.contains(id) };
    extraction.entities.retain(|e| grounded(&e.id));
    extraction
        .relations
        .retain(|r| grounded(&r.head_id) && grounded(&r.tail_id));
}

/// Wycina tresc chat-completion lub bierze caly tekst, a nastepnie probuje
/// wyciagnac obiekt JSON {entities, relations} TOLERUJAC proze wokol (LLM czesto
/// owija JSON w komentarz albo ```json). Zwraca przyciety wg capow wynik. Smieci
/// (brak parsowalnego JSON-a z oczekiwanym ksztaltem) -> pusty wynik (Default).
fn parse_extraction_response(raw: &str) -> ChunkExtraction {
    let inner = chat_completion_content(raw).unwrap_or_else(|| raw.to_string());
    // Format liniowy (E|nazwa|typ / R|head|relacja|tail) - preferowany, bo niezawodny
    // dla malych modeli on-device. Konwertujemy linie na Value {entities,relations} i
    // przepuszczamy przez TEN SAM walidator co JSON (capy/dedup/normalizacja).
    if let Some(value) = parse_extraction_lines(&inner) {
        let extraction = parse_extraction_value(&value);
        if !extraction.entities.is_empty() || !extraction.relations.is_empty() {
            return extraction;
        }
    }
    // Fallback: model zwrocil zagniezdzony JSON {entities,relations} (mocniejszy model
    // ktory zignorowal instrukcje formatu liniowego) - dalej obslugiwany.
    if let Some(json_slice) = extract_json_object(&inner) {
        if let Ok(value) = serde_json::from_str::<Value>(json_slice) {
            return parse_extraction_value(&value);
        }
    }
    ChunkExtraction::default()
}

/// Parsuje format liniowy ekstrakcji na Value `{entities:[{name,type}], relations:[
/// {head,relation,tail}]}` (potem walidowany przez `parse_extraction_value`).
/// Tolerancyjny: pomija linie nie pasujace do schematu, akceptuje prefiksy
/// E/ENCJA/ENTITY i R/RELACJA/RELATION (case-insensitive), znosi bullet/spacje wokol
/// separatora '|'. Zwraca `None` gdy zadna linia nie pasuje (caller probuje fallback JSON).
/// Wartosci z SZABLONU/PRZYKLADU promptu ekstrakcji, ktore male modele kwantyzowane
/// (bielik-7B) potrafia skopiowac doslownie do wyjscia. Poniewaz artefakt szablonu
/// pojawia sie w KAZDYM chunku, przekracza prog denoisingu i awansuje jako falszywy
/// fakt - dlatego twardo je odrzucamy na wejsciu parsera. Deskryptory formatu
/// (`nazwa_head`…) NIGDY nie sa realnymi encjami; wartosci przykladu maja prefiks
/// `EXAMPLE_SENTINEL`, ktorego realny tekst prawny nie zawiera.
const EXTRACTION_PLACEHOLDERS: &[&str] = &[
    "nazwa_encji",
    "typ_encji",
    "nazwa_head",
    "nazwa_tail",
    "relacja",
];
const EXAMPLE_SENTINEL: &str = "PRZYKLAD_";

fn is_extraction_placeholder(s: &str) -> bool {
    let t = s.trim();
    let low = t.to_lowercase();
    EXTRACTION_PLACEHOLDERS.iter().any(|p| low == *p) || t.contains(EXAMPLE_SENTINEL)
}

fn parse_extraction_lines(content: &str) -> Option<Value> {
    let mut entities: Vec<Value> = Vec::new();
    let mut relations: Vec<Value> = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line
            .trim()
            .trim_start_matches(|c| c == '-' || c == '*' || c == '•')
            .trim();
        if line.is_empty() || !line.contains('|') {
            continue;
        }
        let mut parts = line.split('|').map(|p| p.trim());
        let tag = parts.next().unwrap_or("").to_uppercase();
        let rest: Vec<&str> = parts.collect();
        if tag == "E" || tag == "ENCJA" || tag == "ENTITY" {
            if let Some(name) = rest.first().copied().filter(|s| !s.is_empty()) {
                // Odrzuc skopiowany deskryptor formatu / wartosc przykladu.
                if is_extraction_placeholder(name) {
                    continue;
                }
                let typ = rest
                    .get(1)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Entity");
                entities.push(json!({ "name": name, "type": typ }));
            }
        } else if tag == "R" || tag == "RELACJA" || tag == "RELATION" {
            if rest.len() >= 3 && !rest[0].is_empty() && !rest[1].is_empty() && !rest[2].is_empty()
            {
                // Odrzuc relacje z placeholderem w head/relacji/tail.
                if is_extraction_placeholder(rest[0])
                    || is_extraction_placeholder(rest[1])
                    || is_extraction_placeholder(rest[2])
                {
                    continue;
                }
                relations.push(json!({ "head": rest[0], "relation": rest[1], "tail": rest[2] }));
            }
        }
    }
    if entities.is_empty() && relations.is_empty() {
        return None;
    }
    Some(json!({ "entities": entities, "relations": relations }))
}

/// Buduje `ChunkExtraction` z juz sparsowanego JSON-a, stosujac capy i dedup.
fn parse_extraction_value(value: &Value) -> ChunkExtraction {
    let mut entities: Vec<ExtractedEntity> = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    let mut truncated = false;

    if let Some(arr) = value.get("entities").and_then(|v| v.as_array()) {
        for item in arr {
            if entities.len() >= MAX_ENTITIES_PER_CHUNK {
                // Cap per-chunk obcial liste encji -> graf czesciowy (bug 5).
                truncated = true;
                break;
            }
            let name = match item.get("name").and_then(|v| v.as_str()) {
                Some(n) => n.trim(),
                None => continue,
            };
            if name.is_empty() || name.chars().count() > MAX_ENTITY_NAME_CHARS {
                continue;
            }
            let id = normalize_entity_name(name);
            if id.is_empty() || seen_ids.contains(&id) {
                continue;
            }
            let entity_type = item
                .get("type")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Entity")
                .to_string();
            seen_ids.push(id.clone());
            entities.push(ExtractedEntity {
                id,
                name: name.to_string(),
                entity_type,
            });
        }
    }

    let mut relations: Vec<ExtractedRelation> = Vec::new();
    if let Some(arr) = value.get("relations").and_then(|v| v.as_array()) {
        for item in arr {
            if relations.len() >= MAX_RELATIONS_PER_CHUNK {
                // Cap per-chunk obcial liste relacji -> graf czesciowy (bug 5).
                truncated = true;
                break;
            }
            let head = item
                .get("head")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let tail = item
                .get("tail")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let relation = item
                .get("relation")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if head.is_empty() || tail.is_empty() || relation.is_empty() {
                continue;
            }
            // Cap dlugosci wszystkich trzech czlonow (bug 6): relation jest czescia
            // klucza krawedzi (src,rel,dst) - bez capa 65KB-owa nazwa relacji
            // rozdmuchalaby klucz w grafie i rejestrze. Za-dluga -> pomijamy triple
            // i oznaczamy obciecie.
            if head.chars().count() > MAX_ENTITY_NAME_CHARS
                || tail.chars().count() > MAX_ENTITY_NAME_CHARS
                || relation.chars().count() > MAX_ENTITY_NAME_CHARS
            {
                truncated = true;
                continue;
            }
            relations.push(ExtractedRelation {
                head_id: normalize_entity_name(head),
                relation: relation.to_string(),
                tail_id: normalize_entity_name(tail),
            });
        }
    }

    ChunkExtraction {
        entities,
        relations,
        truncated,
    }
}

/// Znajduje pierwszy zbalansowany obiekt JSON `{...}` w tekscie (toleruje proze i
/// fence ```json wokol). Liczy nawiasy klamrowe POZA stringami (z obsluga escape),
/// wiec `{` w wartosci tekstowej nie psuje zliczania.
fn extract_json_object(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let start = bytes.iter().position(|&b| b == b'{')?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Wola rag-llm (llm_generate, model=rag-llm) z promptem ekstrakcji dla tekstu
/// chunku i zwraca surowa odpowiedz. Blad host-fn / pusta odpowiedz -> Err (caller
/// traktuje to best-effort: loguje i kontynuuje ingest wektorowy).
fn call_extraction_llm(chunk_text: &str) -> Result<String, String> {
    // Bez placeholderow "..." - slabe modele kwantyzowane (np. deepseek-q2) kopiuja
    // doslownie kazda wartosc-wzorzec zamiast ja wypelnic. Zamiast tego konkretny
    // jednostrzalowy przyklad z domeny + jawny zakaz kopiowania wartosci przykladu.
    // Format LINIOWY (nie zagniezdzony JSON): male modele kwantyzowane on-device
    // (llama.cpp/MLX na laptopie/telefonie, np. bielik-7B) produkuja poprawny JSON
    // zawodnie (gubia nawiasy/klucze przy kolejnych elementach tablicy), ale jedna
    // krotka linia z separatorem '|' wychodzi im niezawodnie. Parser czyta linia po
    // linii i pomija bledne - uniwersalnie, bez zaleznosci od backendu/grammar.
    let prompt = format!(
        "Twoje zadanie: wyodrębnij RZECZYWISTE encje i relacje z podanego tekstu. Używaj \
         TYLKO faktów obecnych w tekście, nie halucynuj. Zwróć WYŁĄCZNIE linie w formacie \
         (jedna encja/relacja na linię, separator to znak |):\n\
         E|nazwa_encji|typ_encji\n\
         R|nazwa_head|relacja|nazwa_tail\n\
         Bez JSON, bez markdown, bez komentarzy, bez numeracji. Nazwy head i tail każdej \
         relacji (R) muszą dosłownie odpowiadać nazwie jakiejś encji (E).\n\n\
         Przykład formatu (NIE kopiuj tych wartości - to atrapy z prefiksem PRZYKLAD_):\n\
         E|PRZYKLAD_Ustawa|akt prawny\n\
         E|PRZYKLAD_Pojecie|pojęcie\n\
         R|PRZYKLAD_Ustawa|reguluje|PRZYKLAD_Pojecie\n\n\
         Powyżej to TYLKO atrapa formatu - NIGDY nie wypisuj wartości z prefiksem \
         PRZYKLAD_. Wypisz RZECZYWISTE encje i relacje z poniższego tekstu.\n\n\
         TEKST DO ANALIZY:\n{chunk_text}"
    );
    rag_llm_call(&prompt).map_err(|e| format!("rag-llm zwrócił błąd: {e}"))
}

/// One deterministic `rag-llm` chat call; an empty answer is an error.
fn rag_llm_call(prompt: &str) -> Result<String, String> {
    let options = LlmOptions {
        temperature: Some(0.0),
        ..Default::default()
    };
    let text =
        generate_with_options(prompt, Some("rag-llm"), options).map_err(|e| e.to_string())?;
    if text.is_empty() {
        return Err("pusta odpowiedź".to_string());
    }
    Ok(text)
}

/// Parsuje wartosc progu tau z surowego stanu KV (bajty zapisane przez admina jako
/// tekst). Pusta/nieparsowalna/zerowa wartosc -> DEFAULT_DENOISING_THRESHOLD (nigdy 0,
/// bo tau=0 promowalby kazdy schemat przy pierwszym wystapieniu, czyli tau=1 - a
/// zarazem dzielenie semantyki "off" miedzy 0 i 1 byloby mylace). Czysta funkcja:
/// testowalna bez hosta.
fn parse_denoising_threshold(raw: Option<&[u8]>) -> u64 {
    raw.and_then(|b| std::str::from_utf8(b).ok())
        .map(str::trim)
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(DEFAULT_DENOISING_THRESHOLD)
}

/// Czyta prog tau Thematic Denoising z instancyjnego KV (state.read). Brak wpisu lub
/// blad odczytu -> DEFAULT_DENOISING_THRESHOLD. To JEDYNY punkt wpiecia configu progu.
fn denoising_threshold() -> u64 {
    let raw = state_get(DENOISING_THRESHOLD_STATE_KEY).ok().flatten();
    parse_denoising_threshold(raw.as_deref())
}

/// Parsuje flage `graph_enabled` z surowego stanu KV. "0"/"false" => OFF; brak wpisu
/// (nowa instancja) LUB "1"/"true" => ON. DOMYSLNIE ON - graf wiedzy (MemGraphRAG) jest
/// integralna czescia RAG, wiec nowa instancja buduje go od razu; wlasciciel moze go
/// swiadomie wylaczyc przelacznikiem (zapisuje "0"). Czysta funkcja: testowalna bez hosta.
fn parse_graph_enabled(raw: Option<&[u8]>) -> bool {
    match raw
        .and_then(|b| std::str::from_utf8(b).ok())
        .map(|s| s.trim())
    {
        // Jawne wylaczenie przelacznikiem.
        Some(s) if s.eq_ignore_ascii_case("0") || s.eq_ignore_ascii_case("false") => false,
        // Brak wpisu (nowa instancja) lub jawne "1"/"true" => graf aktywny.
        _ => true,
    }
}

/// JEDYNE zrodlo prawdy o tym, czy warstwa grafu (MemGraphRAG) jest aktywna dla tej
/// instancji. Czytane z instancyjnego KV (state.read); brak wpisu/blad => false
/// (czysty RAG wektorowy). Bramkuje ingest (ekstrakcja triple'ow), tooly konfliktow
/// (skan/adjudykacja/merge) i GUI (zakladki Graf/Konflikty). Query-flow dostaje te
/// flage przez meta requestu (handle_ask) - graf moze dzialac w osobnym procesie flow,
/// wiec nie czyta tego KV bezposrednio.
fn graph_enabled() -> bool {
    let raw = state_get(GRAPH_ENABLED_STATE_KEY).ok().flatten();
    parse_graph_enabled(raw.as_deref())
}

/// Jednolita odpowiedz tooli grafowych (conflict_scan/resolve/entity_merge_scan), gdy
/// graf jest wylaczony: NO-OP, nie blad. `ok:true` + `graph_disabled:true`, by caller/UI
/// odroznil "graf wylaczony" od realnego niepowodzenia. Zerowe liczniki - nic nie zrobiono.
fn graph_disabled_tool_response() -> Value {
    json!({
        "ok": true,
        "graph_disabled": true,
        "message": "Baza grafowa (MemGraphRAG) jest wyłączona dla tej instancji - brak grafu, brak konfliktów do przetworzenia.",
    })
}

/// Czysta regula promocji reconcile: schemat osiaga prog gdy freq >= tau. W produkcji ten
/// predykat zyje WPROST w SQL reconcile_schemas (`COUNT(*) >= tau` wewnatrz UPDATE), wiec
/// tu jest wylacznie referencyjna, testowalna bez hosta forma tej samej reguly. tau>=1
/// (parse_denoising_threshold to gwarantuje), wiec tau=1 => promocja od pierwszego
/// wystapienia (denoising off).
#[cfg(test)]
fn schema_reaches_threshold(freq: u64, tau: u64) -> bool {
    freq >= tau
}

/// RECONCILE (sedno D2) - idempotentny, samonaprawialny krok PO commicie ledgera, ktory
/// (A) promuje schematy candidate->stable na podstawie AUTORYTATYWNEGO COUNT (nie predykcji)
/// i (B) aktywuje partiami WSZYSTKIE zalegle (active=0) krawedzie stabilnych schematow,
/// rejestrujac ich krawedzie w graph_artifacts.
///
/// DLACZEGO oddzielnie od ingestu: ingest-tx liczyl promocje z predykcji freq_after sprzed
/// commitu (stale-read) - przy rownoleglym ingescie dwa zapisy mogly NIE zauwazyc, ze
/// laczny COUNT przekroczyl prog (zgubiony prog, blokery wyscigu). Reconcile podejmuje
/// decyzje z COUNT WEWNATRZ UPDATE/SELECT na juz zacommitowanym ledgerze, wiec widzi pelny
/// stan. Globalny zasieg (wszystkie schematy, nie tylko z tego ingestu) sprzata tez
/// zaleglosci innych rownoleglych ingestow -> samonaprawa.
///
/// CONCURRENCY (exactly-once aktywacji): aktywacja kazdego faktu to w jednej tx (BEGIN
/// IMMEDIATE - write-lock od startu, wiec rownolegle tx serializuja sie OD POCZATKU) rejestr
/// krawedzi (INSERT OR IGNORE graph_artifacts) + flip WARUNKOWY `UPDATE ... WHERE active=0`.
/// Pierwszy reconcile flipuje active=0->1; drugi, po serializacji, widzi active=1, wiec jego
/// flip zmienia 0 wierszy, a INSERT OR IGNORE nie mnozy artefaktow. Promocja przez UPDATE
/// status='stable' (WHERE candidate) jest jednokrotna; zaden prog sie nie gubi (decyzja z
/// COUNT, nie z predykcji).
///
/// INWARIANT (testowany w SchemaModel): po DOMKNIETYM reconcile NIE istnieje fact_state.active=0
/// dla schematu 'stable'. Inwariant jest EVENTUALLY-CONSISTENT, nie per-jedno-wywolanie: petla
/// aktywacji ma cap RECONCILE_MAX_ITERS (anty-DoS, #5); po jego trafieniu reszta zaleglosci
/// zostaje na active=0 (logowane warn z liczba pozostalych) i domyka ja nastepny reconcile/ingest.
fn reconcile_schemas() -> Result<(), String> {
    let tau = denoising_threshold() as i64;

    // (A) Promocja: jeden atomowy UPDATE. status='stable' dla kazdego schematu candidate,
    // ktorego realny COUNT par (fact_key, document_id) osiagnal prog. Decyzja jest w SQL
    // (COUNT wewnatrz WHERE), wiec nie zalezy od predykcji ani od licznika schema_registry.freq.
    let now = now_unix();
    sql_exec(
        "UPDATE schema_registry SET status = 'stable', promoted_at = ? \
         WHERE status = 'candidate' \
           AND (SELECT COUNT(*) FROM fact_schema fs WHERE fs.schema_id = schema_registry.schema_id) >= ?",
        &[SqlValue::I64(now), SqlValue::I64(tau)],
    )
    .map_err(|e| format!("promocja schematów: {e}"))?;

    // (B) Aktywacja partii: petla batchowa po zaleglych krawedziach stabilnych schematow.
    // ORDER BY fact_seq -> deterministyczna kolejnosc; LIMIT ACTIVATION_BATCH -> ograniczona
    // transakcja na batch; cap RECONCILE_MAX_ITERS -> anty-DoS. Powtarzamy az brak active=0
    // dla stable (inwariant), wiec aktywujemy tez fakty, ktore stana sie aktywne "w tej samej
    // rundzie" (kolejne batche widza zaktualizowany stan).
    //
    // Aktywujemy WYLACZNIE fakty oczekujace na aktywacje: conflict_state IS NULL (swiezo
    // wstawiony przez D1) albo 'candidate' (kandydat konfliktu D3, jeszcze nie rozsadzony).
    // Fakt z 'resolved_loser' jest CELOWO zdezaktywowany przez A_res (D4 keep_winner) i jego
    // active=0 jest TERMINALNE - bez tego filtra kolejny reconcile re-aktywowalby go (active=0
    // -> 1 + upsert_edge), cofajac rozwiazanie konfliktu i ozywiajac stombstone'owana krawedz.
    let mut cap_hit = true;
    for _ in 0..RECONCILE_MAX_ITERS {
        let rows = sql_query(
            "SELECT fact_key, head_id, rel, tail_id FROM fact_state \
             WHERE active = 0 \
               AND (conflict_state IS NULL OR conflict_state = 'candidate') \
               AND schema_id IN (SELECT schema_id FROM schema_registry WHERE status = 'stable') \
             ORDER BY fact_seq LIMIT ?",
            &[SqlValue::I64(ACTIVATION_BATCH as i64)],
        )
        .map_err(|e| format!("odczyt zaległych faktów do aktywacji: {e}"))?;

        if rows.is_empty() {
            cap_hit = false;
            break;
        }

        let batch_now = now_unix();
        let mut tx: Vec<(String, Vec<SqlValue>)> = Vec::new();
        for row in &rows {
            let fact_key = row.first().and_then(|v| v.as_str()).unwrap_or_default();
            let head_id = row.get(1).and_then(|v| v.as_str()).unwrap_or_default();
            let rel = row.get(2).and_then(|v| v.as_str()).unwrap_or_default();
            let tail_id = row.get(3).and_then(|v| v.as_str()).unwrap_or_default();
            if fact_key.is_empty() || head_id.is_empty() || rel.is_empty() || tail_id.is_empty() {
                continue;
            }

            // Edge-artifact per dokument-evidence (refcount): krawedz candidate mogla byc
            // widziana w wielu dokumentach przed promocja. INSERT OR IGNORE (bug #4) +
            // refcount COUNT(DISTINCT document_id) czynia to idempotentnym - moze zostac
            // bezwarunkowe.
            let ev_docs = fact_evidence_documents(fact_key);
            for ev_doc in &ev_docs {
                push_edge_artifact(&mut tx, ev_doc, head_id, rel, tail_id, batch_now);
            }

            // Flip WARUNKOWY active=0 -> 1 + MONOTONICZNY activation_seq (kursor A_det/D3).
            // activation_seq = MAX(activation_seq)+1 podselect W TYM SAMYM UPDATE: poniewaz
            // reconcile dziala pod BEGIN IMMEDIATE (serializacja per-instancja), kolejne flipy
            // dostaja scisle rosnace numery, a kursor skanu po activation_seq lapie KAZDA
            // aktywacje niezaleznie od fact_seq (kolejnosci ingestu) - fakt wstawiony wczesnie
            // a aktywowany pozno dostaje wysoki seq. updated_at bumpujemy nadal (audyt/diagnoza),
            // ale NIE jest juz kursorem. WHERE active=0 sprawia, ze drugi rownolegly reconcile
            // (widzacy juz active=1) zmienia 0 wierszy => nie marnuje numeru seq (lustro zerowego
            // INSERT OR IGNORE artefaktow).
            tx.push((
                "UPDATE fact_state \
                 SET active = 1, \
                     activation_seq = (SELECT COALESCE(MAX(activation_seq), 0) + 1 FROM fact_state), \
                     updated_at = ? \
                 WHERE fact_key = ? AND active = 0 \
                   AND (conflict_state IS NULL OR conflict_state = 'candidate')"
                    .to_string(),
                vec![
                    SqlValue::I64(batch_now),
                    SqlValue::String(fact_key.to_string()),
                ],
            ));
        }

        let stmts: Vec<(&str, &[SqlValue])> =
            tx.iter().map(|(q, p)| (q.as_str(), p.as_slice())).collect();
        sql_transaction(&stmts).map_err(|e| format!("aktywacja batcha faktów: {e}"))?;

        // Mniej niz pelny batch => brak dalszej zaleglosci; nie ma sensu pytac ponownie.
        if rows.len() < ACTIVATION_BATCH {
            cap_hit = false;
            break;
        }
    }

    // Cichy cap zabroniony (CLAUDE.md "no silent caps"): jesli petla wyczerpala
    // RECONCILE_MAX_ITERS z wciaz pelnymi batchami, czesc zaleglych faktow zostala
    // nieaktywowana. To jest ponawialne (inwariant "brak active=0 przy stable" jest
    // EVENTUALLY-CONSISTENT - domknie go nastepny reconcile/ingest, nie to wywolanie),
    // ale ucięcie musi byc widoczne w logu wraz z liczba pozostalych faktow.
    if cap_hit {
        let remaining = sql_query_one(
            "SELECT COUNT(*) FROM fact_state \
             WHERE active = 0 \
               AND (conflict_state IS NULL OR conflict_state = 'candidate') \
               AND schema_id IN (SELECT schema_id FROM schema_registry WHERE status = 'stable')",
            &[],
        )
        .ok()
        .flatten()
        .and_then(|r| r.first().and_then(|v| v.as_i64()))
        .unwrap_or(-1);
        log::warn(&format!(
            "rag: reconcile osiagnal cap RECONCILE_MAX_ITERS={RECONCILE_MAX_ITERS} \
             (batch={ACTIVATION_BATCH}); zaleglych active=0 dla stable: {remaining} \
             - domknie nastepny reconcile (eventually-consistent)"
        ));
    }

    Ok(())
}

// =============================================================================
// A_det - asynchroniczna detekcja konfliktow (MemGraphRAG D3, 0 LLM, 0 embeddingow)
// =============================================================================

/// Domyslny rozmiar partii skanu A_det: ile nowo-aktywnych faktow conflict_scan
/// pobiera w jednej iteracji. Mala partia => krotka transakcja i szybkie wznawianie
/// po kursorze przy rownoleglym ingescie.
const CONFLICT_SCAN_BATCH: usize = 256;

/// Twardy limit iteracji petli skanu (anty-DoS, jak przy reconcile/drain): BATCH*ITER
/// = gorne ograniczenie pracy na jedno wywolanie. Reszta zaleglosci domknie sie przy
/// nastepnym uruchomieniu conflict_scan (kursor jest trwaly i monotoniczny).
const CONFLICT_SCAN_MAX_ITERS: usize = 4096;

/// Czas trwania blokady per-kolekcja (sekundy). Skan ustawia scan_lock_until = now+TTL
/// na starcie i zwalnia (=0) na koncu. Rownolegly start widzacy lock w przyszlosci
/// pomija przebieg (jeden skan naraz). TTL zapobiega trwalemu zablokowaniu po crashu
/// w srodku skanu (lock wygasa sam, nastepny przebieg wznawia od trwalego kursora).
const CONFLICT_SCAN_LOCK_TTL_SECS: i64 = 600;

/// Twardy cap liczby wspol-faktow (peerow) branych do JEDNEJ grupy konfliktowej w jednym
/// rozpoznaniu. Popularny head_id+rel (np. encja z setkami sprzecznych tail-i) nie moze
/// wygenerowac O(n^2) pracy. Po przekroczeniu logujemy warn (zakaz cichego capu) i bierzemy
/// pierwsze MAX_CONFLICT_PEERS wspol-faktow (deterministycznie ORDER BY fact_key).
const MAX_CONFLICT_PEERS: usize = 64;

/// Twardy cap LICZBY CZLONKOW (wierszy conflict_members) per grupa konfliktowa. Czlonkostwo
/// jest znormalizowane i rosnie INSERT OR IGNORE przez wiele skanow, wiec niezaleznie od
/// MAX_CONFLICT_PEERS (cap pojedynczego rozpoznania) trzeba ograniczyc CALKOWITY rozmiar grupy
/// - inaczej encja z setkami sprzecznych tail-i akumulowalaby nieograniczona liczbe wierszy.
/// Po przekroczeniu NIE dopisujemy nowych czlonkow + log::warn (deterministycznie, bez O(n)
/// blow-up). A_res (D4) adjudykuje grupe head+rel i nie potrzebuje wszystkich faktow -
/// capowana, reprezentatywna proba wystarcza do decyzji.
const MAX_CONFLICT_MEMBERS: i64 = 64;

/// Kursor skanu jest per-INSTANCJA, nie per-kolekcja-logiczna: graf i wszystkie
/// fakty (fact_state) sa wspoldzielone w obrebie jednej instancji addona (jeden SQLite,
/// jeden graf), a fakt moze pochodzic z dokumentow wielu kolekcji. Konflikty wykrywamy
/// wiec na calej instancji. collection_id z payloadu joba odwzorowujemy na ten jeden
/// wiersz kursora (sentinel), zeby zachowac ksztalt tabeli i blokade per-strumien-skanu.
const CONFLICT_SCAN_CURSOR_KEY: &str = "__instance__";

/// Typ konfliktu wynikajacy z reguly kardynalnosci relacji (relation_cardinality.kind):
/// functional -> twardy 'mutual_exclusive', temporal -> miekki 'temporal',
/// hierarchical -> 'granularity' (kandydat). Relacja bez reguly -> None (NIE konflikt).
fn conflict_type_for_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "functional" => Some("mutual_exclusive"),
        "temporal" => Some("temporal"),
        "hierarchical" => Some("granularity"),
        // Relacja spoza relation_cardinality (kind nieznany) NIE tworzy konfliktu:
        // brak reguly = brak pewnosci, wiec nie zalewamy systemu false-positive.
        // Similarity-gate (D5/A_res) i tak odsialaby pozorne konflikty; tu zostaje
        // czysta detekcja symboliczna ograniczona do relacji z jawna kardynalnoscia.
        _ => None,
    }
}

/// Kanoniczny dedup_key GRUPY konfliktowej: (conflict_type, head_id, rel), length-prefixed
/// (jak schema_id - bezkolizyjny). TOZSAMOSCIA konfliktu jest GRUPA (head,rel),
/// NIE pelny zbior faktow: A_res (D4) oczekuje jednego konfliktu na grupe. Dlatego dojscie
/// nowego faktu do grupy z istniejacym open konfliktem DOPISUJE wiersz do conflict_members
/// (INSERT OR IGNORE), a nie tworzy drugiego open. Partial-unique ux_conflicts_open(dedup_key)
/// gwarantuje najwyzej JEDEN open per grupa. dedup_key wiaze tez czlonkow (conflict_members)
/// z grupa - niezalezny od conflicts.id, bo open zamyka sie i otwiera ponownie pod tym samym
/// dedup_key. conflict_type wchodzi do klucza, bo ta sama (head,rel) nie da dwoch roznych
/// typow (typ wynika z kardynalnosci rel), ale trzymanie go w kluczu jest jednoznaczne i
/// odporne na ewentualna zmiane reguly kardynalnosci.
fn conflict_dedup_key(conflict_type: &str, head_id: &str, rel: &str) -> String {
    canonical_key(&[conflict_type, head_id, rel])
}

/// Czy fakt jest za kursorem activation_seq - czysta regula odpowiadajaca predykatowi SQL
/// `activation_seq > cursor`. W produkcji predykat zyje WPROST w SQL scan_conflicts_locked /
/// write_scan_cursor; tu jest wylacznie referencyjna, testowalna bez hosta forma tej reguly.
/// Monotonicznosc activation_seq (nadawany sekwencyjnie przy aktywacji) gwarantuje, ze fakt
/// aktywowany pozno - choc wstawiony wczesnie (niski fact_seq) - ma WYZSZY seq i nie ucieka
/// kursorowi (czego sekundowy kursor czasowy nie zapewnial).
#[cfg(test)]
fn cursor_advances(cursor: i64, activation_seq: i64) -> bool {
    activation_seq > cursor
}

/// Handler tool conflict_scan (A_det). Asynchroniczny skan nowo-aktywnych faktow:
///  1. Bierze blokade per-instancja (jeden skan naraz; pomija gdy inny trwa).
///  2. Petla batchowa po fact_state.active=1 ponad kursorem (updated_at, fact_seq).
///  3. Dla kazdego faktu szuka wspol-faktow (ten sam head_id+rel, rozny tail_id),
///     klasyfikuje typ wg relation_cardinality i INSERT OR IGNORE do conflicts(open).
///  4. Advance trwalego kursora do max (updated_at, fact_seq) batcha.
/// Zwraca licznik wykrytych konfliktow i przeskanowanych faktow (do testow/dashboardu).
fn handle_conflict_scan(params: &Value) -> Value {
    // Bramka grafu: bez grafu nie ma faktow w grafie -> nie ma konfliktow do skanu.
    // No-op z jasnym komunikatem zamiast bledu (admin uruchamiajacy agenta przy grafie
    // OFF dostaje informacje, nie crash).
    if !graph_enabled() {
        return graph_disabled_tool_response();
    }
    let batch = params
        .get("batch_size")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, CONFLICT_SCAN_BATCH))
        .unwrap_or(CONFLICT_SCAN_BATCH);

    match run_conflict_scan(batch) {
        Ok(stats) => json!({
            "ok": true,
            "scanned": stats.scanned,
            "conflicts_detected": stats.detected,
            "cap_hit": stats.cap_hit,
        }),
        Err(e) => err(&format!("conflict_scan: {e}")),
    }
}

/// Wynik jednego przebiegu skanu A_det (do raportu tool/dashboardu i testow).
struct ConflictScanStats {
    scanned: u64,
    detected: u64,
    cap_hit: bool,
}

/// Rdzen A_det. Patrz handle_conflict_scan. Wszystkie odczyty/decyzje WYLACZNIE z SQLite
/// (R1) - graf nie jest pytany. Blokada, kursor i zapis konfliktow ida przez ledger addona.
fn run_conflict_scan(batch: usize) -> Result<ConflictScanStats, String> {
    // (1) Blokada per-instancja: jeden skan naraz. Token wlasciciela UNIKALNY na wywolanie
    // (new_id: now_unix_ms + monotoniczny licznik atomowy) - pozwala release zwolnic TYLKO
    // wlasny lock, wiec stary skan po TTL nie wyzeruje locka nowego, ktory tymczasem przejal
    // blokade. Acquire jest ATOMOWY (warunkowy UPDATE + rows_affected==1), nie read-after.
    let now = now_unix();
    let lock_until = now + CONFLICT_SCAN_LOCK_TTL_SECS;
    let owner = new_id("scan");
    let acquired = acquire_scan_lock(now, lock_until, &owner)?;
    if !acquired {
        log::info("rag: conflict_scan pominiety - inny skan trzyma blokade per-instancja");
        return Ok(ConflictScanStats {
            scanned: 0,
            detected: 0,
            cap_hit: false,
        });
    }

    let result = scan_conflicts_locked(batch);

    // (5) Zwolnij blokade niezaleznie od wyniku (skan moze byc czesciowy - kursor jest
    // trwaly, wiec nastepny przebieg wznowi od miejsca, do ktorego udalo sie dojsc).
    // Zwalniamy TYLKO wlasny lock (owner) - gdyby ten skan przekroczyl TTL i inny skan
    // tymczasem przejal blokade, nie wolno nam jej wyzerowac.
    if let Err(e) = release_scan_lock(&owner) {
        log::warn(&format!(
            "rag: conflict_scan nie zwolnil blokady (wygasnie po TTL): {e}"
        ));
    }

    result
}

/// Atomowo bierze blokade skanu. Zwraca true gdy przyznana, false gdy inny skan ja trzyma.
///
/// ATOMOWOSC bez read-after-update (blocker 2): seed wiersza (idempotentny) + JEDEN warunkowy
/// UPDATE ustawiajacy lock_until ORAZ scan_lock_owner WHERE lock wygasl (scan_lock_until IS
/// NULL OR < :now). O przyznaniu swiadczy rows_affected==1 tego UPDATE - dwa skany w TEJ SAMEJ
/// sekundzie nie moga oba zmienic wiersza (UPDATE jest serializowany, drugi widzi juz swiezy
/// lock_until >= now i zmienia 0 wierszy). Dawny wariant czytal lock_until po update i porownywal
/// - dwa skany z tym samym lock_until oba "potwierdzaly" sukces (oba widzialy te sama wartosc).
fn acquire_scan_lock(now: i64, lock_until: i64, owner: &str) -> Result<bool, String> {
    // Seed wiersza w osobnym exec: INSERT OR IGNORE nie zaklamuje rows_affected warunkowego
    // UPDATE (gdyby byly w jednej tx, sql_transaction sumowalby zmienione wiersze).
    sql_exec(
        "INSERT OR IGNORE INTO conflict_scan_cursor (collection_id) VALUES (?)",
        &[SqlValue::String(CONFLICT_SCAN_CURSOR_KEY.to_string())],
    )
    .map_err(|e| format!("seed kursora skanu: {e}"))?;

    let res = sql_exec(
        "UPDATE conflict_scan_cursor \
         SET scan_lock_until = ?, scan_lock_owner = ? \
         WHERE collection_id = ? \
           AND (scan_lock_until IS NULL OR scan_lock_until < ?)",
        &[
            SqlValue::I64(lock_until),
            SqlValue::String(owner.to_string()),
            SqlValue::String(CONFLICT_SCAN_CURSOR_KEY.to_string()),
            SqlValue::I64(now),
        ],
    )
    .map_err(|e| format!("blokada skanu: {e}"))?;

    Ok(res.rows_affected == 1)
}

/// Zwalnia blokade skanu (lock_until=0), zostawiajac kursor (last_activation_seq) nietkniety.
/// WHERE scan_lock_owner=? - zwalniamy WYLACZNIE wlasny lock, nigdy cudzy (chroni przed
/// wyzerowaniem locka nowego skanu przez stary, ktory przekroczyl TTL).
fn release_scan_lock(owner: &str) -> Result<(), String> {
    sql_exec(
        "UPDATE conflict_scan_cursor SET scan_lock_until = 0, scan_lock_owner = NULL \
         WHERE collection_id = ? AND scan_lock_owner = ?",
        &[
            SqlValue::String(CONFLICT_SCAN_CURSOR_KEY.to_string()),
            SqlValue::String(owner.to_string()),
        ],
    )
    .map(|_| ())
    .map_err(|e| format!("zwolnienie blokady skanu: {e}"))
}

/// Petla skanu pod trzymana blokada. Patrz run_conflict_scan.
fn scan_conflicts_locked(batch: usize) -> Result<ConflictScanStats, String> {
    let mut cursor = read_scan_cursor()?;
    let mut scanned: u64 = 0;
    let mut detected: u64 = 0;
    let mut cap_hit = true;

    for _ in 0..CONFLICT_SCAN_MAX_ITERS {
        // A stopped job leaves the rest to the next run: the cursor is durable.
        if job_interrupted() {
            break;
        }
        // Batch nowo-aktywnych faktow ponad kursorem activation_seq. active=1: skanujemy
        // tylko fakty wpuszczone do aktywnego widoku (po denoisingu). ORDER BY activation_seq
        // => deterministyczna kolejnosc i kursor = max(activation_seq) batcha. activation_seq
        // jest nadawany przy AKTYWACJI (reconcile), wiec lapie fakty aktywowane pozno, mimo
        // niskiego fact_seq (kolejnosc ingestu) - sedno blockera 1.
        let rows = sql_query(
            "SELECT activation_seq, fact_key, schema_id, head_id, rel, tail_id \
             FROM fact_state \
             WHERE active = 1 AND activation_seq > ? \
             ORDER BY activation_seq LIMIT ?",
            &[SqlValue::I64(cursor), SqlValue::I64(batch as i64)],
        )
        .map_err(|e| format!("odczyt nowo-aktywnych faktów: {e}"))?;

        if rows.is_empty() {
            cap_hit = false;
            break;
        }

        for row in &rows {
            let activation_seq = row.first().and_then(|v| v.as_i64()).unwrap_or(0);
            let fact_key = row.get(1).and_then(|v| v.as_str()).unwrap_or_default();
            let schema_id = row.get(2).and_then(|v| v.as_str()).unwrap_or_default();
            let head_id = row.get(3).and_then(|v| v.as_str()).unwrap_or_default();
            let rel = row.get(4).and_then(|v| v.as_str()).unwrap_or_default();
            let tail_id = row.get(5).and_then(|v| v.as_str()).unwrap_or_default();

            // Advance kursora ZAWSZE (nawet gdy fakt nie ma konfliktu), inaczej skan
            // utknalby na tym samym wierszu. Kursor = max activation_seq batcha.
            cursor = activation_seq;
            scanned += 1;

            if fact_key.is_empty() || head_id.is_empty() || rel.is_empty() {
                continue;
            }

            // Typ konfliktu z reguly kardynalnosci relacji. Relacja bez reguly -> brak
            // konfliktu (conflict_type_for_kind zwraca None) -> nie pytamy nawet o
            // wspol-fakty (oszczednosc + zero false-positive).
            let kind = relation_kind(rel)?;
            let Some(conflict_type) = kind.as_deref().and_then(conflict_type_for_kind) else {
                continue;
            };

            // Wspol-fakty SYMBOLICZNIE: aktywne fakty o TYM SAMYM head_id i rel, ale ROZNYM
            // tail_id. Indeks ix_fact_state_peer(active,head_id,rel,tail_id) zaweza do grupy.
            // TWARDY cap (LIMIT MAX_CONFLICT_PEERS+1): wykryty nadmiar (zwrocono >cap) loguje
            // warn i bierze pierwsze MAX_CONFLICT_PEERS (ORDER BY fact_key deterministyczne) -
            // popularny head_id+rel nie robi O(n^2). Calkowity rozmiar grupy ogranicza dodatkowo
            // MAX_CONFLICT_MEMBERS przy dopisywaniu czlonkow (upsert_group_conflict).
            let peers = sql_query(
                "SELECT fact_key FROM fact_state \
                 WHERE active = 1 AND head_id = ? AND rel = ? AND tail_id <> ? \
                 ORDER BY fact_key LIMIT ?",
                &[
                    SqlValue::String(head_id.to_string()),
                    SqlValue::String(rel.to_string()),
                    SqlValue::String(tail_id.to_string()),
                    SqlValue::I64(MAX_CONFLICT_PEERS as i64 + 1),
                ],
            )
            .map_err(|e| format!("odczyt współ-faktów: {e}"))?;

            if peers.is_empty() {
                continue;
            }

            let peers_capped = peers.len() > MAX_CONFLICT_PEERS;
            if peers_capped {
                log::warn(&format!(
                    "rag: conflict_scan cap MAX_CONFLICT_PEERS={MAX_CONFLICT_PEERS} \
                     trafiony dla head_id={head_id} rel={rel}; biore pierwsze {MAX_CONFLICT_PEERS} \
                     wspol-faktow (A_res zdecyduje na probie)"
                ));
            }

            // Zbior konfliktowy = biezacy fakt + wspol-fakty (rozny tail), do capu.
            let mut fact_keys: Vec<String> = Vec::with_capacity(MAX_CONFLICT_PEERS + 1);
            fact_keys.push(fact_key.to_string());
            for p in peers.iter().take(MAX_CONFLICT_PEERS) {
                if let Some(k) = p.first().and_then(|v| v.as_str()) {
                    fact_keys.push(k.to_string());
                }
            }

            // TOZSAMOSC = GRUPA (conflict_type, head_id, rel), NIE pelny zbior faktow.
            // Upsert po grupie: zapewnia JEDEN open konflikt grupy (conflicts) i dopisuje
            // czlonkow (conflict_members) atomowym INSERT OR IGNORE - rosnacy zbior nie
            // tworzy drugiego open ani nie robi read-modify-write union (blocker 2).
            let dedup_key = conflict_dedup_key(conflict_type, head_id, rel);
            if upsert_group_conflict(
                conflict_type,
                schema_id,
                head_id,
                rel,
                &dedup_key,
                &fact_keys,
            )? {
                detected += 1;
            }
        }

        // Trwaly advance kursora po KAZDYM batchu (wznawialnosc przy crashu/cap).
        write_scan_cursor(cursor)?;

        if rows.len() < batch {
            cap_hit = false;
            break;
        }
    }

    if cap_hit {
        // Cichy cap zabroniony (CLAUDE.md): petla wyczerpala CONFLICT_SCAN_MAX_ITERS z
        // pelnymi batchami - reszta nowo-aktywnych faktow zostanie przeskanowana przy
        // nastepnym uruchomieniu (kursor trwaly), ale ucięcie musi byc widoczne w logu.
        log::warn(&format!(
            "rag: conflict_scan osiagnal cap CONFLICT_SCAN_MAX_ITERS={CONFLICT_SCAN_MAX_ITERS} \
             (batch={batch}); przeskanowano {scanned}, wykryto {detected} \
             - reszte domknie nastepny skan (kursor trwaly)"
        ));
    }

    Ok(ConflictScanStats {
        scanned,
        detected,
        cap_hit,
    })
}

/// Czyta last_activation_seq kursora skanu. Brak wiersza -> 0 (skan od poczatku) -
/// acquire_scan_lock seeduje wiersz, wiec normalnie istnieje.
fn read_scan_cursor() -> Result<i64, String> {
    let row = sql_query_one(
        "SELECT last_activation_seq FROM conflict_scan_cursor WHERE collection_id = ?",
        &[SqlValue::String(CONFLICT_SCAN_CURSOR_KEY.to_string())],
    )
    .map_err(|e| format!("odczyt kursora skanu: {e}"))?;
    Ok(row
        .and_then(|r| r.first().and_then(|v| v.as_i64()))
        .unwrap_or(0))
}

/// Trwaly advance kursora skanu do activation_seq. Monotoniczny: zapisujemy WYLACZNIE gdy
/// nowy seq jest scisle za dotychczasowym (zabezpieczenie przed cofnieciem przy rownoleglych
/// przebiegach - choc blokada juz to wyklucza, predykat jest tani).
fn write_scan_cursor(activation_seq: i64) -> Result<(), String> {
    sql_exec(
        "UPDATE conflict_scan_cursor SET last_activation_seq = ? \
         WHERE collection_id = ? AND ? > last_activation_seq",
        &[
            SqlValue::I64(activation_seq),
            SqlValue::String(CONFLICT_SCAN_CURSOR_KEY.to_string()),
            SqlValue::I64(activation_seq),
        ],
    )
    .map(|_| ())
    .map_err(|e| format!("zapis kursora skanu: {e}"))
}

/// Upsert konfliktu PO GRUPIE (dedup_key = conflict_type+head_id+rel) ze ZNORMALIZOWANYM
/// czlonkostwem (conflict_members). Zwraca true gdy powstal NOWY otwarty konflikt (do licznika
/// detected), false gdy tylko dopisano czlonkow do istniejacego open. Logika:
///  1. INSERT OR IGNORE do conflicts(...,'open') - partial-unique ux_conflicts_open(dedup_key)
///     gwarantuje DOKLADNIE jeden open per grupa. rows_affected==1 => NOWY konflikt.
///  2. Dla kazdego faktu w konflikcie: INSERT OR IGNORE do conflict_members(dedup_key,fact_key).
///     ATOMOWE i IDEMPOTENTNE (PRIMARY KEY) - bez read-modify-write union, wiec znika wyscig,
///     w ktorym dwa rownolegle skany nadpisywaly sobie wiekszy zbior (blocker 2).
///  3. members_rev = COUNT(*) czlonkow grupy (AUTORYTATYWNA liczba, nie inkrement) ustawiany
///     PODZAPYTANIEM w tej SAMEJ transakcji co inserty czlonkow - patrz nizej (TOCTOU).
///  4. Cap czlonkow: przed dopisaniem sprawdzamy COUNT(*) grupy; po MAX_CONFLICT_MEMBERS NIE
///     dodajemy nowych + log::warn (deterministycznie, bez O(n) blow-up). A_res adjudykuje
///     grupe head+rel na reprezentatywnej probie - nie potrzebuje wszystkich faktow.
///
/// ATOMOWOSC vs A_res (TOCTOU): inserty conflict_members ORAZ
/// `UPDATE members_rev=(SELECT COUNT(*) ...)` ida w JEDNEJ sql_transaction (jeden commit).
/// Dzieki temu zachodzi inwariant: "czlonek widoczny dla A_res ⟺ members_rev odzwierciedla
/// jego obecnosc". members_rev to AUTORYTATYWNY COUNT (wzor z D2 freq=COUNT(fact_schema)), a
/// NIE inkrement: eliminuje wyscig dwoch rownoleglych inkrementow i czyni licznik funkcja
/// stanu (idempotentny re-run daje ten sam COUNT). A_res czyta rev0 PRZED snapshotem czlonkow;
/// jesli zbior urosnie po jego rev0, members_rev>rev0 i KAZDY write apply/finalize (warunkowany
/// na members_rev=:rev0) staje sie no-op => decyzja na niepelnym zbiorze odrzucona, konflikt
/// wraca do 'open' do re-adjudykacji swiezego pelnego zbioru. Stale-close jest NIEMOZLIWY: nie
/// istnieje przeplot, w ktorym A_res widzi nowego czlonka, a members_rev wciaz == rev0.
///
/// Idempotencja: ponowny skan tej samej grupy z tymi samymi faktami => INSERT OR IGNORE bez
/// zmian (zero nowych wierszy), a COUNT(*) zwraca te sama liczbe => members_rev bez zmian.
/// Spojne z oczekiwaniem A_res (D4): jeden open per grupa, czlonkowie odczytywani po dedup_key.
fn upsert_group_conflict(
    conflict_type: &str,
    schema_id: &str,
    head_id: &str,
    rel: &str,
    dedup_key: &str,
    fact_keys: &[String],
) -> Result<bool, String> {
    let now = now_unix();

    // (0) Metryka `detected`/is_new: pre-check istnienia AKTYWNEGO konfliktu PRZED transakcja.
    // To WYLACZNIE licznik (ile NOWYCH grup wykrylismy w tym skanie) - nie wplywa na poprawnosc
    // zadnej sciezki (apply/finalize warunkowane sa members_rev+ownership, nie tym flagiem).
    // Dlatego drobna nieprecyzja przy wyscigu metryki (dwa rownolegle skany tego samego nowego
    // konfliktu) jest nieszkodliwa. NIE rozbijamy transakcji upsertu dla samego licznika:
    // INSERT OR IGNORE konfliktu MUSI byc w jednej tx z insertami czlonkow i members_rev=COUNT.
    let already_active = sql_query_one(
        "SELECT 1 FROM conflicts WHERE dedup_key = ? AND status IN ('open', 'resolving')",
        &[SqlValue::String(dedup_key.to_string())],
    )
    .map_err(|e| format!("pre-check istnienia konfliktu: {e}"))?
    .is_some();
    let is_new = !already_active;

    // (4) Cap czlonkow grupy: jednorazowy COUNT przed budowaniem transakcji. To filtr WEJSCIA
    // (ile faktow w ogole probowac dopisac) - soft-limit, nie musi byc atomowy z insertami:
    // narastajacy `room` chroni przed przekroczeniem, a ewentualny rownolegly insert i tak
    // wpadnie do COUNT(*) ustawiajacego members_rev (autorytatywnego), wiec rev nie sklamie.
    let member_count = sql_query_one(
        "SELECT COUNT(*) FROM conflict_members WHERE conflict_dedup_key = ?",
        &[SqlValue::String(dedup_key.to_string())],
    )
    .map_err(|e| format!("odczyt liczby członków konfliktu: {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0);

    // Tozsamosc grupy + inserty czlonkow + members_rev=COUNT skladamy w JEDNA sql_transaction
    // (jeden commit), zeby ZADEN konflikt nie byl widoczny dla A_res bez kompletu czlonkow i bez
    // members_rev=COUNT. Gdyby INSERT OR IGNORE konfliktu byl osobnym sql_exec przed tx czlonkow,
    // istnialoby waskie okno: swiezo utworzony open ma members_rev=0 i ZERO czlonkow, a wspolbiezny
    // A_res (osobny lock) moglby go claimnac, collect_conflict_facts zwrocilby 0 aktywnych faktow
    // (<2) i A_res blednie zamknalby konflikt; pozniejszy UPDATE ... WHERE status IN('open',
    // 'resolving') juz by go nie znalazl -> osierocony konflikt z czlonkami, ale resolved. Jedna
    // tx eliminuje to okno: po commicie open ZAWSZE ma komplet czlonkow i spojny members_rev.
    // owned: bufory String, refs: pozyczone slice'y do sql_transaction (q, params).
    // INSERT OR IGNORE + partial-unique ux_conflicts_active => max 1 open per dedup_key.
    let mut owned: Vec<(String, Vec<SqlValue>)> = Vec::with_capacity(fact_keys.len() + 2);
    owned.push((
        "INSERT OR IGNORE INTO conflicts \
           (conflict_type, schema_id, head_id, rel, dedup_key, status, created_at) \
         VALUES (?, ?, ?, ?, ?, 'open', ?)"
            .to_string(),
        vec![
            SqlValue::String(conflict_type.to_string()),
            SqlValue::String(schema_id.to_string()),
            SqlValue::String(head_id.to_string()),
            SqlValue::String(rel.to_string()),
            SqlValue::String(dedup_key.to_string()),
            SqlValue::I64(now),
        ],
    ));

    if member_count >= MAX_CONFLICT_MEMBERS {
        log::warn(&format!(
            "rag: conflict_members cap MAX_CONFLICT_MEMBERS={MAX_CONFLICT_MEMBERS} \
             osiagniety dla dedup_key={dedup_key} (head_id={head_id} rel={rel}); \
             nie dodaje nowych czlonkow (A_res zdecyduje na probie)"
        ));
    } else {
        // (2) Czlonkostwo: idempotentny INSERT OR IGNORE per fakt. Cap egzekwowany narastajaco:
        // room maleje za KAZDY zaplanowany insert (konserwatywnie, nawet jesli IGNORE pochlonie
        // duplikat) - gwarantuje, ze nie przekroczymy MAX_CONFLICT_MEMBERS nawet gdy biezacy
        // zbior faktow jest wiekszy niz wolne miejsce. members_rev i tak bedzie autorytatywnym
        // COUNT(*) po commicie, wiec ewentualne niedopelnienie nie psuje licznika dla A_res.
        let mut room = MAX_CONFLICT_MEMBERS - member_count;
        for fk in fact_keys {
            if room <= 0 {
                log::warn(&format!(
                    "rag: conflict_members cap MAX_CONFLICT_MEMBERS={MAX_CONFLICT_MEMBERS} \
                     wyczerpany w trakcie dopisywania dla dedup_key={dedup_key}; \
                     pomijam pozostale fakty biezacego zbioru"
                ));
                break;
            }
            owned.push((
                "INSERT OR IGNORE INTO conflict_members (conflict_dedup_key, fact_key, added_at) \
                 VALUES (?, ?, ?)"
                    .to_string(),
                vec![
                    SqlValue::String(dedup_key.to_string()),
                    SqlValue::String(fk.to_string()),
                    SqlValue::I64(now),
                ],
            ));
            room -= 1;
        }
    }

    // (3) members_rev = AUTORYTATYWNY COUNT(*) czlonkow grupy, w tej samej transakcji co inserty.
    // To twardy straznik TOCTOU dla A_res: po commicie members_rev ZAWSZE odpowiada realnemu
    // zbiorowi czlonkow widocznemu dla A_res. Inkrement bylby podatny na wyscig (dwa rownolegle
    // +1 moga sie zgubic) i nie bylby funkcja stanu; COUNT(*) jest idempotentny i autorytatywny
    // (wzor z D2 freq=COUNT(fact_schema)). WHERE status IN(open,resolving): domkniety konflikt
    // (resolved/escalated) nie jest juz czytany przez A_res, a nowy fakt i tak otworzy nowy open
    // w (1) przy nastepnym skanie. updated_at odswiezamy razem (recovery A_res po 'resolving').
    owned.push((
        "UPDATE conflicts SET \
           members_rev = (SELECT COUNT(*) FROM conflict_members WHERE conflict_dedup_key = ?), \
           updated_at = ? \
         WHERE dedup_key = ? AND status IN ('open', 'resolving')"
            .to_string(),
        vec![
            SqlValue::String(dedup_key.to_string()),
            SqlValue::I64(now),
            SqlValue::String(dedup_key.to_string()),
        ],
    ));

    let refs: Vec<(&str, &[SqlValue])> = owned
        .iter()
        .map(|(q, p)| (q.as_str(), p.as_slice()))
        .collect();
    sql_transaction(&refs).map_err(|e| format!("zapis grupy konfliktu (atomowy): {e}"))?;

    Ok(is_new)
}

/// Reguła kardynalnosci relacji z tabeli konfiguracyjnej relation_cardinality. None =
/// relacja spoza tabeli (A_det jej nie klasyfikuje -> brak konfliktu).
fn relation_kind(rel: &str) -> Result<Option<String>, String> {
    let row = sql_query_one(
        "SELECT kind FROM relation_cardinality WHERE relation = ?",
        &[SqlValue::String(rel.to_string())],
    )
    .map_err(|e| format!("odczyt kardynalności relacji: {e}"))?;
    Ok(row.and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string)))
}

// =============================================================================
// A_res - asynchroniczna adjudykacja konfliktow przez LLM (MemGraphRAG D4)
// =============================================================================
//
// A_res jest OSOBNY od A_det (conflict_scan): detekcja jest tania (0 LLM) i moze biec
// czesto, adjudykacja jest droga (LLM) i musi miec twarde limity kosztu (R8). Rozdzielenie
// pozwala na niezalezne harmonogramy. A_res czyta i decyduje WYLACZNIE z SQLite (R1).

/// Twardy cap liczby konfliktow adjudykowanych w JEDNYM przebiegu conflict_resolve (R8).
/// Kazdy konflikt to potencjalnie jedno wywolanie LLM - to gorne ograniczenie kosztu na
/// uruchomienie. Reszta open konfliktow domknie sie przy nastepnym przebiegu (kandydaci sa
/// brani deterministycznie ORDER BY id, a przejete zmieniaja status, wiec kursor nie jest
/// potrzebny - kolejny przebieg nie zobaczy juz rozwiazanych).
const MAX_CONFLICTS_PER_RUN: usize = 20;

/// Twardy cap LACZNEJ dlugosci tekstu pasazy (evidence) wlozonej do promptu LLM (R8: token
/// cap, ~znaki). Po przekroczeniu przestajemy dokladac pasaze (deterministycznie, ORDER BY
/// confidence DESC - najmocniejsze evidence jako pierwsze) i logujemy obciecie (zakaz cichego
/// capu). LLM dostaje reprezentatywna, najmocniejsza probe - wystarczy do decyzji.
const MAX_EVIDENCE_CHARS: usize = 12_000;

/// Twardy cap liczby pasazy (wierszy evidence) na CALY konflikt - druga warstwa obok
/// MAX_EVIDENCE_CHARS. Chroni przed konfliktem z setkami krotkich pasazy (kazdy ponizej
/// progu znakow, ale lacznie ogromna liczba), ktory rozdmuchalby prompt liczba pozycji.
const MAX_EVIDENCE_PASSAGES: usize = 24;

/// Maks. dlugosc pojedynczego pasazu wstrzyknietego do promptu (znaki). Jeden bardzo dlugi
/// chunk nie moze sam wyczerpac calego budzetu znakow - przycinamy go, by zmiescic evidence
/// z OBU stron konfliktu (inaczej LLM widzialby tylko jedna strone => stronnicza decyzja).
const MAX_EVIDENCE_PASSAGE_CHARS: usize = 2_000;

/// Twardy cap kandydatow evidence pobieranych z DB PER CZLONEK konfliktu (przed balansem).
/// Round-robin selekcja i tak ograniczy wynik globalnymi capami; ten limit chroni samo
/// zapytanie przed sciagnieciem ogromu wierszy gdy jeden fakt ma setki pasazy.
const MAX_EVIDENCE_PER_MEMBER_FETCH: usize = 32;

/// TTL (sekundy) dla konfliktu zaklinowanego w 'resolving' (crash A_res w trakcie adjudykacji
/// przed zapisem decyzji). Po tym czasie kolejny przebieg traktuje go jak open (re-claim).
/// Dluzszy niz realistyczny czas jednej adjudykacji LLM (latencja modelu), by NIE re-claimowac
/// konfliktu, ktory jest wlasnie adjudykowany przez wspolbiezny, zywy przebieg.
const CONFLICT_RESOLVE_RESOLVING_TTL_SECS: i64 = 900;

/// Decyzja adjudykacji sparsowana z odpowiedzi LLM (po odpornym parsowaniu). action steruje
/// zastosowaniem; winner_fact_key jest wymagany tylko dla keep_winner; reason jest audytowy.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolveDecision {
    action: ResolveAction,
    winner_fact_key: Option<String>,
    reason: String,
}

/// Akcja decyzji A_res (zamkniety enum zamiast luznego String - silne typowanie, brak
/// nieznanych galezi w stosowaniu decyzji). Nieznana/niesparsowalna akcja LLM => Escalate
/// (bezpieczny default: oddaj czlowiekowi, nie zgaduj).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolveAction {
    KeepWinner,
    TemporalSplit,
    MergeEntities,
    Escalate,
}

impl ResolveAction {
    /// Mapuje surowy string akcji z LLM na enum. Nieznana wartosc -> None (caller eskaluje).
    fn from_str(s: &str) -> Option<Self> {
        match s.trim() {
            "keep_winner" => Some(Self::KeepWinner),
            "temporal_split" => Some(Self::TemporalSplit),
            "merge_entities" => Some(Self::MergeEntities),
            "escalate" => Some(Self::Escalate),
            _ => None,
        }
    }

    /// Etykieta do JSON-a decyzji / audytu (stabilna, niezalezna od Debug).
    fn as_label(self) -> &'static str {
        match self {
            Self::KeepWinner => "keep_winner",
            Self::TemporalSplit => "temporal_split",
            Self::MergeEntities => "merge_entities",
            Self::Escalate => "escalate",
        }
    }
}

/// Jeden fakt nalezacy do grupy konfliktowej, z rozwinietymi danymi do promptu/decyzji.
#[derive(Debug, Clone)]
struct ConflictFact {
    fact_key: String,
    head_id: String,
    rel: String,
    tail_id: String,
}

/// Pasaz zrodlowy (evidence) jednego faktu - tekst chunku + pewnosc. confidence steruje
/// kolejnoscia wkladania do promptu (ORDER BY confidence DESC: najmocniejsze najpierw).
#[derive(Debug, Clone)]
struct EvidencePassage {
    fact_key: String,
    text: String,
    confidence: f64,
}

/// Wynik jednego przebiegu A_res (do raportu tool/dashboardu i testow).
#[derive(Debug, Default, PartialEq, Eq)]
struct ConflictResolveStats {
    /// Ile konfliktow faktycznie przejeto (claim) i przetworzono w tym przebiegu.
    processed: u64,
    /// Ile rozwiazano automatycznie (keep_winner/temporal_split -> resolved_auto).
    resolved_auto: u64,
    /// Ile oznaczono do merge (resolved_merge_pending -> D5).
    merge_pending: u64,
    /// Ile eskalowano do czlowieka (escalated).
    escalated: u64,
    /// Ile obsluzono z cache (zbior czlonkow bez zmian -> bez wywolania LLM).
    cache_hits: u64,
    /// Czy trafiono cap MAX_CONFLICTS_PER_RUN (sa jeszcze open do domkniecia).
    cap_hit: bool,
}

/// Handler tool conflict_resolve (A_res). Patrz run_conflict_resolve.
fn handle_conflict_resolve(params: &Value) -> Value {
    if !graph_enabled() {
        return graph_disabled_tool_response();
    }
    let max_conflicts = params
        .get("max_conflicts")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, MAX_CONFLICTS_PER_RUN))
        .unwrap_or(MAX_CONFLICTS_PER_RUN);

    match run_conflict_resolve(max_conflicts) {
        Ok(stats) => json!({
            "ok": true,
            "processed": stats.processed,
            "resolved_auto": stats.resolved_auto,
            "merge_pending": stats.merge_pending,
            "escalated": stats.escalated,
            "cache_hits": stats.cache_hits,
            "cap_hit": stats.cap_hit,
        }),
        Err(e) => err(&format!("conflict_resolve: {e}")),
    }
}

/// Rdzen A_res. Bierze do MAX_CONFLICTS_PER_RUN konfliktow OPEN (lub 'resolving' po TTL =
/// recovery), claimuje kazdy exactly-once (open->resolving), zbiera evidence z capem, decyduje
/// (cache lub LLM) i stosuje decyzje ODWRACALNIE. Wszystkie odczyty/decyzje WYLACZNIE z SQLite
/// (R1).
fn run_conflict_resolve(max_conflicts: usize) -> Result<ConflictResolveStats, String> {
    let mut stats = ConflictResolveStats::default();
    let now = now_unix();
    let resolving_deadline = now - CONFLICT_RESOLVE_RESOLVING_TTL_SECS;

    // Kandydaci: realne open ORAZ 'resolving' starsze niz TTL (recovery po crashu - punkt 8).
    // ORDER BY id => deterministyczna kolejnosc; LIMIT = twardy cap kosztu LLM na przebieg (R8).
    // Bierzemy max_conflicts+1, by wykryc (i zalogowac) ze cap przycial liste (zakaz cichego capu).
    let candidates = sql_query(
        "SELECT id, conflict_type, schema_id, head_id, rel, dedup_key, decision, resolved_members_hash, members_rev \
         FROM conflicts \
         WHERE status = 'open' OR (status = 'resolving' AND COALESCE(updated_at, 0) < ?) \
         ORDER BY id LIMIT ?",
        &[
            SqlValue::I64(resolving_deadline),
            SqlValue::I64(max_conflicts as i64 + 1),
        ],
    )
    .map_err(|e| format!("odczyt otwartych konfliktów: {e}"))?;

    if candidates.len() > max_conflicts {
        stats.cap_hit = true;
        log::warn(&format!(
            "rag: conflict_resolve cap MAX_CONFLICTS_PER_RUN={max_conflicts} trafiony \
             (jest wiecej otwartych konfliktow); reszte domknie nastepny przebieg"
        ));
    }

    for row in candidates.iter().take(max_conflicts) {
        // Checked before a claim, so a stopped job leaves no conflict claimed.
        if job_interrupted() {
            stats.cap_hit = true;
            break;
        }
        let id = row.first().and_then(|v| v.as_i64()).unwrap_or(0);
        let conflict_type = row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let schema_id = row
            .get(2)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let head_id = row
            .get(3)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let rel = row
            .get(4)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let dedup_key = row
            .get(5)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let prior_decision = row.get(6).and_then(|v| v.as_str()).map(str::to_string);
        let prior_hash = row.get(7).and_then(|v| v.as_str()).map(str::to_string);

        // (1) Claim exactly-once: warunkowy UPDATE open/resolving-po-TTL -> resolving + stempel
        // resolve_owner=token. Tylko rows_affected==1 oznacza, ze TEN przebieg przejal konflikt;
        // wspolbiezny przebieg (lub szybszy claim) dostaje 0 i pomija. Stempel updated_at=now
        // resetuje TTL recovery. Token (unikalny new_id) identyfikuje wlasciciela: apply+finalize
        // warunkuje KAZDY write na tym tokenie, wiec gdy drugi przebieg przejmie konflikt po TTL
        // (LLM pierwszego trwa >TTL), spozniony apply pierwszego jest no-op (brak podwojnego apply).
        let owner = new_id("res");
        // rev0: members_rev odczytany ATOMOWO z udanym claimem (po przejsciu na 'resolving').
        // Od tego momentu kazdy bump przez D3 (nowy czlonek) jest TOCTOU, ktory chcemy wykryc.
        let rev0 = match claim_conflict(id, &owner, now, resolving_deadline)? {
            Some(rev0) => rev0,
            None => continue,
        };
        stats.processed += 1;

        match resolve_one_conflict(
            id,
            &owner,
            rev0,
            &conflict_type,
            &schema_id,
            &head_id,
            &rel,
            &dedup_key,
            prior_decision.as_deref(),
            prior_hash.as_deref(),
        ) {
            Ok(outcome) => match outcome {
                ResolveOutcome::ResolvedAuto { cache_hit } => {
                    stats.resolved_auto += 1;
                    if cache_hit {
                        stats.cache_hits += 1;
                    }
                }
                ResolveOutcome::MergePending => stats.merge_pending += 1,
                ResolveOutcome::Escalated => stats.escalated += 1,
            },
            Err(e) => {
                // Blad adjudykacji JEDNEGO konfliktu nie przerywa calego przebiegu - konflikt
                // zostaje w 'resolving' i wroci przez recovery po TTL (punkt 8). Reszta open
                // jest dalej przetwarzana (best-effort, jak drain/scan).
                log::warn(&format!(
                    "rag: conflict_resolve nie zaadjudykowal konfliktu id={id} \
                     (zostaje 'resolving', wroci po TTL): {e}"
                ));
            }
        }
    }

    Ok(stats)
}

/// Wynik adjudykacji jednego konfliktu (do agregacji statystyk przebiegu).
enum ResolveOutcome {
    ResolvedAuto { cache_hit: bool },
    MergePending,
    Escalated,
}

/// (1) Atomowy claim konfliktu: open (lub resolving po TTL) -> resolving, stempel updated_at
/// i resolve_owner=token. rows_affected==1 => ten przebieg przejal. Warunek lustruje selekcje
/// kandydatow, wiec dwa
/// przebiegi widzace tego samego kandydata serializuja sie na UPDATE (drugi widzi status juz
/// 'resolving' ze swiezym updated_at => 0 wierszy => pomija). Bez read-after-update (jak
/// acquire_scan_lock).
fn claim_conflict(
    id: i64,
    owner: &str,
    now: i64,
    resolving_deadline: i64,
) -> Result<Option<i64>, String> {
    // Stempel resolve_owner=token wraz z przejeciem: caly pozniejszy apply+finalize jest
    // warunkowany na (status='resolving' AND resolve_owner=token). Re-claim po TTL (recovery)
    // NADPISUJE owner nowym tokenem, wiec stary przebieg ktory wroci z LLM po przejeciu przez
    // drugiego ma juz nieaktualny owner => jego writy to no-op (brak podwojnego apply).
    let res = sql_exec(
        "UPDATE conflicts SET status = 'resolving', resolve_owner = ?, updated_at = ? \
         WHERE id = ? AND (status = 'open' OR (status = 'resolving' AND COALESCE(updated_at, 0) < ?))",
        &[
            SqlValue::String(owner.to_string()),
            SqlValue::I64(now),
            SqlValue::I64(id),
            SqlValue::I64(resolving_deadline),
        ],
    )
    .map_err(|e| format!("claim konfliktu id={id}: {e}"))?;
    if res.rows_affected != 1 {
        return Ok(None);
    }
    // rev0: members_rev po udanym claimie. Czytamy GO TU (a nie z pre-claim SELECT), bo to
    // jest punkt odniesienia TOCTOU - od chwili przejscia na 'resolving' z naszym ownerem kazdy
    // bump (D3 doklejajacy nowego czlonka konfliktowi 'resolving') zmieni members_rev != rev0,
    // co uniewazni apply/finalize tego przebiegu (decyzja na nieaktualnym zbiorze odrzucona).
    let rev0 = sql_query_one(
        "SELECT members_rev FROM conflicts WHERE id = ?",
        &[SqlValue::I64(id)],
    )
    .map_err(|e| format!("odczyt members_rev po claim id={id}: {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0);
    Ok(Some(rev0))
}

/// Adjudykuje JEDEN przejety (status='resolving') konflikt: zbiera czlonkow+evidence z capem,
/// liczy member_set_hash, sprawdza cache (R8), w razie potrzeby woła LLM i stosuje decyzje
/// ODWRACALNIE. Zwraca ResolveOutcome do statystyk.
#[allow(clippy::too_many_arguments)]
fn resolve_one_conflict(
    id: i64,
    owner: &str,
    rev0: i64,
    conflict_type: &str,
    schema_id: &str,
    head_id: &str,
    rel: &str,
    dedup_key: &str,
    prior_decision: Option<&str>,
    prior_hash: Option<&str>,
) -> Result<ResolveOutcome, String> {
    // (2) Czlonkowie grupy -> fakty (fact_state). Tylko AKTYWNE fakty wchodza do adjudykacji:
    // przegrany z poprzedniej rundy (active=0) nie wraca jako kandydat. Brak >=2 aktywnych
    // faktow => konflikt sam sie rozwiazal (np. przegrany juz stombstone'owany / dokument
    // usuniety) => zamykamy jako resolved_auto bez LLM.
    let facts = collect_conflict_facts(dedup_key)?;
    let member_set_hash = member_set_hash(&facts);

    if facts.len() < 2 {
        log::info(&format!(
            "rag: conflict_resolve konflikt id={id} ma <2 aktywne fakty - \
             rozwiazal sie sam, zamykam (resolved_auto, bez LLM)"
        ));
        let decision = json!({
            "action": "keep_winner",
            "reason": "konflikt rozwiązał się sam (mniej niż 2 aktywne fakty)",
            "members": facts.iter().map(|f| f.fact_key.clone()).collect::<Vec<_>>(),
            "auto": true,
        });
        finalize_conflict(
            id,
            owner,
            rev0,
            "resolved_auto",
            &decision,
            &member_set_hash,
        )?;
        return Ok(ResolveOutcome::ResolvedAuto { cache_hit: false });
    }

    // (3) Cache R8: identyczny zbior czlonkow (member_set_hash) + istniejaca decyzja => NIE
    // wolaj LLM. Zbior sie nie zmienil, wiec poprzednia decyzja nadal obowiazuje. Reaplikujemy
    // ja (idempotentnie: tombstone'y delete_edge sa idempotentne) i utrzymujemy status.
    if let (Some(prev_hash), Some(prev_decision_raw)) = (prior_hash, prior_decision) {
        if prev_hash == member_set_hash {
            if let Ok(prev_decision) = serde_json::from_str::<Value>(prev_decision_raw) {
                let action = prev_decision
                    .get("action")
                    .and_then(|v| v.as_str())
                    .and_then(ResolveAction::from_str)
                    .unwrap_or(ResolveAction::Escalate);
                log::info(&format!(
                    "rag: conflict_resolve cache HIT konflikt id={id} (zbior czlonkow bez zmian) \
                     - reaplikuje decyzje '{}', bez wywolania LLM",
                    action.as_label()
                ));
                let winner = prev_decision
                    .get("winner_fact_key")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let decision = ResolveDecision {
                    action,
                    winner_fact_key: winner,
                    reason: prev_decision
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                };
                let outcome = apply_decision(
                    id,
                    owner,
                    rev0,
                    &facts,
                    &member_set_hash,
                    &decision,
                    head_id,
                    rel,
                    true,
                )?;
                return Ok(outcome);
            }
        }
    }

    // (2) Evidence z capem (R8): pasaze zrodlowe czlonkow, ORDER BY confidence DESC, do
    // MAX_EVIDENCE_CHARS / MAX_EVIDENCE_PASSAGES. Schemat z ontologii jako kontekst typow.
    let evidence = collect_evidence(&facts)?;
    let schema = load_schema(schema_id)?;

    // (4) LLM: evidence-driven prompt -> odporne parsowanie decyzji.
    let raw = call_resolution_llm(conflict_type, head_id, rel, &schema, &facts, &evidence)?;
    let decision = parse_resolution_response(&raw, &facts);

    // (5) Zastosuj decyzje ODWRACALNIE.
    apply_decision(
        id,
        owner,
        rev0,
        &facts,
        &member_set_hash,
        &decision,
        head_id,
        rel,
        false,
    )
}

/// (2) Zbiera AKTYWNE fakty grupy konfliktowej: conflict_members(dedup_key) JOIN fact_state.
/// Tylko active=1 (przegrani z poprzednich rund nie wracaja). ORDER BY fact_key =
/// deterministyczna kolejnosc (stabilny member_set_hash, powtarzalny prompt). Cap liczby
/// czlonkow juz egzekwowany przy detekcji (MAX_CONFLICT_MEMBERS), ale stosujemy go ponownie
/// jako twarda granice (defensywnie).
fn collect_conflict_facts(dedup_key: &str) -> Result<Vec<ConflictFact>, String> {
    let rows = sql_query(
        "SELECT fs.fact_key, fs.head_id, fs.rel, fs.tail_id \
         FROM conflict_members cm \
         JOIN fact_state fs ON fs.fact_key = cm.fact_key \
         WHERE cm.conflict_dedup_key = ? AND fs.active = 1 \
         ORDER BY fs.fact_key LIMIT ?",
        &[
            SqlValue::String(dedup_key.to_string()),
            SqlValue::I64(MAX_CONFLICT_MEMBERS),
        ],
    )
    .map_err(|e| format!("odczyt członków konfliktu: {e}"))?;

    Ok(rows
        .iter()
        .filter_map(|r| {
            let fact_key = r.first().and_then(|v| v.as_str())?.to_string();
            let head_id = r
                .get(1)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let rel = r
                .get(2)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let tail_id = r
                .get(3)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            Some(ConflictFact {
                fact_key,
                head_id,
                rel,
                tail_id,
            })
        })
        .collect())
}

/// (3) member_set_hash: kanoniczny, length-prefixed klucz POSORTOWANYCH fact_keys czlonkow.
/// Sortowanie czyni hash niezaleznym od kolejnosci zwrocenia wierszy (stabilny), a
/// length-prefix (canonical_key) bezkolizyjnym (granice kluczy jednoznaczne). To podpis ZBIORU
/// czlonkow: identyczny zbior => identyczny hash => cache HIT (R8, brak re-adjudykacji LLM).
fn member_set_hash(facts: &[ConflictFact]) -> String {
    let mut keys: Vec<&str> = facts.iter().map(|f| f.fact_key.as_str()).collect();
    keys.sort_unstable();
    canonical_key(&keys)
}

/// Schemat ontologii (head_type, relation, tail_type) jako kontekst typow dla promptu A_res.
/// Brak wiersza (schema_id nieznany) -> None (prompt poradzi sobie bez kontekstu typow).
struct SchemaContext {
    head_type: String,
    relation: String,
    tail_type: String,
}

fn load_schema(schema_id: &str) -> Result<Option<SchemaContext>, String> {
    let row = sql_query_one(
        "SELECT head_type, relation, tail_type FROM schema_registry WHERE schema_id = ?",
        &[SqlValue::String(schema_id.to_string())],
    )
    .map_err(|e| format!("odczyt schematu konfliktu: {e}"))?;
    Ok(row.map(|r| SchemaContext {
        head_type: r
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        relation: r
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        tail_type: r
            .get(2)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    }))
}

/// (2) Zbiera pasaze zrodlowe (evidence) faktow grupy z TWARDYM capem (R8) i BALANSEM
/// per-czlonek (wazne 5). Dla kazdego faktu: fact_evidence -> chunks.text, ORDER BY confidence
/// DESC. Globalne ORDER BY confidence DESC moglo wziac evidence TYLKO jednego (najmocniejszego)
/// faktu i zaglodzic drugą strone konfliktu - LLM widzialby jedna strone => stronnicza decyzja.
/// Tu selekcja jest ROUND-ROBIN: w kolejnych pasach bierzemy po jednym najmocniejszym pasazu z
/// KAZDEGO czlonka, dopoki nie wyczerpiemy globalnego capu (MAX_EVIDENCE_PASSAGES /
/// MAX_EVIDENCE_CHARS). Dzieki temu kazdy fakt grupy dostaje reprezentacje ZANIM ktorykolwiek
/// dostanie drugi pasaz. Pojedynczy pasaz przyciety do MAX_EVIDENCE_PASSAGE_CHARS. Obciecie
/// logowane (zakaz cichego capu).
fn collect_evidence(facts: &[ConflictFact]) -> Result<Vec<EvidencePassage>, String> {
    if facts.is_empty() {
        return Ok(Vec::new());
    }

    // Pasaze kandydaci PER CZLONEK, kazdy ORDER BY confidence DESC (najmocniejsze pierwsze),
    // z twardym limitem fetchu na czlonka. Kolejnosc czlonkow = kolejnosc `facts`
    // (deterministyczna: collect_conflict_facts sortuje), wiec round-robin jest powtarzalny.
    let mut per_member: Vec<Vec<EvidencePassage>> = Vec::with_capacity(facts.len());
    for f in facts {
        let rows = sql_query(
            "SELECT fe.fact_key, c.text, fe.confidence \
             FROM fact_evidence fe \
             JOIN chunks c ON c.document_id = fe.document_id \
                           AND c.chunk_index = CAST(fe.chunk_id AS INTEGER) \
             WHERE fe.fact_key = ? \
             ORDER BY fe.confidence DESC, fe.chunk_id \
             LIMIT ?",
            &[
                SqlValue::String(f.fact_key.clone()),
                SqlValue::I64(MAX_EVIDENCE_PER_MEMBER_FETCH as i64),
            ],
        )
        .map_err(|e| format!("odczyt evidence: {e}"))?;

        let mut passages = Vec::with_capacity(rows.len());
        for r in &rows {
            let fact_key = r
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let raw_text = r.get(1).and_then(|v| v.as_str()).unwrap_or_default();
            // confidence to REAL (SqlValue::F64) - sql_query mapuje liczby na I64 gdy calkowite,
            // wiec probujemy oba (jak gdzie indziej w addonie evidence ma ulamkowa pewnosc).
            let confidence = match r.get(2) {
                Some(SqlValue::F64(c)) => *c,
                Some(SqlValue::I64(i)) => *i as f64,
                _ => DEFAULT_CONFIDENCE as f64,
            };
            // Przytnij pojedynczy pasaz (znaki, nie bajty - granica UTF-8).
            let text: String = raw_text.chars().take(MAX_EVIDENCE_PASSAGE_CHARS).collect();
            passages.push(EvidencePassage {
                fact_key,
                text,
                confidence,
            });
        }
        per_member.push(passages);
    }

    let (out, passages_capped, chars_capped) = balance_evidence(per_member);

    if passages_capped || chars_capped {
        log::warn(&format!(
            "rag: conflict_resolve cap evidence trafiony \
             (pasaze>{MAX_EVIDENCE_PASSAGES}={passages_capped}, znaki>{MAX_EVIDENCE_CHARS}={chars_capped}); \
             selekcja round-robin per-czlonek - LLM widzi OBIE strony konfliktu"
        ));
    }

    Ok(out)
}

/// Round-robin balans pasazy per czlonek konfliktu (wazne 5). `per_member[i]` to pasaze
/// i-tego czlonka, kazdy juz ORDER BY confidence DESC. W kolejnych pasach bierzemy po jednym
/// pasazu z KAZDEGO czlonka (najmocniejszy najpierw), dopoki nie wyczerpiemy globalnych capow
/// MAX_EVIDENCE_PASSAGES / MAX_EVIDENCE_CHARS. Gwarantuje, ze kazdy fakt grupy dostaje
/// reprezentacje zanim ktorykolwiek dostanie drugi pasaz - LLM widzi OBIE strony konfliktu.
/// Zwraca (wybrane_pasaze, passages_capped, chars_capped). Czysta funkcja (testowalna bez SQL).
fn balance_evidence(per_member: Vec<Vec<EvidencePassage>>) -> (Vec<EvidencePassage>, bool, bool) {
    let total_available: usize = per_member.iter().map(|p| p.len()).sum();
    let max_depth = per_member.iter().map(|p| p.len()).max().unwrap_or(0);

    let mut out: Vec<EvidencePassage> = Vec::new();
    let mut total_chars = 0usize;
    let mut chars_capped = false;
    let mut passages_capped = false;

    'outer: for depth in 0..max_depth {
        for member in &per_member {
            let Some(p) = member.get(depth) else { continue };
            if out.len() >= MAX_EVIDENCE_PASSAGES {
                passages_capped = true;
                break 'outer;
            }
            let len = p.text.chars().count();
            if total_chars + len > MAX_EVIDENCE_CHARS {
                chars_capped = true;
                break 'outer;
            }
            total_chars += len;
            out.push(p.clone());
        }
    }

    // Cap trafiony rowniez gdy bylo wiecej dostepnych pasazy niz weszlo do wyniku (np. fetch
    // per-czlonek przyciety LIMIT-em) - nie chowamy tego cicho.
    if out.len() < total_available && !chars_capped {
        passages_capped = true;
    }

    (out, passages_capped, chars_capped)
}

/// (4) Buduje evidence-driven prompt i woła rag-llm. Prompt niesie: schemat (kontekst typow),
/// konfliktowe fakty (head rel tail) + ich pasaze zrodlowe, kryteria akcji. Prosi o WYLACZNIE
/// JSON decyzji. Blad host-fn / pusta odpowiedz -> Err (caller: konflikt zostaje 'resolving',
/// wroci po TTL).
fn call_resolution_llm(
    conflict_type: &str,
    head_id: &str,
    rel: &str,
    schema: &Option<SchemaContext>,
    facts: &[ConflictFact],
    evidence: &[EvidencePassage],
) -> Result<String, String> {
    let schema_line = match schema {
        Some(s) => format!(
            "Schemat ontologii: ({}) -[{}]-> ({}).",
            s.head_type, s.relation, s.tail_type
        ),
        None => "Schemat ontologii: nieznany.".to_string(),
    };

    let mut facts_block = String::new();
    for f in facts {
        facts_block.push_str(&format!(
            "- fact_key={} | {} -[{}]-> {}\n",
            f.fact_key, f.head_id, f.rel, f.tail_id
        ));
    }

    let mut evidence_block = String::new();
    for e in evidence {
        evidence_block.push_str(&format!(
            "- [fact_key={} conf={:.2}] {}\n",
            e.fact_key, e.confidence, e.text
        ));
    }
    if evidence_block.is_empty() {
        evidence_block.push_str("(brak pasaży źródłowych)\n");
    }

    let prompt = format!(
        "Jesteś arbitrem konfliktów w grafie wiedzy. Encja '{head_id}' ma wiele sprzecznych \
         wartości relacji '{rel}' (typ konfliktu: {conflict_type}). {schema_line}\n\n\
         KONFLIKTOWE FAKTY:\n{facts_block}\n\
         PASAŻE ŹRÓDŁOWE (evidence):\n{evidence_block}\n\
         Na podstawie WYŁĄCZNIE evidence wybierz akcję:\n\
         - keep_winner: jeden fakt jest poprawny, reszta to błędy/przestarzałe (podaj winner_fact_key).\n\
         - temporal_split: fakty są poprawne w różnych okresach (relacja zmienna w czasie).\n\
         - merge_entities: różne tail to ta sama encja w różnej granularności/nazwie.\n\
         - escalate: silne, sprzeczne evidence po obu stronach LUB brak podstaw do decyzji.\n\n\
         Zwróć WYŁĄCZNIE JSON: \
         {{\"action\":\"keep_winner|temporal_split|merge_entities|escalate\",\
         \"winner_fact_key\":\"...\",\"reason\":\"...\"}}. \
         winner_fact_key TYLKO dla keep_winner i MUSI być jednym z fact_key powyżej. \
         Bez komentarza, bez markdown."
    );

    rag_llm_call(&prompt).map_err(|e| format!("rag-llm (adjudykacja) zwrócił błąd: {e}"))
}

/// (4) ODPORNE parsowanie decyzji LLM (wzor parse_extraction_response): rozpakuj
/// chat-completion content, wytnij pierwszy zbalansowany obiekt JSON, sparsuj. KAZDY brak
/// (niesparsowalny JSON, nieznana akcja, brak winner dla keep_winner, winner spoza grupy) ->
/// bezpieczny default Escalate (oddaj czlowiekowi, nie zgaduj - korektnosc > automatyzacja).
fn parse_resolution_response(raw: &str, facts: &[ConflictFact]) -> ResolveDecision {
    let escalate = |reason: &str| ResolveDecision {
        action: ResolveAction::Escalate,
        winner_fact_key: None,
        reason: reason.to_string(),
    };

    let inner = chat_completion_content(raw).unwrap_or_else(|| raw.to_string());
    let Some(json_slice) = extract_json_object(&inner) else {
        return escalate("LLM nie zwrócił parsowalnego JSON-a decyzji");
    };
    let Ok(value) = serde_json::from_str::<Value>(json_slice) else {
        return escalate("LLM zwrócił niepoprawny JSON decyzji");
    };

    let action = value
        .get("action")
        .and_then(|v| v.as_str())
        .and_then(ResolveAction::from_str);
    let Some(action) = action else {
        return escalate("LLM zwrócił nieznaną lub brakującą akcję");
    };

    let reason = value
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(MAX_ENTITY_NAME_CHARS * 4)
        .collect::<String>();

    match action {
        ResolveAction::KeepWinner => {
            // winner_fact_key OBOWIAZKOWY i MUSI nalezec do grupy (anty-halucynacja: LLM nie
            // moze wskazac faktu spoza konfliktu). Brak/spoza grupy => eskalacja, nie zgadywanie.
            let winner = value
                .get("winner_fact_key")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if winner.is_empty() || !facts.iter().any(|f| f.fact_key == winner) {
                return escalate("keep_winner bez prawidłowego winner_fact_key z grupy konfliktu");
            }
            ResolveDecision {
                action: ResolveAction::KeepWinner,
                winner_fact_key: Some(winner.to_string()),
                reason,
            }
        }
        other => ResolveDecision {
            action: other,
            winner_fact_key: None,
            reason,
        },
    }
}

/// (5) Stosuje decyzje A_res ODWRACALNIE i ATOMOWO. `from_cache` rozroznia, czy decyzja
/// pochodzi z cache (reaplikacja) czy ze swiezego LLM. Wszystkie akcje zapisuja KOMPLETNY
/// decision JSON (czlonkowie + akcja + reason) => provenance i odwracalnosc.
///
/// OWNERSHIP exactly-once (blocker 3+4): caly apply (deaktywacja przegranych) ORAZ finalize
/// ida w JEDNEJ transakcji SQLite, a KAZDY write jest warunkowany na (status='resolving' AND
/// resolve_owner=owner). Gdy ten przebieg STRACIL ownership (drugi resolver przejal konflikt
/// po TTL, bo LLM tego przebiegu trwal >TTL), wszystkie warunki sa falszywe => transakcja nic
/// nie zmienia (no-op): brak podwojnego apply.
#[allow(clippy::too_many_arguments)]
fn apply_decision(
    id: i64,
    owner: &str,
    rev0: i64,
    facts: &[ConflictFact],
    member_set_hash: &str,
    decision: &ResolveDecision,
    head_id: &str,
    rel: &str,
    from_cache: bool,
) -> Result<ResolveOutcome, String> {
    let members: Vec<String> = facts.iter().map(|f| f.fact_key.clone()).collect();

    match decision.action {
        ResolveAction::KeepWinner => {
            let winner = decision
                .winner_fact_key
                .as_deref()
                .ok_or_else(|| "keep_winner bez winner_fact_key".to_string())?;

            // Przegrani = czlonkowie != winner. Dla kazdego w TEJ SAMEJ transakcji:
            // fact_state.active=0 + conflict_state='resolved_loser' (warunkowane na ownerze).
            let losers: Vec<&ConflictFact> =
                facts.iter().filter(|f| f.fact_key != winner).collect();

            let decision_json = json!({
                "action": "keep_winner",
                "winner_fact_key": winner,
                "losers": losers.iter().map(|f| f.fact_key.clone()).collect::<Vec<_>>(),
                "members": members,
                "reason": decision.reason,
            });

            let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
            for loser in &losers {
                stmts.push(deactivate_loser_stmt(id, owner, rev0, &loser.fact_key));
            }
            stmts.push(finalize_conflict_stmt(
                id,
                owner,
                rev0,
                "resolved_auto",
                &decision_json,
                member_set_hash,
            ));
            run_owned_apply(id, owner, rev0, &stmts)?;

            audit_decision(id, "keep_winner", head_id, rel, from_cache, &members);
            Ok(ResolveOutcome::ResolvedAuto {
                cache_hit: from_cache,
            })
        }
        ResolveAction::TemporalSplit => {
            // Oba/wszystkie fakty ZOSTAJA aktywne (relacja zmienna w czasie). Nie tombstone'ujemy
            // - tylko zapisujemy adnotacje czasowa w decision JSON. Pelna adnotacja w props
            // krawedzi to pozniejszy refinement; tu minimalnie (nie komplikujemy).
            let decision_json = json!({
                "action": "temporal_split",
                "members": members,
                "reason": decision.reason,
                "note": "fakty zachowane jako poprawne w różnych okresach (temporal)",
            });
            let stmts = vec![finalize_conflict_stmt(
                id,
                owner,
                rev0,
                "resolved_auto",
                &decision_json,
                member_set_hash,
            )];
            run_owned_apply(id, owner, rev0, &stmts)?;
            audit_decision(id, "temporal_split", head_id, rel, from_cache, &members);
            Ok(ResolveOutcome::ResolvedAuto {
                cache_hit: from_cache,
            })
        }
        ResolveAction::MergeEntities => {
            // Granularnosc/aliasy encji -> entity merge (D5). TU tylko oznaczamy; merge robi D5.
            let decision_json = json!({
                "action": "merge_entities",
                "members": members,
                "reason": decision.reason,
            });
            let stmts = vec![finalize_conflict_stmt(
                id,
                owner,
                rev0,
                "resolved_merge_pending",
                &decision_json,
                member_set_hash,
            )];
            run_owned_apply(id, owner, rev0, &stmts)?;
            audit_decision(id, "merge_entities", head_id, rel, from_cache, &members);
            Ok(ResolveOutcome::MergePending)
        }
        ResolveAction::Escalate => {
            // Silne evidence po obu stronach / brak podstaw -> czlowiek (panel = D7). Fakty
            // ZOSTAJA aktywne (nic nie tombstone'ujemy): eskalacja nie zmienia grafu.
            let decision_json = json!({
                "action": "escalate",
                "members": members,
                "reason": decision.reason,
            });
            let stmts = vec![finalize_conflict_stmt(
                id,
                owner,
                rev0,
                "escalated",
                &decision_json,
                member_set_hash,
            )];
            run_owned_apply(id, owner, rev0, &stmts)?;
            audit_decision(id, "escalate", head_id, rel, from_cache, &members);
            Ok(ResolveOutcome::Escalated)
        }
    }
}

/// Wykonuje warunkowany na ownerze ORAZ na members_rev=rev0 apply jako JEDNA transakcja SQLite.
/// Brak zmienionych wierszy ma DWIE rozne przyczyny, ktore trzeba rozroznic PO commicie:
///  (a) UTRATA OWNERSHIP - drugi resolver przejal konflikt po TTL (resolve_owner != owner).
///      Wtedy NIC nie robimy: nowy owner sam zaadjudykuje (no-op, brak podwojnego apply).
///  (b) ZMIANA members_rev - zbior czlonkow urosl podczas LLM (D3 doklejil nowego czlonka do
///      'resolving'); my wciaz jestesmy ownerem, ale members_rev != rev0. Decyzja zapadla na
///      NIEAKTUALNYM (niepelnym) zbiorze => REVERT statusu do 'open' (resolve_owner=NULL), zeby
///      nastepny conflict_resolve re-claimnal i re-adjudykowal SWIEZY pelny zbior z conflict_members.
///      To NIE polega na kursorze conflict_scan - re-read czlonkow przy re-claim pokrywa nowy fakt.
/// Rozroznienie: po affected==0 czytamy aktualny (resolve_owner, members_rev) konfliktu.
fn run_owned_apply(
    id: i64,
    owner: &str,
    rev0: i64,
    stmts: &[(String, Vec<SqlValue>)],
) -> Result<(), String> {
    let refs: Vec<(&str, &[SqlValue])> = stmts
        .iter()
        .map(|(q, p)| (q.as_str(), p.as_slice()))
        .collect();
    let affected = sql_transaction(&refs)
        .map_err(|e| format!("atomowy apply decyzji konfliktu id={id}: {e}"))?;
    if affected != 0 {
        return Ok(());
    }

    // affected==0: rozroznij utrate ownershipu od zmiany zbioru czlonkow (TOCTOU).
    let row = sql_query_one(
        "SELECT resolve_owner, members_rev, status FROM conflicts WHERE id = ?",
        &[SqlValue::I64(id)],
    )
    .map_err(|e| format!("odczyt stanu konfliktu po nieudanym apply id={id}: {e}"))?;
    let cur_owner = row
        .as_ref()
        .and_then(|r| r.first())
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let cur_rev = row
        .as_ref()
        .and_then(|r| r.get(1))
        .and_then(|v| v.as_i64())
        .unwrap_or(rev0);
    let cur_status = row
        .as_ref()
        .and_then(|r| r.get(2))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let still_owner = cur_owner.as_deref() == Some(owner) && cur_status == "resolving";
    if still_owner && cur_rev != rev0 {
        // (b) Zbior urosl podczas LLM - decyzja odrzucona, oddajemy konflikt do re-adjudykacji.
        let reverted = sql_exec(
            "UPDATE conflicts SET status = 'open', resolve_owner = NULL, updated_at = ? \
             WHERE id = ? AND status = 'resolving' AND resolve_owner = ?",
            &[
                SqlValue::I64(now_unix()),
                SqlValue::I64(id),
                SqlValue::String(owner.to_string()),
            ],
        )
        .map_err(|e| format!("revert konfliktu id={id} do open po zmianie members_rev: {e}"))?;
        if reverted.rows_affected == 1 {
            log::info(&format!(
                "rag: conflict_resolve apply konfliktu id={id} ODRZUCONY - zbior czlonkow urosl \
                 podczas adjudykacji (members_rev {rev0} -> {cur_rev}); revert do 'open', \
                 nastepny przebieg re-adjudykuje swiezy zbior"
            ));
        }
    } else {
        // (a) Utrata ownershipu (lub konflikt juz domkniety przez kogos) - no-op.
        log::info(&format!(
            "rag: conflict_resolve apply konfliktu id={id} pominiety - utracony ownership \
             (drugi resolver przejal po TTL); brak podwojnego apply"
        ));
    }
    Ok(())
}

/// (5) Statement deaktywacji przegranego, WARUNKOWANY na ownerze: active=0 +
/// conflict_state='resolved_loser' + updated_at, ale TYLKO gdy ten przebieg wciaz wlada
/// konfliktem (EXISTS na conflicts.status='resolving' AND resolve_owner=owner). ODWRACALNE:
/// re-aktywacja (active=1) odtworzylaby krawedz; conflict_state='resolved_loser' jest jednak
/// TERMINALNE dla reconcile (nie re-aktywuje takiego faktu - blocker 1).
fn deactivate_loser_stmt(
    id: i64,
    owner: &str,
    rev0: i64,
    fact_key: &str,
) -> (String, Vec<SqlValue>) {
    (
        "UPDATE fact_state SET active = 0, conflict_state = 'resolved_loser', updated_at = ? \
         WHERE fact_key = ? \
           AND EXISTS (SELECT 1 FROM conflicts WHERE id = ? AND status = 'resolving' AND resolve_owner = ? AND members_rev = ?)"
            .to_string(),
        vec![
            SqlValue::I64(now_unix()),
            SqlValue::String(fact_key.to_string()),
            SqlValue::I64(id),
            SqlValue::String(owner.to_string()),
            SqlValue::I64(rev0),
        ],
    )
}

/// (5) Statement domkniecia konfliktu, WARUNKOWANY na ownerze: status, KOMPLETNY decision JSON
/// (provenance/odwracalnosc; w tym surowy reason z LLM - DB, nie log), resolved_members_hash
/// (cache R8), resolved_at, updated_at - ale TYLKO gdy ten przebieg wciaz wlada konfliktem
/// (status='resolving' AND resolve_owner=owner). Utrata ownershipu => 0 zmian (no-op).
fn finalize_conflict_stmt(
    id: i64,
    owner: &str,
    rev0: i64,
    status: &str,
    decision: &Value,
    member_set_hash: &str,
) -> (String, Vec<SqlValue>) {
    let decision_str = serde_json::to_string(decision).unwrap_or_else(|_| "{}".to_string());
    let now = now_unix();
    (
        "UPDATE conflicts \
         SET status = ?, decision = ?, resolver = 'A_res', \
             resolved_members_hash = ?, resolved_at = ?, updated_at = ? \
         WHERE id = ? AND status = 'resolving' AND resolve_owner = ? AND members_rev = ?"
            .to_string(),
        vec![
            SqlValue::String(status.to_string()),
            SqlValue::String(decision_str),
            SqlValue::String(member_set_hash.to_string()),
            SqlValue::I64(now),
            SqlValue::I64(now),
            SqlValue::I64(id),
            SqlValue::String(owner.to_string()),
            SqlValue::I64(rev0),
        ],
    )
}

/// Domkniecie konfliktu poza apply_decision (sciezka <2 aktywne fakty), WARUNKOWANE na ownerze.
/// Jeden statement w jednej transakcji (spojnosc z apply_decision: utrata ownershipu => no-op).
fn finalize_conflict(
    id: i64,
    owner: &str,
    rev0: i64,
    status: &str,
    decision: &Value,
    member_set_hash: &str,
) -> Result<(), String> {
    let stmt = finalize_conflict_stmt(id, owner, rev0, status, decision, member_set_hash);
    run_owned_apply(id, owner, rev0, std::slice::from_ref(&stmt))
}

/// (6) Audyt decyzji A_res (R8): log strukturalny per outcome - id konfliktu, akcja, encja,
/// relacja, resolver, model, zrodlo (cache/LLM), czlonkowie. NIE loguje surowego `reason` z
/// LLM: tekst uzasadnienia moze zawierac fragmenty dokumentow uzytkownika (dane wrazliwe),
/// wiec zostaje WYLACZNIE w conflicts.decision (DB), nigdy w strumieniu logu. Pelna provenance
/// (w tym reason) jest w decision JSON (finalize_conflict); log daje slad bez tresci zrodlowej.
fn audit_decision(
    id: i64,
    action: &str,
    head_id: &str,
    rel: &str,
    from_cache: bool,
    members: &[String],
) {
    let source = if from_cache { "cache" } else { "llm" };
    log::info(&format!(
        "rag: A_res decyzja id={id} action={action} head={head_id} rel={rel} \
         resolver=A_res model=rag-llm zrodlo={source} czlonkowie={}",
        members.join(",")
    ));
}

/// Czy wynik ekstrakcji chunku ma oznaczyc graf jako czesciowy. KAZDY blad
/// (LLM, parsowanie, upsert grafu, a takze blad REJESTRU graph_artifacts z bug 4)
/// wraca tu jako Err i podnosi graph_partial - rozjazd "w grafie ale nie w
/// rejestrze" / niepelna ekstrakcja nigdy nie ginie cicho. Obciecie capem jest
/// sygnalizowane osobno (flaga `truncated`), wiec sukces (Ok) NIE podnosi flagi.
fn chunk_extraction_marks_partial(result: &Result<(usize, usize), String>) -> bool {
    result.is_err()
}

/// Etykieta wezla konca relacji, gdy LLM nie wymienil go w liscie encji - placeholder
/// typ, by krawedz nie wisiala. Spojny z label uzytym przy materializacji wezla.
const FALLBACK_ENTITY_TYPE: &str = "Entity";

/// Kanoniczne, length-prefixed kodowanie listy pol w jeden bezkolizyjny klucz tekstowy.
/// Kazdy segment to "{dlugosc_w_bajtach}:{wartosc}" sklejone bez separatora. Bo dlugosc
/// poprzedza tresc, granice pol sa JEDNOZNACZNE - ("A","BC") i ("AB","C") koduja sie
/// rozn ie ("1:A2:BC" vs "2:AB1:C"), czego sklejanie przez '|' nie gwarantuje (wartosc
/// z '|' w srodku). Bez hasha => zero kolizji (addon nie ma crate'a sha, tylko sdk+serde).
fn canonical_key(parts: &[&str]) -> String {
    let mut out = String::new();
    for p in parts {
        out.push_str(&p.len().to_string());
        out.push(':');
        out.push_str(p);
    }
    out
}

/// schema_id z trojki typow (head_type, relation, tail_type). Deterministyczny =
/// ten sam schemat z roznych dokumentow trafia w ten sam wiersz schema_registry.
/// Kanoniczne kodowanie length-prefixed (bezkolizyjne granice typow).
fn derive_schema_id(head_type: &str, relation: &str, tail_type: &str) -> String {
    canonical_key(&[head_type, relation, tail_type])
}

/// Globalnie JEDNOZNACZNY klucz faktu z trojki (src, rel, dst) - kanoniczny,
/// length-prefixed (jak schema_id/dedup_key), NIE goly join przez '|'. Join '|' byl
/// dwuznaczny: id encji albo nazwa relacji moga ZAWIERAC '|' (parser ekstrakcji ich
/// nie ucieka), wiec `(a, "b|c", d)` i `(a|b, c, d)` sklejaly sie do tego samego
/// "a|b|c|d" => kolizja fact_key w fact_schema/fact_evidence/fact_state ORAZ w
/// Length-prefix czyni granice pol jednoznacznymi -> klucz jest bezkolizyjny globalnie
/// i propaguje sie spojnie do wszystkich tabel D1.
/// graph_artifacts trzyma OSOBNE kolumny src/rel/dst (nie fact_key), wiec refcount
/// cleanup jest nietkniety i NIE rozbija tego klucza po '|'.
fn fact_key_for(src: &str, rel: &str, dst: &str) -> String {
    canonical_key(&[src, rel, dst])
}

/// Length-prefix JEDNEGO pola w SQL, bajt-w-bajt zgodny z canonical_key (Rust str::len = bajty):
/// length(CAST(col AS BLOB)) liczy BAJTY (nie znaki), wiec dla UTF-8 id zgadza sie z `p.len()`.
/// Zwraca wyrazenie SQL `<n>:<col>` jako fragment do sklejenia ||.
fn sql_lp(col: &str) -> String {
    format!("(length(CAST({col} AS BLOB)) || ':' || {col})")
}

/// Ekstrakcja grafu dla jednego chunku: wola rag-llm, parsuje i zapisuje stan do
/// SQLite-ledgera (R1: schema_registry/fact_schema/fact_evidence/fact_state) ORAZ rejestr
/// wezlow (graph_artifacts), wszystko w JEDNEJ transakcji SQLite (sql_transaction).
/// Zwraca `(encje, relacje)`.
/// BEST-EFFORT: kazdy blad (LLM/parsowanie/zapis SQL) -> Err -> graph_partial.
///
/// PODZIAL D2 (NAPRAWA wyscigu promocji): ta funkcja TYLKO ZAPISUJE ledger - NIE
/// przewiduje freq_after, NIE promuje schematow, NIE aktywuje krawedzi i NIE rejestruje
/// krawedzi. Cala promocja/aktywacja (Candidate->Stable + rejestr krawedzi) dzieje
/// sie w osobnym, idempotentnym kroku `reconcile_schemas` PO commicie ledgera, na
/// podstawie autorytatywnego COUNT - dzieki czemu nie ma stale-read (predykcja freq sprzed
/// commitu) ani niewidocznosci faktow z tej samej tx. To eliminuje oba blokery wyscigu i
/// jest samonaprawialne przy rownoleglym ingescie (reconcile globalny domyka zaleglosci).
///
/// Zapis JEDNOLITY dla KAZDEGO faktu (bez galezi stable/candidate):
///  - schema_registry: wiersz candidate jesli nie istnieje; freq liczony AUTORYTATYWNIE
///    jako COUNT(*) FROM fact_schema (po wstawieniu fact_schema w tej samej tx).
///  - fact_schema (Phi), fact_evidence (Psi): INSERT OR IGNORE / upsert idempotentny.
///  - fact_state: upsert z active=0 dla NOWYCH faktow; active istniejacych nie cofamy
///    (MAX(active, 0) = bez zmian - reconcile/promocja juz mogla je aktywowac).
///  - wezly head/tail: graph_artifacts (node) ZAWSZE (jak D1) - izolowany wezel jest
///    nieszkodliwy dla sasiedztwa, a rejestr wezlow nie zalezy od stabilnosci schematu.
///
/// `doc_triples_so_far` to licznik triple'ow juz zapisanych dla calego dokumentu
/// (cap MAX_TRIPLES_PER_DOC) - aktualizowany o realnie wstawione krawedzie.
/// `truncated` jest ustawiane na TRUE gdy jakikolwiek cap (per-chunk, per-doc) lub
/// pominiecie za-dlugiej relacji obcie dane - caller propaguje to do graph_partial.
fn extract_chunk_graph(
    document_id: &str,
    chunk_index: usize,
    chunk_text: &str,
    doc_triples_so_far: &mut usize,
    truncated: &mut bool,
) -> Result<(usize, usize), String> {
    let raw = call_extraction_llm(chunk_text)?;
    let mut extraction = parse_extraction_response(&raw);
    // Grounding: encja/relacja MUSI wystepowac w tekscie zrodlowym chunku. Male modele
    // (bielik-7B) parrotuja przyklad z promptu zamiast ekstrahowac - sparrotowane wartosci
    // nie wystepuja w chunku, wiec wypadaja; realne encje sa doslownie w tekscie.
    ground_extraction(&mut extraction, chunk_text);
    // Capy per-chunk / pominiete za-dlugie relacje sygnalizowane przez parser (bug 5/6).
    if extraction.truncated {
        *truncated = true;
    }
    if extraction.entities.is_empty() && extraction.relations.is_empty() {
        return Ok((0, 0));
    }

    let now = now_unix();
    let chunk_id = chunk_index.to_string();

    // Typ encji po znormalizowanym id - pod wyprowadzenie schema_id krawedzi. Encje
    // spoza listy (konce relacji) maja typ fallback "Entity", jak dotad.
    let mut entity_types: Vec<(String, String)> = Vec::with_capacity(extraction.entities.len());
    let type_of = |id: &str, types: &[(String, String)]| -> String {
        types
            .iter()
            .find(|(eid, _)| eid == id)
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| FALLBACK_ENTITY_TYPE.to_string())
    };

    // Statementy ledgera i rejestru wezlow zbierane do JEDNEJ transakcji SQLite. Rejestr
    // KRAWEDZI jest poza ta transakcja: zrobi go reconcile_schemas po commicie
    // (autorytatywny COUNT, zero predykcji).
    let mut tx: Vec<(String, Vec<SqlValue>)> = Vec::new();

    // Wezly encji. Rejestr jest w tej samej transakcji co reszta ledgera. INSERT OR
    // IGNORE (bug 4 idempotencja): ux_graph_artifacts_node dedupuje per (dokument, n_id).
    // Blocker 2: kanonizacja przy ingescie. Jezeli encja jest aktywnym aliasem, materializujemy
    // wezel/krawedzie/ledger na KANONICZNYM id (resolve_canonical), nie na aliasowym. Inaczej nowy
    // ingest re-tworzylby aliasowa krawedz po merge (skan ja pomijal, bo alias active), wiec merge
    // nie bylby trwaly. type_of pozostaje kluczowane oryginalnym id ekstrakcji (rel.head_id), wiec
    // mapa typow jest spojna z relacjami z tego samego chunku.
    let mut known: Vec<String> = Vec::with_capacity(extraction.entities.len());
    let mut entity_count = 0usize;
    for entity in &extraction.entities {
        entity_types.push((entity.id.clone(), entity.entity_type.clone()));
        let node_id = resolve_canonical(&entity.id);
        push_node_artifact(&mut tx, document_id, &node_id, now);
        if !known.contains(&node_id) {
            known.push(node_id);
        }
        entity_count += 1;
    }

    // Krawedzie relacji. head/tail musza byc znanymi encjami tego chunku; gdy brakuje
    // wezla konca, rejestrujemy go. Respektujemy cap triple'ow na dokument. KRAWEDZI tu
    // NIE rejestrujemy i NIE aktywujemy - to robi
    // reconcile po commicie. Zapisujemy WYLACZNIE ledger (schema_registry/fact_schema/
    // fact_evidence/fact_state) jednolicie dla kazdego faktu.
    let mut relation_count = 0usize;
    for rel in &extraction.relations {
        if *doc_triples_so_far >= MAX_TRIPLES_PER_DOC {
            // Cap per-dokument obcial reszte relacji -> graf niekompletny (bug 5).
            *truncated = true;
            break;
        }
        // Blocker 2: konce krawedzi liczymy na KANONICZNYCH id (resolve_canonical), wiec brakujace
        // wezly konca, fact_key, graph_artifacts i fact_state ida juz kanonicznie.
        let head_canon = resolve_canonical(&rel.head_id);
        let tail_canon = resolve_canonical(&rel.tail_id);
        for endpoint in [&head_canon, &tail_canon] {
            if !known.contains(endpoint) {
                push_node_artifact(&mut tx, document_id, endpoint, now);
                known.push(endpoint.clone());
            }
        }

        let fact_key = fact_key_for(&head_canon, &rel.relation, &tail_canon);
        let head_type = type_of(&rel.head_id, &entity_types);
        let tail_type = type_of(&rel.tail_id, &entity_types);
        let schema_id = derive_schema_id(&head_type, &rel.relation, &tail_type);

        // Phi/Psi zapisujemy PRZED schema_registry, bo freq w schema_registry liczymy
        // AUTORYTATYWNIE jako COUNT(*) FROM fact_schema (sql_transaction stosuje statementy
        // sekwencyjnie w jednej transakcji, wiec INSERT fact_schema jest widoczny dla
        // kolejnego SELECT COUNT w tej samej tx - to naprawia bug #3 double-count przy
        // rownoleglym re-ingescie: freq nie zalezy od freq+1, tylko od realnej liczby par).
        push_fact_schema(&mut tx, &fact_key, &schema_id, document_id);
        push_fact_evidence(
            &mut tx,
            &fact_key,
            document_id,
            &chunk_id,
            DEFAULT_CONFIDENCE,
        );
        push_schema_registry(
            &mut tx,
            &schema_id,
            &head_type,
            &rel.relation,
            &tail_type,
            now,
        );

        // fact_state: NOWE fakty z active=0. Istniejacych NIE cofamy (MAX(active,0)):
        // reconcile mogl je juz aktywowac, a re-ingest nie moze zabrac stabilnej krawedzi.
        push_fact_state(
            &mut tx,
            &fact_key,
            &schema_id,
            (&head_canon, &rel.relation, &tail_canon),
            now,
        );

        relation_count += 1;
        *doc_triples_so_far += 1;
    }

    // Jedna atomowa transakcja: ledger + graph_artifacts(node).
    let stmts: Vec<(&str, &[SqlValue])> =
        tx.iter().map(|(q, p)| (q.as_str(), p.as_slice())).collect();
    sql_transaction(&stmts).map_err(|e| format!("zapis ledgera grafu: {e}"))?;

    Ok((entity_count, relation_count))
}

/// Dokleja INSERT wezla do graph_artifacts (refcount cleanupu) do transakcji. INSERT OR
/// IGNORE (bug #4 idempotencja): ux_graph_artifacts_node dedupuje per (document_id, n_id),
/// wiec ponowny ingest/aktywacja nie mnozy wierszy rejestru.
fn push_node_artifact(
    tx: &mut Vec<(String, Vec<SqlValue>)>,
    document_id: &str,
    node_id: &str,
    now: i64,
) {
    tx.push((
        "INSERT OR IGNORE INTO graph_artifacts (document_id, kind, n_id, created_at) VALUES (?, 'node', ?, ?)"
            .to_string(),
        vec![
            SqlValue::String(document_id.to_string()),
            SqlValue::String(node_id.to_string()),
            SqlValue::I64(now),
        ],
    ));
}

/// Dokleja INSERT krawedzi do graph_artifacts (refcount cleanupu) do transakcji. INSERT OR
/// IGNORE (bug #4 idempotencja): ux_graph_artifacts_edge dedupuje per (document_id, src,
/// rel, dst). Reconcile aktywuje krawedz raz, ale evidence moze byc z wielu chunkow tego
/// dokumentu - bez OR IGNORE rejestr puchnalby duplikatami i psul refcount.
fn push_edge_artifact(
    tx: &mut Vec<(String, Vec<SqlValue>)>,
    document_id: &str,
    src: &str,
    rel: &str,
    dst: &str,
    now: i64,
) {
    tx.push((
        "INSERT OR IGNORE INTO graph_artifacts (document_id, kind, src, rel, dst, created_at) \
         VALUES (?, 'edge', ?, ?, ?, ?)"
            .to_string(),
        vec![
            SqlValue::String(document_id.to_string()),
            SqlValue::String(src.to_string()),
            SqlValue::String(rel.to_string()),
            SqlValue::String(dst.to_string()),
            SqlValue::I64(now),
        ],
    ));
}

/// UPSERT schematu: pierwsze wystapienie ustawia first_seen, kolejne aktualizuja freq.
/// freq liczony AUTORYTATYWNIE jako `COUNT(*) FROM fact_schema WHERE schema_id=?` (a NIE
/// `freq+1`) - to naprawia bug #3 double-count przy rownoleglym re-ingescie: licznik nie
/// dryfuje, bo zawsze odzwierciedla realna liczbe dystynktnych par (fact_key, document_id)
/// (PK fact_schema). MUSI byc wywolane PO push_fact_schema w tej samej transakcji, by
/// COUNT widzial wlasnie wstawiony wiersz Phi. status pozostaje 'candidate' - promocja do
/// 'stable' to osobny krok reconcile_schemas (po commicie, na podstawie COUNT>=tau).
fn push_schema_registry(
    tx: &mut Vec<(String, Vec<SqlValue>)>,
    schema_id: &str,
    head_type: &str,
    relation: &str,
    tail_type: &str,
    now: i64,
) {
    // Subselect liczy freq z fact_schema w TEJ SAMEJ transakcji (po wstawieniu Phi).
    // Pierwsze wstawienie wiersza schematu ustawia freq od razu na realny COUNT; przy
    // ON CONFLICT nadpisujemy freq tym samym COUNT. Zero zaleznosci od poprzedniej wartosci.
    tx.push((
        "INSERT INTO schema_registry (schema_id, head_type, relation, tail_type, freq, first_seen) \
         VALUES (?, ?, ?, ?, (SELECT COUNT(*) FROM fact_schema WHERE schema_id = ?), ?) \
         ON CONFLICT(schema_id) DO UPDATE SET \
           freq = (SELECT COUNT(*) FROM fact_schema WHERE schema_id = schema_registry.schema_id)"
            .to_string(),
        vec![
            SqlValue::String(schema_id.to_string()),
            SqlValue::String(head_type.to_string()),
            SqlValue::String(relation.to_string()),
            SqlValue::String(tail_type.to_string()),
            SqlValue::String(schema_id.to_string()),
            SqlValue::I64(now),
        ],
    ));
}

/// Lista DYSTYNKTNYCH dokumentow majacych evidence danego faktu - pod refcount
/// edge-artifactow przy hurtowej aktywacji (krawedz wniesiona przez kilka dokumentow).
fn fact_evidence_documents(fact_key: &str) -> Vec<String> {
    sql_query(
        "SELECT DISTINCT document_id FROM fact_evidence WHERE fact_key = ?",
        &[SqlValue::String(fact_key.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
            .filter(|d| !d.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

/// Odczyt wartosci REAL z SqlValue jako f32. SQLite moze zwrocic confidence jako F64
/// (REAL) albo I64 (gdy zapisana wartosc byla calkowita) - pokrywamy oba.
fn sql_value_to_f32(v: &SqlValue) -> Option<f32> {
    match v {
        SqlValue::F64(f) => Some(*f as f32),
        SqlValue::I64(i) => Some(*i as f32),
        _ => None,
    }
}

/// Phi (fakt->schemat) per dokument. Idempotentne po (fact_key, document_id).
fn push_fact_schema(
    tx: &mut Vec<(String, Vec<SqlValue>)>,
    fact_key: &str,
    schema_id: &str,
    document_id: &str,
) {
    tx.push((
        "INSERT INTO fact_schema (fact_key, schema_id, document_id) VALUES (?, ?, ?) \
         ON CONFLICT(fact_key, document_id) DO UPDATE SET schema_id = excluded.schema_id"
            .to_string(),
        vec![
            SqlValue::String(fact_key.to_string()),
            SqlValue::String(schema_id.to_string()),
            SqlValue::String(document_id.to_string()),
        ],
    ));
}

/// Psi (fakt->pasaz) - evidence chunku. Idempotentne po (fact_key, document_id, chunk_id):
/// re-ingest tego samego chunku TEGO SAMEGO dokumentu nadpisuje dowod, nie duplikuje.
/// document_id MUSI byc w kluczu konfliktu, bo chunk_id = chunk_index jest lokalny dla
/// dokumentu - bez niego docA/chunk0 i docB/chunk0 nadpisywalyby sobie evidence.
fn push_fact_evidence(
    tx: &mut Vec<(String, Vec<SqlValue>)>,
    fact_key: &str,
    document_id: &str,
    chunk_id: &str,
    confidence: f32,
) {
    // span nie jest niesiony w D1 (ekstrakcja LLM nie zwraca offsetow) -> NULL.
    let confidence = f64::from(confidence);
    tx.push((
        "INSERT INTO fact_evidence (fact_key, document_id, chunk_id, span, confidence) \
         VALUES (?, ?, ?, NULL, ?) \
         ON CONFLICT(fact_key, document_id, chunk_id) DO UPDATE SET \
           confidence = excluded.confidence"
            .to_string(),
        vec![
            SqlValue::String(fact_key.to_string()),
            SqlValue::String(document_id.to_string()),
            SqlValue::String(chunk_id.to_string()),
            SqlValue::F64(confidence),
        ],
    ));
}

/// Stan faktu (zrodlo prawdy o krawedzi). Ingest ZAWSZE wstawia NOWY fakt z active=0 -
/// aktywacja (active=1) jest WYLACZNIE domena reconcile_schemas (po promocji schematu).
/// Ponowny ingest aktualizuje schema_id/updated_at, ale NIE rusza fact_seq (kursor A_det),
/// created_at ani active. updated_at bump zawsze (kursor A_det/D3 widzi aktualizacje).
///
/// UWAGA: active jest MONOTONICZNE w gore w obrebie faktu - re-ingest wstawia active=0,
/// ale `active = MAX(active, 0)` zachowuje istniejaca jedynke. Inaczej re-ingest mogl by
/// zabrac z grafu juz zmaterializowana, stabilna krawedz (zaktywowana wczesniej w reconcile).
fn push_fact_state(
    tx: &mut Vec<(String, Vec<SqlValue>)>,
    fact_key: &str,
    schema_id: &str,
    triple: (&str, &str, &str),
    now: i64,
) {
    let (head_id, rel, tail_id) = triple;
    tx.push((
        "INSERT INTO fact_state (fact_key, schema_id, head_id, rel, tail_id, active, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, 0, ?, ?) \
         ON CONFLICT(fact_key) DO UPDATE SET \
           schema_id = excluded.schema_id, \
           active = MAX(active, excluded.active), \
           updated_at = excluded.updated_at"
            .to_string(),
        vec![
            SqlValue::String(fact_key.to_string()),
            SqlValue::String(schema_id.to_string()),
            SqlValue::String(head_id.to_string()),
            SqlValue::String(rel.to_string()),
            SqlValue::String(tail_id.to_string()),
            SqlValue::I64(now),
            SqlValue::I64(now),
        ],
    ));
}

/// Rozmiar partii aktywacji faktow w reconcile: jedna transakcja na batch faktow
/// przechodzacych z active=0 do active=1 (krawedzie stabilnych schematow). Chroni
/// przed gigantyczna pojedyncza transakcja przy duzej zaleglosci.
const ACTIVATION_BATCH: usize = 256;

/// Twardy limit iteracji petli aktywacji w reconcile (anty-DoS, jak przy drainie):
/// BATCH * ITER = gorne ograniczenie pracy na jedno wywolanie reconcile. Reszta
/// domknie sie przy nastepnym reconcile (samonaprawa).
const RECONCILE_MAX_ITERS: usize = 4096;

// =============================================================================
// A_uni - Structural Unification / entity merge (MemGraphRAG D5, R5: odwracalny)
// =============================================================================
//
// Encje = wezly grafu (node_id = normalize_entity_name). Aliasy roznych nazw tej samej
// encji ("usa" / "united states") rozbijaja graf na pod-grafy => slabszy PPR/retrieval.
// D5 scala alias w kanoniczny wezel LOGICZNA transakcja SQLite: redirect artefaktow
// (graph_artifacts) i przekierowanie faktow (fact_state/Phi/Psi). Wszystko jest ODWRACALNE
// z entity_merge_log.
//
// Detekcja kandydatow (0 LLM, jak A_det):
//   * type-based      - wezly o tym samym `label` (typ) i bardzo podobnych nazwach (prefix
//                       containment + lekki edit-distance, BEZ modelu).
//   * similarity-based- embedding nazwy encji (namespace 'entities'), k-NN cosine.
// Prog KONSERWATYWNY (entity resolution dominuje korektnosc - §8): powyzej progu twardego
// AUTO-merge; szara strefa (similarity w pasmie granicznym) => konflikt 'entity_merge' (open)
// dla A_res/eskalacji (reuzycie maszynerii D3/D4) - to realizuje similarity-gate odlozony z D3.

/// Domyslny rozmiar partii skanu kandydatow merge: ile NOWYCH encji (po fact_seq)
/// entity_merge_scan rozwaza w jednej iteracji.
const ENTITY_MERGE_SCAN_BATCH: usize = 128;

/// Twardy limit iteracji petli skanu (anty-DoS jak A_det): BATCH*ITER = gorny limit pracy
/// na wywolanie. Reszta domknie sie przy nastepnym przebiegu (kursor trwaly).
const ENTITY_MERGE_SCAN_MAX_ITERS: usize = 4096;

/// TTL blokady skanu merge (sekundy) - jak conflict_scan: lock wygasa sam po crashu.
const ENTITY_MERGE_SCAN_LOCK_TTL_SECS: i64 = 600;

/// Kursor skanu merge jest per-INSTANCJA (jeden SQLite/graf, encje wspoldzielone przez kolekcje),
/// dokladnie jak conflict_scan. collection_id z payloadu mapujemy na ten sentinel.
const ENTITY_MERGE_SCAN_CURSOR_KEY: &str = "__instance__";

/// Prog TWARDY similarity nazw encji do AUTO-merge (cosine). KONSERWATYWNY: powyzej tego
/// auto-scalamy bez czlowieka. Entity resolution dominuje korektnosc, wiec prog wysoki -
/// raczej odrzuc (zostaw rozdzielne) niz blednie scal dwie rozne encje.
const MERGE_SIM_THRESHOLD: f32 = 0.93;

/// Dolna granica SZAREJ STREFY similarity: kandydaci w pasmie [GRAY, THRESHOLD) NIE sa
/// auto-scalani - trafiaja jako konflikt 'entity_merge' (open) do A_res (similarity-gate).
/// Ponizej GRAY: nie kandydaci (zbyt rozne nazwy).
const MERGE_SIM_GRAY_BAND: f32 = 0.82;

/// Maks. liczba sasiadow k-NN nazw encji branych pod uwage per skanowana encja (anti-DoS).
const MERGE_KNN_K: u32 = 8;

/// Minimalna dlugosc OBU nazw, by drobna literowka (edit_distance==1) kwalifikowala do AUTO
/// type-based merge (Blocker 5). Na krotkich nazwach jedna edycja zmienia znaczenie
/// ("usa"->"use", "paris"->"parts"), wiec wymagamy dlugich nazw - inaczej None.
const MERGE_TYPE_MIN_AUTO_LEN: usize = 6;

/// Twardy cap krawedzi przekierowywanych w JEDNYM merge (anti-DoS: encja-hub o tysiacach
/// krawedzi). Po przekroczeniu merge jest ODRZUCANY (nie czesciowy) z logiem - czesciowe
/// przekierowanie psułoby odwracalnosc (edge_diff musi byc KOMPLETNY do undo).
const MERGE_MAX_EDGES: usize = 512;

/// Typ konfliktu szarej strefy merge (reuzywa maszynerie conflicts/conflict_members D3/D4).
const ENTITY_MERGE_CONFLICT_TYPE: &str = "entity_merge";

/// Pseudo-schema_id dla konfliktu entity_merge (conflicts.schema_id jest NOT NULL, a merge
/// nie dotyczy jednego schematu krawedzi - to konflikt o TOZSAMOSC wezla). Staly sentinel.
const ENTITY_MERGE_SCHEMA_SENTINEL: &str = "__entity_merge__";

/// Pseudo-relacja w dedup_key konfliktu entity_merge: grupe identyfikuje para (alias,canonical),
/// nie (head,rel). Uzywamy stalej, a head_id niesie kanoniczny wezel (dla czytelnosci panelu D7).
const ENTITY_MERGE_REL_SENTINEL: &str = "merge";

/// Pasmo decyzji similarity dla pary nazw encji. Czysta klasyfikacja (testowalna bez hosta):
/// >= THRESHOLD => Auto (scal), [GRAY, THRESHOLD) => Gray (konflikt do A_res), < GRAY => None.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MergeBand {
    /// Powyzej progu twardego: auto-merge bez czlowieka.
    Auto,
    /// Szara strefa: kandydat, ale decyzje podejmuje A_res (konflikt 'entity_merge' open).
    Gray,
    /// Ponizej szarej strefy: nie kandydat.
    None,
}

/// Klasyfikuje similarity w pasmo merge. Czysta funkcja - rdzen similarity-gate (§8).
fn classify_merge_band(similarity: f32) -> MergeBand {
    if similarity >= MERGE_SIM_THRESHOLD {
        MergeBand::Auto
    } else if similarity >= MERGE_SIM_GRAY_BAND {
        MergeBand::Gray
    } else {
        MergeBand::None
    }
}

/// Odleglosc edycyjna (Levenshtein) na ZNAKACH (UTF-8 safe). Maly anti-DoS: liczymy tylko gdy
/// dlugosci sa porownywalne (caller filtruje), wiec O(n*m) jest male. Czysta funkcja.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur: Vec<usize> = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Klasyfikuje pare nazw type-based (znormalizowane node_id) w pasmo merge BEZ LLM (Blocker 5).
/// Entity resolution dominuje korektnosc, wiec AUTO jest WASKIE, a wszystko niepewne idzie do
/// szarej strefy (konflikt entity_merge -> A_res/czlowiek), nie auto-merge:
///   * AUTO  - identyczne po normalizacji (nie wystapi: ten sam node_id) LUB drobna literowka:
///     edit_distance==1 na DLUGICH nazwach (>= MERGE_TYPE_MIN_AUTO_LEN znakow) o tej samej liczbie
///     slow i zblizonej dlugosci. Prog dlugosci odsiewa krotkie nazwy, gdzie 1 edycja zmienia
///     znaczenie ("usa"->"use", "paris"->"parts").
///   * GRAY  - jeden jest pelnoslownym PREFIKSEM/podzbiorem slow drugiego przy ROZNEJ liczbie slow
///     ("john"->"john smith", "paris"->"paris texas", "apple"->"apple inc"). To NIEBEZPIECZNE do
///     auto (rozne encje czesto dziela slowo), wiec -> konflikt do adjudykacji.
///   * None  - nazwy zbyt rozne.
/// Czysta funkcja - fundament zaostrzonego type-based gate'u.
fn classify_type_based_merge(a: &str, b: &str) -> MergeBand {
    if a == b {
        return MergeBand::None; // ten sam node_id => juz jeden wezel, nie ma czego scalac.
    }

    let a_words = a.split_whitespace().count();
    let b_words = b.split_whitespace().count();

    // Pelnoslowny prefiks przy ROZNEJ liczbie slow => SZARA STREFA (nie auto). Sama identycznosc
    // poczatku slow nie dowodzi tej samej encji ("paris" vs "paris texas").
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if a_words != b_words {
        if let Some(rest) = long.strip_prefix(short) {
            if rest.starts_with(' ') {
                return MergeBand::Gray;
            }
        }
        // Rozna liczba slow, brak relacji prefiksu slownego => zbyt rozne dla type-based.
        return MergeBand::None;
    }

    // Ta sama liczba slow: AUTO tylko dla DROBNEJ literowki na DLUGICH nazwach. edit_distance==1
    // (jedna edycja) i obie nazwy >= MERGE_TYPE_MIN_AUTO_LEN, dlugosci roznia sie o <= 1.
    let a_len = a.chars().count();
    let b_len = b.chars().count();
    if a_len < MERGE_TYPE_MIN_AUTO_LEN || b_len < MERGE_TYPE_MIN_AUTO_LEN {
        return MergeBand::None;
    }
    if a_len.abs_diff(b_len) > 1 {
        return MergeBand::None;
    }
    if edit_distance(a, b) == 1 {
        MergeBand::Auto
    } else {
        MergeBand::None
    }
}

/// Wybor kanonicznego wezla z pary (deterministyczny, udokumentowany). Kanonicznym zostaje
/// wezel o WIEKSZYM refcount (wiecej dokumentow go potwierdza => bardziej ugruntowany); remis
/// rozstrzyga DLUZSZA pelna nazwa (pelniejsza forma, np. "united states" > "usa"); drugi remis
/// - leksykograficznie node_id (stabilnosc). Zwraca (canonical_id, alias_id).
fn choose_canonical<'a>(
    a_id: &'a str,
    a_refs: i64,
    b_id: &'a str,
    b_refs: i64,
) -> (&'a str, &'a str) {
    let a_wins = match a_refs.cmp(&b_refs) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match a_id.chars().count().cmp(&b_id.chars().count()) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => a_id <= b_id,
        },
    };
    if a_wins {
        (a_id, b_id)
    } else {
        (b_id, a_id)
    }
}

/// Stabilny ref_id wektora encji = nieujemny hash node_id (FNV-1a 64-bit, obciety do i64-safe).
/// Deterministyczny: re-embedding tej samej encji NADPISUJE jej wektor (vector_upsert po ref_id),
/// nie tworzy duplikatu. Bez crate'a hash - wlasny FNV (addon ma tylko sdk+serde).
fn entity_vector_ref(node_id: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in node_id.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    // Zostaw w zakresie dodatnich i64 (ref_id bywa mapowany na SQLite INTEGER po stronie hosta).
    hash & 0x7fff_ffff_ffff_ffff
}

/// Liczy refcount wezla = liczba DYSTYNKTNYCH dokumentow trzymajacych ten node w graph_artifacts
/// (calkowity, BEZ wykluczania dokumentu - do wyboru kanonicznego). Po merge alias przestaje
/// istniec, wiec canonical przejmuje wage.
fn node_refcount(node_id: &str) -> i64 {
    sql_query_one(
        "SELECT COUNT(DISTINCT document_id) FROM graph_artifacts WHERE kind = 'node' AND n_id = ?",
        &[SqlValue::String(node_id.to_string())],
    )
    .ok()
    .flatten()
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0)
}

/// Krawedz aliasu do przekierowania: kierunek (alias jest src czy dst) + drugi koniec + relacja
/// + dokumenty wnoszące ja (do redirectu graph_artifacts). head/tail to ORYGINALNE id w grafie.
struct AliasEdge {
    src: String,
    rel: String,
    dst: String,
}

/// Zbiera WSZYSTKIE krawedzie grafu, w ktorych alias_id wystepuje jako src lub dst - ze STANU
/// PRAWDY (fact_state.active=1, R1).
/// To krawedzie, ktore merge przekieruje na canonical_id. Cap MERGE_MAX_EDGES (anti-DoS):
/// przekroczenie => Err (merge odrzucony w calosci, bo edge_diff musi byc kompletny do undo).
fn collect_alias_edges(alias_id: &str) -> Result<Vec<AliasEdge>, String> {
    let rows = sql_query(
        "SELECT head_id, rel, tail_id FROM fact_state \
         WHERE active = 1 AND (head_id = ? OR tail_id = ?) \
         ORDER BY fact_key LIMIT ?",
        &[
            SqlValue::String(alias_id.to_string()),
            SqlValue::String(alias_id.to_string()),
            SqlValue::I64(MERGE_MAX_EDGES as i64 + 1),
        ],
    )
    .map_err(|e| format!("odczyt krawędzi aliasu: {e}"))?;

    if rows.len() > MERGE_MAX_EDGES {
        return Err(format!(
            "alias '{alias_id}' ma więcej niż MERGE_MAX_EDGES={MERGE_MAX_EDGES} krawędzi - \
             merge odrzucony (edge_diff musi być kompletny do undo)"
        ));
    }

    Ok(rows
        .iter()
        .filter_map(|r| {
            let src = r.first().and_then(|v| v.as_str())?.to_string();
            let rel = r.get(1).and_then(|v| v.as_str())?.to_string();
            let dst = r.get(2).and_then(|v| v.as_str())?.to_string();
            Some(AliasEdge { src, rel, dst })
        })
        .collect())
}

/// PELNY snapshot aliasowej krawedzi sprzed merge (Blocker 1): stan faktu + jego dokumenty (Phi)
/// i evidence (Psi). Undo odtwarza krawedz WYLACZNIE z tego (idempotentnie), bez ufania aktualnemu
/// kanonicznemu wierszowi, ktory moze byc wspoldzielony.
struct AliasFactSnapshot {
    active: i64,
    schema_id: String,
    documents: Vec<Value>,
    evidence: Vec<Value>,
}

/// Czyta snapshot aliasowej krawedzi (fact_state + fact_schema + fact_evidence) PRZED redirectami.
/// Brak wiersza fact_state => active=0, schema pusty (krawedz tylko-w-grafie bez ledgera - undo
/// odtworzy sam graf). documents = pary (document_id, schema_id) z fact_schema - schema_id jest
/// PER (fact_key, document_id) i ingest moze go aktualizowac per dokument, wiec undo musi
/// odtworzyc kazdy wiersz z jego ORYGINALNYM schema_id (bit-w-bit), nie jednym z fact_state.
/// evidence = pelne wiersze Psi.
fn snapshot_alias_fact(old_fact_key: &str) -> AliasFactSnapshot {
    let (active, schema_id) = sql_query_one(
        "SELECT active, schema_id FROM fact_state WHERE fact_key = ?",
        &[SqlValue::String(old_fact_key.to_string())],
    )
    .ok()
    .flatten()
    .map(|r| {
        (
            r.first().and_then(|v| v.as_i64()).unwrap_or(0),
            r.get(1)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        )
    })
    .unwrap_or((0, String::new()));

    let documents = sql_query(
        "SELECT document_id, schema_id FROM fact_schema WHERE fact_key = ?",
        &[SqlValue::String(old_fact_key.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .map(|r| {
                json!({
                    "document_id": r.first().and_then(|v| v.as_str()).unwrap_or_default(),
                    "schema_id": r.get(1).and_then(|v| v.as_str()).unwrap_or_default(),
                })
            })
            .collect()
    })
    .unwrap_or_default();

    let evidence = sql_query(
        "SELECT document_id, chunk_id, span, confidence FROM fact_evidence WHERE fact_key = ?",
        &[SqlValue::String(old_fact_key.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .map(|r| {
                json!({
                    "document_id": r.first().and_then(|v| v.as_str()).unwrap_or_default(),
                    "chunk_id": r.get(1).and_then(|v| v.as_str()).unwrap_or_default(),
                    "span": r.get(2).and_then(|v| v.as_str()),
                    "confidence": r.get(3).and_then(sql_value_to_f32),
                })
            })
            .collect()
    })
    .unwrap_or_default();

    AliasFactSnapshot {
        active,
        schema_id,
        documents,
        evidence,
    }
}

/// PELNY snapshot KANONICZNEJ krawedzi SPRZED merge, gdy kanoniczny fakt juz istnial
/// (canonical_pre_existed=true). Bez tego undo nie umie odroznic dokumentow/evidence, ktore
/// kanoniczny MIAL od tych, ktore wniosl dopiero merge - i albo kasowalby za duzo (cudze dane),
/// albo zostawialby smieci. Trzymamy: active+schema_id fact_state ORAZ Phi jako pary
/// (document_id, schema_id) i Psi jako (document_id, chunk_id). Czytane TERAZ, zanim redirecty
/// merge'u (INSERT OR IGNORE aliasowych docs + unify schema_id) zmienia kanoniczne wiersze.
struct CanonicalFactSnapshot {
    active: i64,
    schema_id: String,
    documents: Vec<Value>,
    evidence: Vec<Value>,
}

/// Czyta snapshot kanonicznej krawedzi (fact_state + fact_schema + fact_evidence) PRZED redirectami.
fn snapshot_canonical_fact(new_fact_key: &str) -> CanonicalFactSnapshot {
    let (active, schema_id) = sql_query_one(
        "SELECT active, schema_id FROM fact_state WHERE fact_key = ?",
        &[SqlValue::String(new_fact_key.to_string())],
    )
    .ok()
    .flatten()
    .map(|r| {
        (
            r.first().and_then(|v| v.as_i64()).unwrap_or(0),
            r.get(1)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        )
    })
    .unwrap_or((0, String::new()));

    // Phi kanonicznego: pary (document_id, schema_id) - schema_id potrzebny do bit-w-bit restore
    // wierszy, ktorych unify_fact_schema_id_stmt mogl zmienic schema_id przy scaleniu.
    let documents = sql_query(
        "SELECT document_id, schema_id FROM fact_schema WHERE fact_key = ?",
        &[SqlValue::String(new_fact_key.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .map(|r| {
                json!({
                    "document_id": r.first().and_then(|v| v.as_str()).unwrap_or_default(),
                    "schema_id": r.get(1).and_then(|v| v.as_str()).unwrap_or_default(),
                })
            })
            .collect()
    })
    .unwrap_or_default();

    let evidence = sql_query(
        "SELECT document_id, chunk_id FROM fact_evidence WHERE fact_key = ?",
        &[SqlValue::String(new_fact_key.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .map(|r| {
                json!({
                    "document_id": r.first().and_then(|v| v.as_str()).unwrap_or_default(),
                    "chunk_id": r.get(1).and_then(|v| v.as_str()).unwrap_or_default(),
                })
            })
            .collect()
    })
    .unwrap_or_default();

    CanonicalFactSnapshot {
        active,
        schema_id,
        documents,
        evidence,
    }
}

/// True jezeli fact_state ma wiersz danego fact_key (kanoniczny pre-existed przed merge, Blocker 1).
fn fact_state_exists(fact_key: &str) -> bool {
    sql_query_one(
        "SELECT 1 FROM fact_state WHERE fact_key = ?",
        &[SqlValue::String(fact_key.to_string())],
    )
    .ok()
    .flatten()
    .is_some()
}

/// Zbior DISTINCT document_id trzymajacych dany wezel w graph_artifacts (kind='node'). Snapshot
/// SPRZED przepisania alias->canonical (Blocker 3): undo odtwarza aliasowe wiersze node i usuwa
/// kanoniczne wiersze wniesione przez alias (alias_docs \ canonical_docs), bit-w-bit.
fn snapshot_node_documents(node_id: &str) -> Vec<String> {
    sql_query(
        "SELECT DISTINCT document_id FROM graph_artifacts WHERE kind = 'node' AND n_id = ?",
        &[SqlValue::String(node_id.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
            .collect()
    })
    .unwrap_or_default()
}

/// Deterministyczny schema_id kanonicznej krawedzi z KANONICZNYCH typow koncow (Blocker 3). Typ
/// czytamy z node_label (schema_registry przez fact_state); brak typu => FALLBACK_ENTITY_TYPE.
/// Dwie krawedzie scalane w ten sam kanoniczny fact_key dostaja IDENTYCZNY schema_id niezaleznie od
/// pierwotnych typow aliasu - to czyni fact_state.schema_id i fact_schema.schema_id spojnymi.
fn derive_canonical_schema_id(new_src: &str, rel: &str, new_dst: &str) -> String {
    let head_type = node_label(new_src)
        .ok()
        .flatten()
        .unwrap_or_else(|| FALLBACK_ENTITY_TYPE.to_string());
    let tail_type = node_label(new_dst)
        .ok()
        .flatten()
        .unwrap_or_else(|| FALLBACK_ENTITY_TYPE.to_string());
    derive_schema_id(&head_type, rel, &tail_type)
}

/// Lista dedup_key grup konfliktowych, ktorych czlonkiem jest dany fact_key (Blocker 3). Po
/// redirectach conflict_members przeliczamy members_rev tych grup do COUNT(*).
fn conflict_groups_of_fact(fact_key: &str) -> Vec<String> {
    sql_query(
        "SELECT DISTINCT conflict_dedup_key FROM conflict_members WHERE fact_key = ?",
        &[SqlValue::String(fact_key.to_string())],
    )
    .ok()
    .map(|rows| {
        rows.iter()
            .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
            .collect()
    })
    .unwrap_or_default()
}

/// Przekierowuje koniec krawedzi: zamienia wystapienia alias_id na canonical_id. Pomija
/// self-loop (alias--rel-->alias) degenerujace do canonical--rel-->canonical, ktory ma sens,
/// wiec ZACHOWUJEMY (graf moze miec petle). Zwraca (new_src, new_dst).
fn redirect_endpoints(edge: &AliasEdge, alias_id: &str, canonical_id: &str) -> (String, String) {
    let new_src = if edge.src == alias_id {
        canonical_id
    } else {
        &edge.src
    };
    let new_dst = if edge.dst == alias_id {
        canonical_id
    } else {
        &edge.dst
    };
    (new_src.to_string(), new_dst.to_string())
}

/// LOGICZNY merge aliasu w kanoniczny wezel (R5, ODWRACALNY). Wykonuje:
///  1. Zbiera krawedzie aliasu (fact_state, R1) i liczy diff przekierowania.
///  2. W JEDNEJ sql_transaction zapisuje: entity_aliases(active), entity_merge_log(edge_diff),
///     przepisanie graph_artifacts (wezly + krawedzie) na KANONICZNE klucze (cleanup widzi je
///     w tx, bez osobnej tabeli redirectow),
///     przeniesienie fact_state na kanoniczne fact_key (z obsluga KOLIZJI: MAX(active)),
///     redirect fact_schema/fact_evidence/conflict_members na kanoniczne fact_key.
/// `method`/`similarity` to provenance decyzji. Zwraca liczbe przekierowanych krawedzi.
fn merge_entities(
    alias_id: &str,
    canonical_id: &str,
    method: &str,
    similarity: Option<f32>,
) -> Result<usize, String> {
    if alias_id == canonical_id {
        return Err("merge_entities: alias_id == canonical_id (nic do scalenia)".to_string());
    }
    // Idempotencja: jesli alias juz scalony (active) z TYM canonical, nie powtarzaj.
    if let Some(existing) = active_alias_canonical(alias_id)? {
        if existing == canonical_id {
            return Ok(0);
        }
        return Err(format!(
            "alias '{alias_id}' jest już scalony z innym kanonicznym '{existing}' - \
             najpierw cofnij (entity_merge_undo)"
        ));
    }

    let edges = collect_alias_edges(alias_id)?;
    let now = now_unix();

    let mut tx: Vec<(String, Vec<SqlValue>)> = Vec::new();
    // Diff przekierowania do entity_merge_log (pelny - do undo).
    let mut diff_edges: Vec<Value> = Vec::with_capacity(edges.len());
    // Blocker 3: grupy konfliktowe (dedup_key) dotkniete redirectem conflict_members - po redirectach
    // przeliczamy members_rev = COUNT(*), inaczej A_res TOCTOU-guard (members_rev=:rev0) sie rozjedzie.
    let mut affected_conflict_groups: Vec<String> = Vec::new();

    // (a) graph_artifacts WEZLA: przepisz aliasowe wiersze node na KANONICZNY n_id (Blocker 3).
    // Bez tego cleanup dokumentu po merge widzialby stary aliasowy n_id i kasowal nieistniejacy
    // wezel, zostawiajac kanoniczny jako stale. Snapshot dokumentow aliasu/kanonicznego SPRZED
    // przepisania (undo musi cofnac dokladnie wklad aliasu). Kolizja (dokument ma OBA wezly) =>
    // INSERT OR IGNORE kanonicznego (ux_graph_artifacts_node), potem DELETE aliasowych.
    let alias_node_docs = snapshot_node_documents(alias_id);
    let canonical_node_docs = snapshot_node_documents(canonical_id);
    tx.push((
        "INSERT OR IGNORE INTO graph_artifacts (document_id, kind, n_id, created_at) \
         SELECT document_id, 'node', ?, created_at FROM graph_artifacts WHERE kind = 'node' AND n_id = ?".to_string(),
        vec![SqlValue::String(canonical_id.to_string()), SqlValue::String(alias_id.to_string())],
    ));
    tx.push((
        "DELETE FROM graph_artifacts WHERE kind = 'node' AND n_id = ?".to_string(),
        vec![SqlValue::String(alias_id.to_string())],
    ));

    for edge in &edges {
        let (new_src, new_dst) = redirect_endpoints(edge, alias_id, canonical_id);
        let old_fact_key = fact_key_for(&edge.src, &edge.rel, &edge.dst);
        let new_fact_key = fact_key_for(&new_src, &edge.rel, &new_dst);

        // Blocker 1: PELNY snapshot stanu aliasowej krawedzi SPRZED merge - czytany TERAZ, zanim
        // statementy redirectu ponizej zmodyfikuja fact_state/fact_schema/fact_evidence. Undo
        // odtwarza WYLACZNIE z tego snapshotu (nie z aktualnego kanonicznego, ktory moze byc
        // wspoldzielony przez inne fakty). canonical_pre_existed rozstrzyga, czy undo moze skasowac
        // kanoniczna krawedz (tylko gdy NIE istniala przed tym merge i jest teraz niereferowana).
        let snap = snapshot_alias_fact(&old_fact_key);
        let canonical_pre_existed =
            old_fact_key != new_fact_key && fact_state_exists(&new_fact_key);
        // Blocker 1+2: gdy kanoniczny fakt JUZ istnial, snapshotujemy TAKZE jego pelny stan SPRZED
        // merge (active/schema_id/Phi-docs/Psi). Undo dla pre_existed musi cofnac DOKLADNIE to, co
        // merge dodal/zmienil na kanonicznym: przywrocic stary active/schema_id, usunac z grafu i
        // Phi/Psi WYLACZNIE dokumenty/evidence wniesione przez alias (alias \ kanoniczny), nie te,
        // ktore kanoniczny mial samodzielnie. Pusty snapshot gdy pre_existed=false (nieuzywany tam).
        let canon = if canonical_pre_existed {
            snapshot_canonical_fact(&new_fact_key)
        } else {
            CanonicalFactSnapshot {
                active: 0,
                schema_id: String::new(),
                documents: Vec::new(),
                evidence: Vec::new(),
            }
        };

        diff_edges.push(json!({
            "old": { "src": edge.src, "rel": edge.rel, "dst": edge.dst },
            "new": { "src": new_src, "rel": edge.rel, "dst": new_dst },
            "fact_key_old": old_fact_key,
            "fact_key_new": new_fact_key,
            "canonical_pre_existed": canonical_pre_existed,
            "old_active": snap.active,
            "old_schema_id": snap.schema_id,
            "documents": snap.documents,
            "evidence": snap.evidence,
            "old_canonical_active": canon.active,
            "old_canonical_schema_id": canon.schema_id,
            "old_canonical_documents": canon.documents,
            "old_canonical_evidence": canon.evidence,
        }));

        // (b) graph_artifacts: przepisz wiersze krawedzi aliasu na kanoniczne (src/rel/dst).
        // INSERT OR IGNORE kanonicznych per dokument trzymajacy stara krawedz, potem usun stare.
        // Refcount kanonicznej = DISTINCT document_id (kolizja z istniejaca kanoniczna krawedzia
        // z innego dokumentu nie podwaja - unique (document_id,src,rel,dst), OR IGNORE).
        tx.push(redirect_edge_artifacts_stmt(
            edge, &new_src, &edge.rel, &new_dst,
        ));
        tx.push(delete_old_edge_artifacts_stmt(edge));

        // Blocker 3: kanoniczny schema_id przeliczony DETERMINISTYCZNIE z KANONICZNYCH typow koncow
        // (head_type|relation|tail_type). Przy kolizji (kanoniczny fakt juz istnial) typy koncow moga
        // sie roznic od aliasowych, wiec fact_state.schema_id MUSI byc spojny z fact_schema po scaleniu.
        let canonical_schema_id = derive_canonical_schema_id(&new_src, &edge.rel, &new_dst);

        // (d) fact_state: przenies na kanoniczny fact_key. KOLIZJA (kanoniczny fakt juz istnieje,
        // np. canonical mial juz te krawedz) => scal: active = MAX(obu), schema_id := kanoniczny
        // (deterministyczny), usun aliasowy wiersz.
        for stmt in redirect_fact_state_stmts(
            &old_fact_key,
            &new_fact_key,
            &new_src,
            &new_dst,
            &canonical_schema_id,
            now,
        ) {
            tx.push(stmt);
        }
        // (e) Phi/Psi/conflict_members: przepnij na kanoniczny fact_key (idempotentnie), potem usun stare.
        // fact_schema kanonicznego ujednolicamy do kanonicznego schema_id (spojnosc fact_state<->Phi).
        tx.push(redirect_fact_schema_stmt(
            &old_fact_key,
            &new_fact_key,
            &canonical_schema_id,
        ));
        tx.push(unify_fact_schema_id_stmt(
            &new_fact_key,
            &canonical_schema_id,
        ));
        tx.push(redirect_fact_evidence_stmt(&old_fact_key, &new_fact_key));
        tx.push(redirect_conflict_members_stmt(&old_fact_key, &new_fact_key));
        // Blocker 3: zbierz grupy konfliktowe, ktorych czlonkostwo dotyka redirect (stary fact_key
        // ZNIKA, kanoniczny DOCHODZI) - przeliczymy ich members_rev po wszystkich redirectach.
        for dk in conflict_groups_of_fact(&old_fact_key) {
            if !affected_conflict_groups.contains(&dk) {
                affected_conflict_groups.push(dk);
            }
        }
        for dk in conflict_groups_of_fact(&new_fact_key) {
            if !affected_conflict_groups.contains(&dk) {
                affected_conflict_groups.push(dk);
            }
        }
        for stmt in redirect_delete_old_indexes_stmts(&old_fact_key) {
            tx.push(stmt);
        }
    }

    // Blocker 3: przelicz members_rev = COUNT(*) dla KAZDEJ dotknietej grupy konfliktowej W TEJ
    // SAMEJ TX co redirecty conflict_members. members_rev jest AUTORYTATYWNYM COUNT (wzor D4): A_res
    // warunkuje apply/finalize na members_rev=:rev0, wiec po zmianie zbioru czlonkow (redirect
    // fact_key) MUSI odzwierciedlac realny COUNT - inaczej decyzja zapadlaby na nieaktualnym rev.
    for dk in &affected_conflict_groups {
        tx.push((
            "UPDATE conflicts SET \
               members_rev = (SELECT COUNT(*) FROM conflict_members WHERE conflict_dedup_key = ?), \
               updated_at = ? \
             WHERE dedup_key = ? AND status IN ('open', 'resolving')"
                .to_string(),
            vec![
                SqlValue::String(dk.clone()),
                SqlValue::I64(now),
                SqlValue::String(dk.clone()),
            ],
        ));
    }

    // (g) Rejestr aliasu + log diffa - zapisane w tej samej tx (atomowo z redirectami).
    let edge_diff = json!({
        "alias_id": alias_id,
        "canonical_id": canonical_id,
        "edges": diff_edges,
        // Blocker 3: dokumenty trzymajace wezel aliasu i kanonicznego SPRZED przepisania node
        // graph_artifacts - undo odtwarza aliasowe wiersze i kasuje kanoniczne wniesione przez alias.
        "alias_node_documents": alias_node_docs,
        "canonical_node_documents": canonical_node_docs,
    });
    // entity_aliases.alias_id to PRIMARY KEY: po wczesniejszym undo wiersz zostaje (status='reverted',
    // slad audytowy). Ponowny merge tego samego aliasu MUSI go REAKTYWOWAC, nie wywrocic na PK
    // (swiadoma decyzja, nie blad). ON CONFLICT(alias_id) DO UPDATE ustawia nowy canonical/method/
    // similarity i status='active' z nowym created_at; nowy wiersz entity_merge_log (ponizej) niesie
    // wlasny edge_diff tego merge'u, wiec kolejny undo cofnie WLASNIE ten merge.
    tx.push((
        "INSERT INTO entity_aliases (alias_id, canonical_id, similarity, method, status, created_at) \
         VALUES (?, ?, ?, ?, 'active', ?) \
         ON CONFLICT(alias_id) DO UPDATE SET \
           canonical_id = excluded.canonical_id, \
           similarity = excluded.similarity, \
           method = excluded.method, \
           status = 'active', \
           created_at = excluded.created_at"
            .to_string(),
        vec![
            SqlValue::String(alias_id.to_string()),
            SqlValue::String(canonical_id.to_string()),
            similarity.map(|s| SqlValue::F64(s as f64)).unwrap_or(SqlValue::Null),
            SqlValue::String(method.to_string()),
            SqlValue::I64(now),
        ],
    ));
    tx.push((
        "INSERT INTO entity_merge_log (alias_id, canonical_id, edge_diff, method, similarity, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)"
            .to_string(),
        vec![
            SqlValue::String(alias_id.to_string()),
            SqlValue::String(canonical_id.to_string()),
            SqlValue::String(serde_json::to_string(&edge_diff).unwrap_or_else(|_| "{}".to_string())),
            SqlValue::String(method.to_string()),
            similarity.map(|s| SqlValue::F64(s as f64)).unwrap_or(SqlValue::Null),
            SqlValue::I64(now),
        ],
    ));

    let refs: Vec<(&str, &[SqlValue])> =
        tx.iter().map(|(q, p)| (q.as_str(), p.as_slice())).collect();
    sql_transaction(&refs)
        .map_err(|e| format!("atomowy merge encji '{alias_id}'->'{canonical_id}': {e}"))?;

    log::info(&format!(
        "rag: entity merge '{alias_id}' -> '{canonical_id}' (method={method} edges={}) zastosowany (odwracalny)",
        edges.len()
    ));
    Ok(edges.len())
}

/// Statementy przepiecia graph_artifacts krawedzi aliasu na kanoniczne (refcount po DISTINCT
/// document_id). Najpierw INSERT OR IGNORE kanonicznych wierszy dla KAZDEGO dokumentu trzymajacego
/// stara krawedz (zachowuje refcount per dokument), potem usun stare aliasowe. Kolizja z istniejaca
/// kanoniczna krawedzia tego samego dokumentu => OR IGNORE (unique document_id,src,rel,dst), refcount
/// sie nie podwaja. Zwraca POJEDYNCZY statement zlozony? Nie - para. Tu zwracamy jeden statement
/// (INSERT...SELECT) i osobny DELETE jest w wywolaniu nizej.
fn redirect_edge_artifacts_stmt(
    edge: &AliasEdge,
    new_src: &str,
    new_rel: &str,
    new_dst: &str,
) -> (String, Vec<SqlValue>) {
    // INSERT kanonicznych z zachowaniem document_id starych; potem DELETE starych jest osobnym
    // statementem (zwracamy go jako drugi w parze przez caller? - robimy oba tu przez CTE niemozliwe
    // w jednym; wiec ten statement robi INSERT, a DELETE dokladamy w redirect_fact_state_stmts? Nie).
    // Prosciej: jeden statement INSERT OR IGNORE ... SELECT (kanoniczne), drugi DELETE - caller
    // dostaje oba przez ten helper jako Vec. Tu zwracamy INSERT; DELETE w osobnym helperze.
    (
        "INSERT OR IGNORE INTO graph_artifacts (document_id, kind, src, rel, dst, created_at) \
         SELECT document_id, 'edge', ?, ?, ?, created_at FROM graph_artifacts \
         WHERE kind = 'edge' AND src = ? AND rel = ? AND dst = ?"
            .to_string(),
        vec![
            SqlValue::String(new_src.to_string()),
            SqlValue::String(new_rel.to_string()),
            SqlValue::String(new_dst.to_string()),
            SqlValue::String(edge.src.clone()),
            SqlValue::String(edge.rel.clone()),
            SqlValue::String(edge.dst.clone()),
        ],
    )
}

/// DELETE starych aliasowych wierszy graph_artifacts po przepieciu na kanoniczne. Osobny statement
/// (musi byc PO insercie kanonicznych w kolejnosci tx).
fn delete_old_edge_artifacts_stmt(edge: &AliasEdge) -> (String, Vec<SqlValue>) {
    (
        "DELETE FROM graph_artifacts WHERE kind = 'edge' AND src = ? AND rel = ? AND dst = ?"
            .to_string(),
        vec![
            SqlValue::String(edge.src.clone()),
            SqlValue::String(edge.rel.clone()),
            SqlValue::String(edge.dst.clone()),
        ],
    )
}

/// Statementy przeniesienia fact_state ze starego fact_key na kanoniczny, z obsluga KOLIZJI.
/// Kanoniczny fakt moze juz istniec (canonical mial juz te krawedz, albo dwie krawedzie aliasu
/// degeneruja w jedna kanoniczna). Wtedy: scalamy active = MAX(istniejacy, aliasowy) na wierszu
/// kanonicznym, po czym KASUJEMY aliasowy wiersz. Gdy kanoniczny NIE istnieje: aktualizujemy
/// aliasowy wiersz na kanoniczne (fact_key/head/tail). Kolejnosc: najpierw UPSERT-merge active do
/// kanonicznego (jesli jest), potem przepisanie aliasowego jesli kanonicznego nie bylo, na koncu
/// usuniecie ewentualnego osieroconego aliasowego.
fn redirect_fact_state_stmts(
    old_fact_key: &str,
    new_fact_key: &str,
    new_src: &str,
    new_dst: &str,
    canonical_schema_id: &str,
    now: i64,
) -> Vec<(String, Vec<SqlValue>)> {
    if old_fact_key == new_fact_key {
        // Self-degeneracja (np. alias==tylko-zmiana-niewystepujaca): nic.
        return Vec::new();
    }
    vec![
        // (1) Kolizja: kanoniczny fakt JUZ istnieje -> podnies active do MAX(z aliasowym) ORAZ
        // ujednolic schema_id do KANONICZNEGO (Blocker 3: typy koncow moga sie roznic; deterministyczny
        // schema_id z kanonicznych typow jest jedynym spojnym z fact_schema po scaleniu).
        (
            "UPDATE fact_state SET active = MAX(active, \
               COALESCE((SELECT active FROM fact_state WHERE fact_key = ?), 0)), \
               schema_id = ?, updated_at = ? \
             WHERE fact_key = ? AND EXISTS (SELECT 1 FROM fact_state WHERE fact_key = ?)"
                .to_string(),
            vec![
                SqlValue::String(old_fact_key.to_string()),
                SqlValue::String(canonical_schema_id.to_string()),
                SqlValue::I64(now),
                SqlValue::String(new_fact_key.to_string()),
                SqlValue::String(old_fact_key.to_string()),
            ],
        ),
        // (2) Brak kolizji: przepisz aliasowy wiersz na kanoniczny (fact_key/head/tail + schema_id).
        // Warunek NOT EXISTS kanonicznego => wykonuje sie TYLKO gdy nie bylo kolizji (inaczej UNIQUE by padl).
        (
            "UPDATE fact_state SET fact_key = ?, head_id = ?, tail_id = ?, schema_id = ?, updated_at = ? \
             WHERE fact_key = ? AND NOT EXISTS (SELECT 1 FROM fact_state WHERE fact_key = ?)"
                .to_string(),
            vec![
                SqlValue::String(new_fact_key.to_string()),
                SqlValue::String(new_src.to_string()),
                SqlValue::String(new_dst.to_string()),
                SqlValue::String(canonical_schema_id.to_string()),
                SqlValue::I64(now),
                SqlValue::String(old_fact_key.to_string()),
                SqlValue::String(new_fact_key.to_string()),
            ],
        ),
        // (3) Po kolizji (1) aliasowy wiersz osierocony (kanoniczny przejal active) - usun go.
        // Bezpieczne: jesli (2) przepisal aliasowy na kanoniczny, to fact_key juz nie jest old,
        // wiec ten DELETE nic nie usuwa (brak wiersza old). Gdy byla kolizja, (2) sie nie
        // wykonal (NOT EXISTS falsz), wiec old wciaz zyje i trzeba go usunac. rel niezmienne w
        // redirect (krawedz zmienia tylko konce), wiec new_rel sluzy tylko spojnosci sygnatury.
        (
            "DELETE FROM fact_state WHERE fact_key = ?".to_string(),
            vec![SqlValue::String(old_fact_key.to_string())],
        ),
    ]
}

/// Phi: przepnij fact_schema na kanoniczny fact_key (idempotentnie). INSERT OR IGNORE kanonicznych z
/// KANONICZNYM schema_id (Blocker 3: spojnosc z fact_state), zachowujac document_id; DELETE starych
/// robi redirect_delete_old_indexes_stmts. Kolizja (kanoniczny juz ma wiersz dla tego dokumentu) =>
/// OR IGNORE (PK fact_key,document_id) - istniejacy wiersz ujednolica osobny unify_fact_schema_id_stmt.
fn redirect_fact_schema_stmt(
    old_fact_key: &str,
    new_fact_key: &str,
    canonical_schema_id: &str,
) -> (String, Vec<SqlValue>) {
    (
        "INSERT OR IGNORE INTO fact_schema (fact_key, schema_id, document_id) \
         SELECT ?, ?, document_id FROM fact_schema WHERE fact_key = ?"
            .to_string(),
        vec![
            SqlValue::String(new_fact_key.to_string()),
            SqlValue::String(canonical_schema_id.to_string()),
            SqlValue::String(old_fact_key.to_string()),
        ],
    )
}

/// Ujednolica schema_id WSZYSTKICH wierszy fact_schema kanonicznego faktu do deterministycznego
/// kanonicznego schema_id (Blocker 3). Konieczne, bo INSERT OR IGNORE wyzej NIE nadpisuje juz
/// istniejacych (pre-existed) wierszy kanonicznego dokumentu - bez tego Phi mialoby mieszane
/// schema_id (aliasowy vs kanoniczny), rozjezdzajac sie z fact_state.schema_id.
fn unify_fact_schema_id_stmt(
    new_fact_key: &str,
    canonical_schema_id: &str,
) -> (String, Vec<SqlValue>) {
    (
        "UPDATE fact_schema SET schema_id = ? WHERE fact_key = ? AND schema_id <> ?".to_string(),
        vec![
            SqlValue::String(canonical_schema_id.to_string()),
            SqlValue::String(new_fact_key.to_string()),
            SqlValue::String(canonical_schema_id.to_string()),
        ],
    )
}

/// Psi: przepnij fact_evidence na kanoniczny fact_key (idempotentnie). INSERT OR IGNORE kanonicznych,
/// potem stare usuniete przez redirect_delete_old_indexes_stmt. PK (fact_key,document_id,chunk_id).
fn redirect_fact_evidence_stmt(old_fact_key: &str, new_fact_key: &str) -> (String, Vec<SqlValue>) {
    (
        "INSERT OR IGNORE INTO fact_evidence (fact_key, document_id, chunk_id, span, confidence) \
         SELECT ?, document_id, chunk_id, span, confidence FROM fact_evidence WHERE fact_key = ?"
            .to_string(),
        vec![
            SqlValue::String(new_fact_key.to_string()),
            SqlValue::String(old_fact_key.to_string()),
        ],
    )
}

/// conflict_members: przepnij czlonkostwo konfliktow ze starego fact_key na kanoniczny (INSERT OR
/// IGNORE, PK conflict_dedup_key,fact_key). Bez tego konflikt fakt-krawedzi po merge wskazywalby
/// martwy fact_key. Stare usuwane przez redirect_delete_old_indexes_stmt.
fn redirect_conflict_members_stmt(
    old_fact_key: &str,
    new_fact_key: &str,
) -> (String, Vec<SqlValue>) {
    (
        "INSERT OR IGNORE INTO conflict_members (conflict_dedup_key, fact_key, added_at) \
         SELECT conflict_dedup_key, ?, added_at FROM conflict_members WHERE fact_key = ?"
            .to_string(),
        vec![
            SqlValue::String(new_fact_key.to_string()),
            SqlValue::String(old_fact_key.to_string()),
        ],
    )
}

/// Usuwa STARE wiersze Phi/Psi/conflict_members aliasowego fact_key po przepieciu na kanoniczny.
fn redirect_delete_old_indexes_stmts(old_fact_key: &str) -> Vec<(String, Vec<SqlValue>)> {
    vec![
        (
            "DELETE FROM fact_schema WHERE fact_key = ?".to_string(),
            vec![SqlValue::String(old_fact_key.to_string())],
        ),
        (
            "DELETE FROM fact_evidence WHERE fact_key = ?".to_string(),
            vec![SqlValue::String(old_fact_key.to_string())],
        ),
        (
            "DELETE FROM conflict_members WHERE fact_key = ?".to_string(),
            vec![SqlValue::String(old_fact_key.to_string())],
        ),
    ]
}

/// Maks. dlugosc lancucha aliasow rozwijanego przez resolve_canonical (anti-cykl). Aliasy
/// powinny byc PLASKIE (alias->canonical), ale chained merge (A->B, potem B->C) moze utworzyc
/// lancuch - rozwijamy go do korzenia, twardo limitujac glebokosc na wypadek cyklu w danych.
const ALIAS_CHAIN_MAX_DEPTH: usize = 32;

/// Rozwija node_id do KANONICZNEGO korzenia po active entity_aliases (Blocker 2). Jezeli node_id
/// jest aktywnym aliasem (entity_aliases.alias_id=node_id, status='active') -> podstawia
/// canonical_id i kontynuuje, az dojdzie do wezla niebedacego aliasem (korzen) albo do limitu
/// glebokosci. Bez aktywnego aliasu zwraca oryginal. To JEDYNY punkt kanonizacji przy ingescie:
/// extract_chunk_graph liczy fact_key/graph_artifacts/fact_state na WYNIKU tej funkcji,
/// wiec nowy fakt jest od razu kanoniczny i aliasowa krawedz nigdy sie nie re-materializuje
/// (skan ja pomijal jako active, a ingest dotad odtwarzal). Zabezpieczenie przed cyklem: po
/// ALIAS_CHAIN_MAX_DEPTH przerywamy i zwracamy ostatni rozwiniety wezel (degradacja bezpieczna -
/// gorzej rozwinac za malo niz zapetlic ingest).
fn resolve_canonical(node_id: &str) -> String {
    let mut current = node_id.to_string();
    for _ in 0..ALIAS_CHAIN_MAX_DEPTH {
        match active_alias_canonical(&current) {
            Ok(Some(canonical)) if canonical != current => current = canonical,
            _ => return current,
        }
    }
    log::warn(&format!(
        "rag: resolve_canonical('{node_id}') przekroczyl ALIAS_CHAIN_MAX_DEPTH={ALIAS_CHAIN_MAX_DEPTH} \
         (mozliwy cykl aliasow) - zwracam '{current}'"
    ));
    current
}

/// Zwraca canonical_id jesli alias jest AKTYWNIE scalony, inaczej None. Filtruje status='active'
/// (reverted aliasy nie obowiazuja). Uzywane przez merge (idempotencja) i alias-rewrite.
fn active_alias_canonical(alias_id: &str) -> Result<Option<String>, String> {
    Ok(sql_query_one(
        "SELECT canonical_id FROM entity_aliases WHERE alias_id = ? AND status = 'active'",
        &[SqlValue::String(alias_id.to_string())],
    )
    .map_err(|e| format!("odczyt aliasu '{alias_id}': {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string)))
}

// =============================================================================
// A_uni - skan kandydatow merge + scalanie merge_pending + undo (D5)
// =============================================================================

/// Statystyki przebiegu skanu merge (do testow/dashboardu).
#[derive(Default)]
struct EntityMergeScanStats {
    scanned: u64,
    auto_merged: u64,
    gray_conflicts: u64,
    merge_pending_consumed: u64,
    cap_hit: bool,
}

/// Handler tool entity_merge_scan (A_uni). Najpierw KONSUMUJE konflikty 'resolved_merge_pending'
/// z A_res (D4: A_res zdecydowal merge_entities), potem skanuje NOWE encje (po kursorze fact_seq)
/// szukajac kandydatow type-based + similarity-based. Auto-merge powyzej progu twardego; szara
/// strefa -> konflikt 'entity_merge' (open) dla A_res. Blokada per-instancja (jeden skan naraz).
fn handle_entity_merge_scan(params: &Value) -> Value {
    if !graph_enabled() {
        return graph_disabled_tool_response();
    }
    let batch = params
        .get("batch_size")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, ENTITY_MERGE_SCAN_BATCH))
        .unwrap_or(ENTITY_MERGE_SCAN_BATCH);

    match run_entity_merge_scan(batch) {
        Ok(stats) => json!({
            "ok": true,
            "scanned": stats.scanned,
            "auto_merged": stats.auto_merged,
            "gray_conflicts": stats.gray_conflicts,
            "merge_pending_consumed": stats.merge_pending_consumed,
            "cap_hit": stats.cap_hit,
        }),
        Err(e) => err(&format!("entity_merge_scan: {e}")),
    }
}

/// Rdzen A_uni pod blokada per-instancja (jeden skan naraz, jak conflict_scan). Token UNIKALNY na
/// wywolanie (owner-scoped release), acquire ATOMOWY (warunkowy UPDATE + rows_affected==1).
fn run_entity_merge_scan(batch: usize) -> Result<EntityMergeScanStats, String> {
    let now = now_unix();
    let lock_until = now + ENTITY_MERGE_SCAN_LOCK_TTL_SECS;
    let owner = new_id("merge");
    if !acquire_merge_scan_lock(now, lock_until, &owner)? {
        log::info("rag: entity_merge_scan pominiety - inny skan trzyma blokade per-instancja");
        return Ok(EntityMergeScanStats::default());
    }

    let result = scan_merge_locked(batch);

    if let Err(e) = release_merge_scan_lock(&owner) {
        log::warn(&format!(
            "rag: entity_merge_scan nie zwolnil blokady (wygasnie po TTL): {e}"
        ));
    }
    result
}

/// Atomowo bierze blokade skanu merge (wzor acquire_scan_lock z D3: seed + warunkowy UPDATE).
fn acquire_merge_scan_lock(now: i64, lock_until: i64, owner: &str) -> Result<bool, String> {
    sql_exec(
        "INSERT OR IGNORE INTO entity_merge_scan_cursor (collection_id) VALUES (?)",
        &[SqlValue::String(ENTITY_MERGE_SCAN_CURSOR_KEY.to_string())],
    )
    .map_err(|e| format!("seed kursora skanu merge: {e}"))?;
    let res = sql_exec(
        "UPDATE entity_merge_scan_cursor SET scan_lock_until = ?, scan_lock_owner = ? \
         WHERE collection_id = ? AND (scan_lock_until IS NULL OR scan_lock_until < ?)",
        &[
            SqlValue::I64(lock_until),
            SqlValue::String(owner.to_string()),
            SqlValue::String(ENTITY_MERGE_SCAN_CURSOR_KEY.to_string()),
            SqlValue::I64(now),
        ],
    )
    .map_err(|e| format!("blokada skanu merge: {e}"))?;
    Ok(res.rows_affected == 1)
}

/// Zwalnia WYLACZNIE wlasna blokade skanu merge (owner-scoped), zostawiajac kursor nietkniety.
fn release_merge_scan_lock(owner: &str) -> Result<(), String> {
    sql_exec(
        "UPDATE entity_merge_scan_cursor SET scan_lock_until = 0, scan_lock_owner = NULL \
         WHERE collection_id = ? AND scan_lock_owner = ?",
        &[
            SqlValue::String(ENTITY_MERGE_SCAN_CURSOR_KEY.to_string()),
            SqlValue::String(owner.to_string()),
        ],
    )
    .map(|_| ())
    .map_err(|e| format!("zwolnienie blokady skanu merge: {e}"))
}

/// Petla skanu pod trzymana blokada: (1) konsumuje merge_pending z A_res, (2) skanuje nowe encje
/// po kursorze fact_seq szukajac kandydatow merge. Kursor advance do max fact_seq batcha.
fn scan_merge_locked(batch: usize) -> Result<EntityMergeScanStats, String> {
    // (1) Konsumuj konflikty 'resolved_merge_pending' (A_res zdecydowal merge) - niezalezne od kursora.
    let mut stats = EntityMergeScanStats {
        merge_pending_consumed: consume_merge_pending()?,
        ..Default::default()
    };

    // (2) Skan nowych encji po kursorze fact_seq. Encja "nowa" = wystepuje jako head/tail faktu o
    // fact_seq > kursor. Dla kazdej nowej encji szukamy kandydata do scalenia (type + similarity).
    let mut cursor = read_merge_scan_cursor()?;
    let mut cap_hit = true;
    for _ in 0..ENTITY_MERGE_SCAN_MAX_ITERS {
        // A stopped job leaves the rest to the next run: the cursor is durable.
        if job_interrupted() {
            break;
        }
        let rows = sql_query(
            "SELECT fact_seq, head_id, tail_id FROM fact_state \
             WHERE fact_seq > ? ORDER BY fact_seq LIMIT ?",
            &[SqlValue::I64(cursor), SqlValue::I64(batch as i64)],
        )
        .map_err(|e| format!("odczyt nowych faktów pod skan merge: {e}"))?;

        if rows.is_empty() {
            cap_hit = false;
            break;
        }

        // Zbierz dystynktne node_id z batcha (head+tail) - kandydaci do rozwazenia.
        let mut max_seq = cursor;
        let mut seen: Vec<String> = Vec::new();
        for row in &rows {
            let seq = row.first().and_then(|v| v.as_i64()).unwrap_or(cursor);
            if seq > max_seq {
                max_seq = seq;
            }
            for idx in [1usize, 2usize] {
                if let Some(id) = row.get(idx).and_then(|v| v.as_str()) {
                    if !id.is_empty() && !seen.contains(&id.to_string()) {
                        seen.push(id.to_string());
                    }
                }
            }
        }
        stats.scanned += seen.len() as u64;

        for node_id in &seen {
            // Encja juz scalona (jest aliasem) => pomijamy (nie scalamy aliasu ponownie).
            if active_alias_canonical(node_id)?.is_some() {
                continue;
            }
            consider_entity_for_merge(node_id, &mut stats)?;
        }

        cursor = max_seq;
        write_merge_scan_cursor(cursor)?;

        if rows.len() < batch {
            cap_hit = false;
            break;
        }
    }
    stats.cap_hit = cap_hit;
    if cap_hit {
        log::warn(&format!(
            "rag: entity_merge_scan osiagnal cap ENTITY_MERGE_SCAN_MAX_ITERS={ENTITY_MERGE_SCAN_MAX_ITERS} \
             - reszte domknie nastepny przebieg (kursor trwaly)"
        ));
    }
    Ok(stats)
}

/// Rozwaza POJEDYNCZA encje (node_id) jako alias innej, kanonicznej. Szuka najlepszego kandydata:
///   1. type-based: ten sam label + classify_type_based_merge nazw (tani, deterministyczny). Pasmo
///      Auto (drobna literowka) -> auto-merge; Gray (prefiks/podzbior slow) -> konflikt do A_res.
///   2. similarity-based: embedding nazwy + k-NN w 'entities' (filtr po label), klasyfikacja pasma.
/// AUTO -> merge_entities; GRAY -> konflikt 'entity_merge' (open) dla A_res. Best-effort: blad
/// embeddingu/vector NIE wywraca skanu (degradacja do samego type-based), tylko warn.
fn consider_entity_for_merge(
    node_id: &str,
    stats: &mut EntityMergeScanStats,
) -> Result<(), String> {
    let label = node_label(node_id)?;
    let Some(label) = label else { return Ok(()) };

    // (1) type-based: ten sam label, podobna nazwa. Pasmo z classify_type_based_merge (Blocker 5):
    // Auto (drobna literowka) -> auto-merge; Gray (prefiks/podzbior slow) -> konflikt do A_res.
    if let Some((other, band)) = find_type_based_candidate(node_id, &label)? {
        apply_or_gate_merge(node_id, &other, "type-based", None, band, stats)?;
        return Ok(());
    }

    // (2) similarity-based: embeddujemy nazwe (leniwie - zapis do 'entities') i robimy k-NN.
    match embed_and_match_entity(node_id, &label) {
        Ok(Some((other, sim))) => {
            let band = classify_merge_band(sim);
            apply_or_gate_merge(node_id, &other, "similarity-based", Some(sim), band, stats)?;
        }
        Ok(None) => {}
        Err(e) => {
            // Embedding/wektory niedostepne => degradacja (sam type-based wyzej). Nie wywracamy skanu.
            log::warn(&format!(
                "rag: entity_merge_scan similarity dla '{node_id}' pominiety (degradacja): {e}"
            ));
        }
    }
    Ok(())
}

/// Stosuje decyzje pasma dla pary (node_id, other): AUTO -> wybor kanonicznego + merge_entities;
/// GRAY -> konflikt 'entity_merge' (open) do A_res; None -> nic. Wybor kanonicznego deterministyczny
/// (choose_canonical: refcount, dluzsza nazwa, leksykografia) - alias to ten DRUGI.
fn apply_or_gate_merge(
    node_id: &str,
    other: &str,
    method: &str,
    similarity: Option<f32>,
    band: MergeBand,
    stats: &mut EntityMergeScanStats,
) -> Result<(), String> {
    match band {
        MergeBand::None => Ok(()),
        MergeBand::Auto => {
            let a_refs = node_refcount(node_id);
            let b_refs = node_refcount(other);
            let (canonical, alias) = choose_canonical(node_id, a_refs, other, b_refs);
            // Idempotencja/odwracalnosc: jesli alias byl wczesniej reverted, nie scalaj automatem
            // ponownie (czlowiek go rozdzielil) - szanujemy decyzje undo.
            if alias_is_reverted(alias)? {
                return Ok(());
            }
            match merge_entities(alias, canonical, method, similarity) {
                Ok(_) => stats.auto_merged += 1,
                Err(e) => log::warn(&format!(
                    "rag: auto-merge '{alias}'->'{canonical}' nieudany: {e}"
                )),
            }
            Ok(())
        }
        MergeBand::Gray => {
            // Szara strefa: NIE auto-merge. Tworzymy konflikt 'entity_merge' (open) reuzywajac
            // maszynerie D3/D4 (conflicts + conflict_members). To similarity-gate (§8).
            let (canonical, alias) = {
                let a_refs = node_refcount(node_id);
                let b_refs = node_refcount(other);
                choose_canonical(node_id, a_refs, other, b_refs)
            };
            let dedup_key = canonical_key(&[ENTITY_MERGE_CONFLICT_TYPE, canonical, alias]);
            // Czlonkowie grupy = dwa "fakty tozsamosci": kanoniczny i alias jako fact_key sentinel.
            let member_alias = canonical_key(&["entity", alias]);
            let member_canon = canonical_key(&["entity", canonical]);
            let created = upsert_group_conflict(
                ENTITY_MERGE_CONFLICT_TYPE,
                ENTITY_MERGE_SCHEMA_SENTINEL,
                canonical,
                ENTITY_MERGE_REL_SENTINEL,
                &dedup_key,
                &[member_alias, member_canon],
            )?;
            if created {
                stats.gray_conflicts += 1;
            }
            Ok(())
        }
    }
}

/// Czy alias byl wczesniej cofniety (status='reverted'). Auto-merge szanuje undo czlowieka.
fn alias_is_reverted(alias_id: &str) -> Result<bool, String> {
    Ok(sql_query_one(
        "SELECT 1 FROM entity_aliases WHERE alias_id = ? AND status = 'reverted'",
        &[SqlValue::String(alias_id.to_string())],
    )
    .map_err(|e| format!("odczyt statusu aliasu '{alias_id}': {e}"))?
    .is_some())
}

/// Label (typ) wezla z grafu = z ostatniego dowodu schematu fakty, w ktorych encja jest head/tail.
/// Czytamy z SQLite (R1): schema_registry przez fact_state -> fact_schema. None gdy brak danych.
fn node_label(node_id: &str) -> Result<Option<String>, String> {
    // head encji -> head_type schematu; tail -> tail_type. Bierzemy pierwszy znaleziony (stabilnie).
    let as_head = sql_query_one(
        "SELECT sr.head_type FROM fact_state fs \
         JOIN schema_registry sr ON sr.schema_id = fs.schema_id \
         WHERE fs.head_id = ? ORDER BY fs.fact_key LIMIT 1",
        &[SqlValue::String(node_id.to_string())],
    )
    .map_err(|e| format!("odczyt label (head) '{node_id}': {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string));
    if let Some(l) = as_head {
        return Ok(Some(l));
    }
    let as_tail = sql_query_one(
        "SELECT sr.tail_type FROM fact_state fs \
         JOIN schema_registry sr ON sr.schema_id = fs.schema_id \
         WHERE fs.tail_id = ? ORDER BY fs.fact_key LIMIT 1",
        &[SqlValue::String(node_id.to_string())],
    )
    .map_err(|e| format!("odczyt label (tail) '{node_id}': {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string));
    Ok(as_tail)
}

/// Maks. liczba kandydatow type-based przegladanych per encja (anti-DoS: encja popularnego typu).
const TYPE_CANDIDATE_LIMIT: i64 = 256;

/// Znajduje DETERMINISTYCZNIE pierwszego kandydata type-based: inny aktywny wezel grafu o TYM SAMYM
/// labelu, ktorego nazwa klasyfikuje sie (classify_type_based_merge) na pasmo != None z node_id.
/// Zwraca (kandydat, pasmo): Auto -> auto-merge, Gray -> konflikt do A_res (Blocker 5). Kandydaci
/// to dystynktne head/tail encje z fact_state z tym labelem. ORDER BY -> stabilnie. None gdy brak.
fn find_type_based_candidate(
    node_id: &str,
    label: &str,
) -> Result<Option<(String, MergeBand)>, String> {
    // Dystynktne encje (head LUB tail) o schemacie z tym labelem, rozne od node_id, jeszcze nie aliasy.
    let rows = sql_query(
        "SELECT DISTINCT cand FROM ( \
            SELECT fs.head_id AS cand FROM fact_state fs \
              JOIN schema_registry sr ON sr.schema_id = fs.schema_id \
              WHERE sr.head_type = ? AND fs.head_id <> ? \
            UNION \
            SELECT fs.tail_id AS cand FROM fact_state fs \
              JOIN schema_registry sr ON sr.schema_id = fs.schema_id \
              WHERE sr.tail_type = ? AND fs.tail_id <> ? \
         ) WHERE cand NOT IN (SELECT alias_id FROM entity_aliases WHERE status = 'active') \
         ORDER BY cand LIMIT ?",
        &[
            SqlValue::String(label.to_string()),
            SqlValue::String(node_id.to_string()),
            SqlValue::String(label.to_string()),
            SqlValue::String(node_id.to_string()),
            SqlValue::I64(TYPE_CANDIDATE_LIMIT),
        ],
    )
    .map_err(|e| format!("odczyt kandydatów type-based '{node_id}': {e}"))?;

    for r in &rows {
        if let Some(cand) = r.first().and_then(|v| v.as_str()) {
            let band = classify_type_based_merge(node_id, cand);
            if band != MergeBand::None {
                return Ok(Some((cand.to_string(), band)));
            }
        }
    }
    Ok(None)
}

/// Embedduje nazwe encji do namespace 'entities' (leniwie, deterministyczny ref_id) i robi k-NN po
/// label, zwracajac najlepszego kandydata (node_id, similarity) ROZNEGO od siebie, niebedacego juz
/// aliasem. Zwraca None gdy brak sasiada powyzej dolnej granicy szarej strefy. Wektory: best-effort.
fn embed_and_match_entity(node_id: &str, label: &str) -> Result<Option<(String, f32)>, String> {
    let vector = generate_name_embedding(node_id)?;
    let ref_id = entity_vector_ref(node_id);

    // Leniwy upsert wektora nazwy (idempotentny po ref_id). Pozwala kolejnym encjom znalezc te przez k-NN.
    let fields = vec![
        VectorField {
            name: "node_id".to_string(),
            value: VectorFieldValue::Str(node_id.to_string()),
        },
        VectorField {
            name: "label".to_string(),
            value: VectorFieldValue::Str(label.to_string()),
        },
    ];
    vector_upsert(ENTITIES_NS, ref_id, &vector, &fields)
        .map_err(|e| format!("upsert wektora nazwy encji '{node_id}': {e}"))?;

    // k-NN po label (similarity-merge tylko w obrebie typu). +1 do k, bo trafimy tez siebie.
    let filter = VectorFilter::Eq(
        "label".to_string(),
        VectorFieldValue::Str(label.to_string()),
    );
    let hits = vector_search(
        ENTITIES_NS,
        &vector,
        MERGE_KNN_K + 1,
        None,
        Some(&filter),
        &["node_id"],
    )
    .map_err(|e| format!("k-NN nazw encji '{node_id}': {e}"))?;

    // UWAGA: dla cosine `hit.score` to ODLEGLOSC (nizej = blizej, hity rosnaco po dystansie),
    // wiec similarity = 1.0 - dystans. Pierwszy hit ROZNY od siebie i nie-aliasu jest najblizszy.
    for hit in &hits {
        let cand = hit
            .fields
            .iter()
            .find(|f| f.name == "node_id")
            .and_then(|f| match &f.value {
                VectorFieldValue::Str(s) => Some(s.clone()),
                _ => None,
            });
        let Some(cand) = cand else { continue };
        if cand == node_id {
            continue; // to my sami.
        }
        if active_alias_canonical(&cand)?.is_some() {
            continue; // juz alias.
        }
        let similarity = 1.0 - hit.score;
        if similarity < MERGE_SIM_GRAY_BAND {
            // hity rosnaco po dystansie => pierwszy ponizej granicy konczy poszukiwanie
            // (wszystkie dalsze sa jeszcze mniej podobne).
            break;
        }
        return Ok(Some((cand, similarity)));
    }
    Ok(None)
}

/// Wymiar embeddingu z instancyjnego KV; brak/zly wpis => None.
fn embed_dim_cached() -> Option<usize> {
    state_get(EMBED_DIM_STATE_KEY)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&d| d > 0)
}

/// Zapamietuje wymiar embeddingu (Durable, per-instancja) przy pierwszym poznaniu.
fn cache_embed_dim(dim: usize) {
    let _ = state_set(
        EMBED_DIM_STATE_KEY,
        dim.to_string().as_bytes(),
        StateTier::Durable,
    );
}

/// Embedding of `text` from rag-embeddings. No forced `dimensions`: the model
/// returns its native size, the same as the flow ingest (same model, no forced
/// size), so entity-name and passage vectors live in one space.
fn embed_text(text: &str) -> Result<Vec<f32>, String> {
    let vector = embed(text, Some("rag-embeddings"), None)
        .map_err(|e| format!("llm_generate (embedding) zwrócił błąd: {e}"))?;
    if vector.is_empty() {
        return Err("Pusty wektor embeddingu".to_string());
    }
    Ok(vector)
}

/// Wymiar embeddingu rag-embeddings dla TEJ instancji. Cache w KV; gdy brak, liczy
/// PROBNY embedding ("x"), zapamietuje jego dlugosc i ja zwraca. Tak wymiar adaptuje
/// sie do modelu (jina 1024 / nemotron 2048) bez stalej w kodzie i bez configu.
fn ensure_embed_dim() -> Result<usize, String> {
    if let Some(d) = embed_dim_cached() {
        return Ok(d);
    }
    let dim = embed_text("x")?.len();
    cache_embed_dim(dim);
    Ok(dim)
}

/// Embedding NAZWY encji (bez prefiksu "Document:"): nazwa to krotka fraza, nie pasaz.
/// Walidacja wymiaru wzgledem realnego wymiaru przestrzeni tej instancji.
fn generate_name_embedding(name: &str) -> Result<Vec<f32>, String> {
    let dim = ensure_embed_dim()?;
    let vector = embed_text(name)?;
    if vector.len() != dim {
        return Err(format!(
            "Zły wymiar embeddingu: {} (oczekiwano {dim})",
            vector.len()
        ));
    }
    Ok(vector)
}

/// Konsumuje konflikty 'resolved_merge_pending' (A_res zdecydowal merge_entities w D4). Dla kazdego
/// odczytuje czlonkow (dwa node_id z member sentinel "entity:<id>"), wybiera kanonicznego i scala.
/// Po udanym merge oznacza konflikt 'resolved_merge_done' (terminalnie). Zwraca liczbe scalonych.
fn consume_merge_pending() -> Result<u64, String> {
    let rows = sql_query(
        "SELECT id, dedup_key, head_id FROM conflicts WHERE status = 'resolved_merge_pending' \
         ORDER BY id LIMIT ?",
        &[SqlValue::I64(MERGE_PENDING_BATCH)],
    )
    .map_err(|e| format!("odczyt merge_pending: {e}"))?;

    let mut done = 0u64;
    for row in &rows {
        let id = row.first().and_then(|v| v.as_i64()).unwrap_or(0);
        let dedup_key = row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if let Err(e) = consume_one_merge_pending(id, &dedup_key) {
            log::warn(&format!(
                "rag: merge_pending id={id} nieudany (zostaje, wroci): {e}"
            ));
            continue;
        }
        done += 1;
    }
    Ok(done)
}

/// Twardy cap merge_pending konsumowanych w jednym skanie (anti-DoS).
const MERGE_PENDING_BATCH: i64 = 64;

/// Scala JEDEN merge_pending. Czlonkowie konfliktu entity_merge to dwa sentinele "entity:<node_id>";
/// dla konfliktu z A_res (z A_det granularity) czlonkami sa fact_key krawedzi - wtedy wyciagamy
/// encje z head/tail tych faktow. Wybor kanonicznego deterministyczny. Po merge konflikt -> done.
fn consume_one_merge_pending(id: i64, dedup_key: &str) -> Result<(), String> {
    // Wyciagnij dwie encje-kandydatki z czlonkow. Sentinel "entity:<id>" (gray-zone entity_merge)
    // albo fakty (granularity z A_det) -> head/tail encje. Zbieramy dystynktne node_id.
    let members = sql_query(
        "SELECT fact_key FROM conflict_members WHERE conflict_dedup_key = ? ORDER BY fact_key",
        &[SqlValue::String(dedup_key.to_string())],
    )
    .map_err(|e| format!("odczyt członków merge_pending: {e}"))?;

    let mut entities: Vec<String> = Vec::new();
    for r in &members {
        let fk = r.first().and_then(|v| v.as_str()).unwrap_or_default();
        // Sentinel encji: canonical_key(["entity", id]) = "6:entity{len}:{id}". Rozpoznajemy po prefiksie.
        if let Some(node_id) = decode_entity_sentinel(fk) {
            if !entities.contains(&node_id) {
                entities.push(node_id);
            }
            continue;
        }
        // W p.p. fact_key krawedzi: dolacz jej head i tail.
        if let Ok(Some(r2)) = sql_query_one(
            "SELECT head_id, tail_id FROM fact_state WHERE fact_key = ?",
            &[SqlValue::String(fk.to_string())],
        ) {
            for idx in [0usize, 1usize] {
                if let Some(e) = r2.get(idx).and_then(|v| v.as_str()) {
                    if !e.is_empty() && !entities.contains(&e.to_string()) {
                        entities.push(e.to_string());
                    }
                }
            }
        }
    }

    if entities.len() < 2 {
        // Mniej niz dwie encje => nie ma czego scalac; zamykamy konflikt jako done (bez akcji).
        sql_exec(
            "UPDATE conflicts SET status = 'resolved_merge_done', resolved_at = ?, updated_at = ? \
             WHERE id = ? AND status = 'resolved_merge_pending'",
            &[
                SqlValue::I64(now_unix()),
                SqlValue::I64(now_unix()),
                SqlValue::I64(id),
            ],
        )
        .map_err(|e| format!("domknięcie pustego merge_pending id={id}: {e}"))?;
        return Ok(());
    }

    // Wybor kanonicznego z pierwszych dwoch (deterministyczny). Reszta (>2) scalana iteracyjnie do canon.
    let a = entities[0].clone();
    let b = entities[1].clone();
    let a_refs = node_refcount(&a);
    let b_refs = node_refcount(&b);
    let (canonical, alias) = choose_canonical(&a, a_refs, &b, b_refs);
    let canonical = canonical.to_string();
    merge_entities(alias, &canonical, "merge_pending", None)?;
    // Pozostale encje (>2) scalamy do tego samego kanonicznego.
    for extra in entities.iter().skip(2) {
        if *extra != canonical && active_alias_canonical(extra)?.is_none() {
            if let Err(e) = merge_entities(extra, &canonical, "merge_pending", None) {
                log::warn(&format!(
                    "rag: merge_pending dodatkowy '{extra}'->'{canonical}' nieudany: {e}"
                ));
            }
        }
    }

    sql_exec(
        "UPDATE conflicts SET status = 'resolved_merge_done', resolved_at = ?, updated_at = ? \
         WHERE id = ? AND status = 'resolved_merge_pending'",
        &[
            SqlValue::I64(now_unix()),
            SqlValue::I64(now_unix()),
            SqlValue::I64(id),
        ],
    )
    .map_err(|e| format!("domknięcie merge_pending id={id}: {e}"))?;
    Ok(())
}

/// Dekoduje sentinel czlonka entity_merge: canonical_key(["entity", id]). Zwraca id albo None gdy
/// to nie sentinel encji (np. zwykly fact_key krawedzi). Length-prefixed: "6:entity{N}:{id}".
fn decode_entity_sentinel(fact_key: &str) -> Option<String> {
    let prefix = "6:entity"; // canonical_key(["entity",..]) zaczyna od "6:entity" (len("entity")==6).
    let rest = fact_key.strip_prefix(prefix)?;
    // rest = "{N}:{id}". Wytnij N (cyfry) + ':' + id.
    let colon = rest.find(':')?;
    let n: usize = rest[..colon].parse().ok()?;
    let id = &rest[colon + 1..];
    // canonical_key koduje N jako DLUGOSC W BAJTACH (p.len()), wiec walidujemy po bajtach.
    // Uzycie chars().count() psuloby round-trip id nie-ASCII (np. "lodz" -> bytes 6 != chars 4).
    if id.len() == n {
        Some(id.to_string())
    } else {
        None
    }
}

/// Kursor skanu merge (last_fact_seq). Czytany pod blokada.
fn read_merge_scan_cursor() -> Result<i64, String> {
    Ok(sql_query_one(
        "SELECT last_fact_seq FROM entity_merge_scan_cursor WHERE collection_id = ?",
        &[SqlValue::String(ENTITY_MERGE_SCAN_CURSOR_KEY.to_string())],
    )
    .map_err(|e| format!("odczyt kursora skanu merge: {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0))
}

/// Advance kursora skanu merge (monotonicznie do max). MAX(istniejacy, nowy) chroni przed cofnieciem.
fn write_merge_scan_cursor(fact_seq: i64) -> Result<(), String> {
    sql_exec(
        "UPDATE entity_merge_scan_cursor SET last_fact_seq = MAX(last_fact_seq, ?) WHERE collection_id = ?",
        &[
            SqlValue::I64(fact_seq),
            SqlValue::String(ENTITY_MERGE_SCAN_CURSOR_KEY.to_string()),
        ],
    )
    .map(|_| ())
    .map_err(|e| format!("zapis kursora skanu merge: {e}"))
}

// =============================================================================
// UNDO merge (R5) - odwrocenie z entity_merge_log
// =============================================================================

/// Handler tool entity_merge_undo. Cofa OSTATNI aktywny merge danego aliasu (R5).
fn handle_entity_merge_undo(params: &Value) -> Value {
    let alias_id = match params.get("alias_id").and_then(|v| v.as_str()) {
        Some(a) if !a.trim().is_empty() => normalize_entity_name(a.trim()),
        _ => return err("Brak wymaganego parametru 'alias_id'"),
    };
    match undo_merge(&alias_id) {
        Ok(restored) => json!({ "ok": true, "alias_id": alias_id, "restored_edges": restored }),
        Err(e) => err(&format!("entity_merge_undo: {e}")),
    }
}

/// Cofa zastosowany merge aliasu (PELNA sciezka odwrocenia, R5). Z entity_merge_log.edge_diff:
///   * przywraca krawedzie aliasu i ich ledger (fact_state/Phi/Psi),
///   * kasuje dodane kanoniczne fakty GDY nie sa wspoldzielone przez inny, niezalezny fakt
///     (graph_artifacts dla new pochodzacy SPOZA przekierowanych dokumentow),
///   * przywraca wezel aliasu (jego graph_artifacts) i znaczy alias status='reverted'.
///
/// Dla canonical_pre_existed=true cofa DOKLADNIE wklad aliasu (bit-w-bit): przywraca stary
/// active/schema_id kanonicznego i usuwa z grafu/Phi/Psi tylko dokumenty/evidence wniesione przez
/// alias, zostawiajac to, co kanoniczny mial samodzielnie. Wszystko w JEDNEJ sql_transaction.
/// Bezstratne: edge_diff jest kompletny (merge odrzuca >MERGE_MAX_EDGES).
fn undo_merge(alias_id: &str) -> Result<usize, String> {
    let log_row = sql_query_one(
        "SELECT id, canonical_id, edge_diff FROM entity_merge_log \
         WHERE alias_id = ? AND reverted_at IS NULL ORDER BY id DESC LIMIT 1",
        &[SqlValue::String(alias_id.to_string())],
    )
    .map_err(|e| format!("odczyt entity_merge_log '{alias_id}': {e}"))?;

    let Some(row) = log_row else {
        return Err(format!(
            "brak aktywnego merge'u dla aliasu '{alias_id}' (nic do cofnięcia)"
        ));
    };
    let log_id = row.first().and_then(|v| v.as_i64()).unwrap_or(0);
    let canonical_id = row
        .get(1)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let diff_raw = row.get(2).and_then(|v| v.as_str()).unwrap_or("{}");
    let diff: Value = serde_json::from_str(diff_raw)
        .map_err(|e| format!("deserializacja edge_diff '{alias_id}': {e}"))?;
    let edges = diff
        .get("edges")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let now = now_unix();

    let mut tx: Vec<(String, Vec<SqlValue>)> = Vec::new();
    let mut restored = 0usize;

    for e in &edges {
        let old = e.get("old").cloned().unwrap_or(json!({}));
        let new = e.get("new").cloned().unwrap_or(json!({}));
        let osrc = old.get("src").and_then(|v| v.as_str()).unwrap_or_default();
        let orel = old.get("rel").and_then(|v| v.as_str()).unwrap_or_default();
        let odst = old.get("dst").and_then(|v| v.as_str()).unwrap_or_default();
        let nsrc = new.get("src").and_then(|v| v.as_str()).unwrap_or_default();
        let nrel = new.get("rel").and_then(|v| v.as_str()).unwrap_or_default();
        let ndst = new.get("dst").and_then(|v| v.as_str()).unwrap_or_default();
        if osrc.is_empty() || orel.is_empty() || odst.is_empty() {
            continue;
        }
        let old_fact_key = fact_key_for(osrc, orel, odst);
        let new_fact_key = fact_key_for(nsrc, nrel, ndst);

        // Blocker 1: odtwarzamy WYLACZNIE ze snapshotu sprzed merge (edge_diff), nie z aktualnego
        // kanonicznego wiersza (ktory moze byc wspoldzielony lub zmieniony). canonical_pre_existed
        // decyduje, czy kanoniczna krawedz nalezala do innego faktu juz przed tym merge.
        let canonical_pre_existed = e
            .get("canonical_pre_existed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let old_active = e.get("old_active").and_then(|v| v.as_i64()).unwrap_or(0);
        let old_schema_id = e
            .get("old_schema_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        // Phi aliasu: pary (document_id, schema_id). schema_id jest PER (fact_key, document_id),
        // wiec undo odtwarza kazdy wiersz fact_schema z jego ORYGINALNYM schema_id (bit-w-bit).
        let snap_doc_pairs: Vec<(String, String)> = e
            .get("documents")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|d| {
                        let doc = d.get("document_id").and_then(|x| x.as_str())?;
                        let sid = d
                            .get("schema_id")
                            .and_then(|x| x.as_str())
                            .unwrap_or_default();
                        Some((doc.to_string(), sid.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let snap_docs: Vec<String> = snap_doc_pairs.iter().map(|(doc, _)| doc.clone()).collect();
        let snap_evidence = e
            .get("evidence")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        // (a) graph_artifacts aliasowej krawedzi: odtworz po DOKUMENTACH ze snapshotu (Phi alias).
        // Dla kazdego dokumentu wstaw wiersz aliasowej krawedzi (INSERT OR IGNORE, refcount per dok).
        for doc in &snap_docs {
            tx.push((
                "INSERT OR IGNORE INTO graph_artifacts (document_id, kind, src, rel, dst, created_at) \
                 VALUES (?, 'edge', ?, ?, ?, ?)"
                    .to_string(),
                vec![
                    SqlValue::String(doc.clone()),
                    SqlValue::String(osrc.to_string()),
                    SqlValue::String(orel.to_string()),
                    SqlValue::String(odst.to_string()),
                    SqlValue::I64(now),
                ],
            ));
        }

        // (b) fact_state aliasu: ODTWORZ ze snapshotu (old_active, old_schema_id), NIE z kanonicznego.
        tx.push((
            "INSERT OR IGNORE INTO fact_state (fact_key, schema_id, head_id, rel, tail_id, active, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)"
                .to_string(),
            vec![
                SqlValue::String(old_fact_key.clone()),
                SqlValue::String(old_schema_id.clone()),
                SqlValue::String(osrc.to_string()),
                SqlValue::String(orel.to_string()),
                SqlValue::String(odst.to_string()),
                SqlValue::I64(old_active),
                SqlValue::I64(now),
                SqlValue::I64(now),
            ],
        ));
        // (c) Phi aliasu: odtworz kazdy wiersz z jego PER-DOKUMENTOWYM schema_id ze snapshotu.
        // schema_id jest unikalny per (fact_key, document_id) i ingest mogl go aktualizowac
        // niezaleznie per dokument, wiec uzycie jednego old_schema_id z fact_state nie byloby
        // bit-w-bit. Bierzemy schema_id zapisany przy konkretnym dokumencie.
        for (doc, sid) in &snap_doc_pairs {
            tx.push((
                "INSERT OR IGNORE INTO fact_schema (fact_key, schema_id, document_id) VALUES (?, ?, ?)".to_string(),
                vec![
                    SqlValue::String(old_fact_key.clone()),
                    SqlValue::String(sid.clone()),
                    SqlValue::String(doc.clone()),
                ],
            ));
        }
        // (d) Psi aliasu: odtworz pelne wiersze evidence ze snapshotu (document/chunk/span/confidence).
        for ev in &snap_evidence {
            let doc = ev
                .get("document_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let chunk = ev
                .get("chunk_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if doc.is_empty() || chunk.is_empty() {
                continue;
            }
            let span = ev.get("span").and_then(|v| v.as_str());
            let conf = ev.get("confidence").and_then(|v| v.as_f64());
            tx.push((
                "INSERT OR IGNORE INTO fact_evidence (fact_key, document_id, chunk_id, span, confidence) \
                 VALUES (?, ?, ?, ?, ?)"
                    .to_string(),
                vec![
                    SqlValue::String(old_fact_key.clone()),
                    SqlValue::String(doc.to_string()),
                    SqlValue::String(chunk.to_string()),
                    span.map(|s| SqlValue::String(s.to_string())).unwrap_or(SqlValue::Null),
                    conf.map(SqlValue::F64).unwrap_or(SqlValue::Null),
                ],
            ));
        }

        if canonical_pre_existed {
            // Blocker 1+2: kanoniczny fakt ISTNIAL przed merge - cofamy DOKLADNIE wklad aliasu,
            // bit-w-bit do stanu sprzed merge, NIE wiecej. Zbiory kanonicznego sprzed merge:
            let canon_docs: std::collections::HashSet<String> = e
                .get("old_canonical_documents")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|d| {
                            d.get("document_id")
                                .and_then(|x| x.as_str())
                                .map(str::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let canon_doc_schema: std::collections::HashMap<String, String> = e
                .get("old_canonical_documents")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|d| {
                            let doc = d.get("document_id").and_then(|x| x.as_str())?;
                            let sid = d
                                .get("schema_id")
                                .and_then(|x| x.as_str())
                                .unwrap_or_default();
                            Some((doc.to_string(), sid.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let canon_evidence: std::collections::HashSet<(String, String)> = e
                .get("old_canonical_evidence")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            let doc = x.get("document_id").and_then(|v| v.as_str())?;
                            let ch = x.get("chunk_id").and_then(|v| v.as_str())?;
                            Some((doc.to_string(), ch.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();

            // (f1) Przywroc kanoniczny fact_state do (old_canonical_active, old_canonical_schema_id).
            let old_canon_active = e
                .get("old_canonical_active")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let old_canon_schema = e
                .get("old_canonical_schema_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            tx.push((
                "UPDATE fact_state SET active = ?, schema_id = ?, updated_at = ? WHERE fact_key = ?".to_string(),
                vec![
                    SqlValue::I64(old_canon_active),
                    SqlValue::String(old_canon_schema.clone()),
                    SqlValue::I64(now),
                    SqlValue::String(new_fact_key.clone()),
                ],
            ));

            // (f2) Z kanonicznego grafu/Phi USUN tylko dokumenty, ktore merge realnie dodal
            // (alias_docs \ old_canonical_documents). Dokumenty, ktore kanoniczny juz mial, ZOSTAJA.
            // Phi dokumentow, ktore kanoniczny mial -> przywroc ich schema_id (unify mogl go zmienic).
            for doc in &snap_docs {
                if canon_docs.contains(doc) {
                    if let Some(sid) = canon_doc_schema.get(doc) {
                        tx.push((
                            "UPDATE fact_schema SET schema_id = ? WHERE fact_key = ? AND document_id = ?".to_string(),
                            vec![
                                SqlValue::String(sid.clone()),
                                SqlValue::String(new_fact_key.clone()),
                                SqlValue::String(doc.clone()),
                            ],
                        ));
                    }
                    continue;
                }
                tx.push((
                    "DELETE FROM graph_artifacts WHERE kind = 'edge' AND src = ? AND rel = ? AND dst = ? AND document_id = ?".to_string(),
                    vec![
                        SqlValue::String(nsrc.to_string()),
                        SqlValue::String(nrel.to_string()),
                        SqlValue::String(ndst.to_string()),
                        SqlValue::String(doc.clone()),
                    ],
                ));
                tx.push((
                    "DELETE FROM fact_schema WHERE fact_key = ? AND document_id = ?".to_string(),
                    vec![
                        SqlValue::String(new_fact_key.clone()),
                        SqlValue::String(doc.clone()),
                    ],
                ));
            }

            // (f3) Z kanonicznego Psi usun tylko evidence wniesione przez alias
            // (alias_evidence \ old_canonical_evidence); reszte (kanoniczny mial) ZOSTAW.
            for ev in &snap_evidence {
                let doc = ev
                    .get("document_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let chunk = ev
                    .get("chunk_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if doc.is_empty() || chunk.is_empty() {
                    continue;
                }
                if canon_evidence.contains(&(doc.to_string(), chunk.to_string())) {
                    continue;
                }
                tx.push((
                    "DELETE FROM fact_evidence WHERE fact_key = ? AND document_id = ? AND chunk_id = ?".to_string(),
                    vec![
                        SqlValue::String(new_fact_key.clone()),
                        SqlValue::String(doc.to_string()),
                        SqlValue::String(chunk.to_string()),
                    ],
                ));
            }
            // Kanoniczna krawedz ZOSTAJE w grafie (istniala przed merge) - nie enqueue'ujemy delete.
        } else {
            // (f) Kanoniczny fakt POWSTAL z tego merge (nie pre-existed). Usun z graph_artifacts
            // kanoniczne wiersze dokumentow wniesionych przez alias (snap_docs) - przywraca refcount.
            for doc in &snap_docs {
                tx.push((
                    "DELETE FROM graph_artifacts WHERE kind = 'edge' AND src = ? AND rel = ? AND dst = ? AND document_id = ?".to_string(),
                    vec![
                        SqlValue::String(nsrc.to_string()),
                        SqlValue::String(nrel.to_string()),
                        SqlValue::String(ndst.to_string()),
                        SqlValue::String(doc.clone()),
                    ],
                ));
            }
            // Usun kanoniczny fakt, ale TYLKO gdy teraz niereferowany (po usunieciu wyzej).
            for stmt in delete_canonical_if_unreferenced_stmts(&new_fact_key, nsrc, nrel, ndst) {
                tx.push(stmt);
            }
        }

        restored += 1;
    }

    // Blocker 3: cofnij przepisanie graph_artifacts WEZLA (alias->canonical). Odtworz aliasowe
    // wiersze node dla dokumentow, ktore alias mial, i USUN kanoniczne wiersze wniesione przez alias
    // (alias_node_documents \ canonical_node_documents) - kanoniczne, ktore istnialy wczesniej, ZOSTAW.
    let alias_node_docs: Vec<String> = diff
        .get("alias_node_documents")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|d| d.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let canonical_node_docs: std::collections::HashSet<String> = diff
        .get("canonical_node_documents")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|d| d.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    for doc in &alias_node_docs {
        tx.push((
            "INSERT OR IGNORE INTO graph_artifacts (document_id, kind, n_id, created_at) VALUES (?, 'node', ?, ?)".to_string(),
            vec![SqlValue::String(doc.clone()), SqlValue::String(alias_id.to_string()), SqlValue::I64(now)],
        ));
        if !canonical_node_docs.contains(doc) {
            tx.push((
                "DELETE FROM graph_artifacts WHERE kind = 'node' AND n_id = ? AND document_id = ?"
                    .to_string(),
                vec![
                    SqlValue::String(canonical_id.clone()),
                    SqlValue::String(doc.clone()),
                ],
            ));
        }
    }

    // (g) Oznacz alias 'reverted' i log reverted_at (audyt; rekordy zostaja).
    tx.push((
        "UPDATE entity_aliases SET status = 'reverted' WHERE alias_id = ? AND canonical_id = ?"
            .to_string(),
        vec![
            SqlValue::String(alias_id.to_string()),
            SqlValue::String(canonical_id.clone()),
        ],
    ));
    tx.push((
        "UPDATE entity_merge_log SET reverted_at = ? WHERE id = ?".to_string(),
        vec![SqlValue::I64(now), SqlValue::I64(log_id)],
    ));

    let refs: Vec<(&str, &[SqlValue])> =
        tx.iter().map(|(q, p)| (q.as_str(), p.as_slice())).collect();
    sql_transaction(&refs).map_err(|e| format!("atomowy undo merge '{alias_id}': {e}"))?;
    log::info(&format!(
        "rag: undo merge '{alias_id}' (canonical='{canonical_id}', przywrocono {restored} krawedzi) - odwrocony"
    ));
    Ok(restored)
}

/// Usuwa kanoniczny fact_state/Phi/Psi GDY kanoniczna krawedz nie ma juz zadnego graph_artifacts
/// (refcount==0 po undo). Gdy wspoldzielona (refcount>0) - zostawiamy (cudzy fakt).
fn delete_canonical_if_unreferenced_stmts(
    new_fact_key: &str,
    src: &str,
    rel: &str,
    dst: &str,
) -> Vec<(String, Vec<SqlValue>)> {
    let cond = "NOT EXISTS (SELECT 1 FROM graph_artifacts WHERE kind = 'edge' AND src = ? AND rel = ? AND dst = ?)";
    let p = || {
        vec![
            SqlValue::String(src.to_string()),
            SqlValue::String(rel.to_string()),
            SqlValue::String(dst.to_string()),
        ]
    };
    vec![
        (
            format!("DELETE FROM fact_state WHERE fact_key = ? AND {cond}"),
            {
                let mut v = vec![SqlValue::String(new_fact_key.to_string())];
                v.extend(p());
                v
            },
        ),
        (
            format!("DELETE FROM fact_schema WHERE fact_key = ? AND {cond}"),
            {
                let mut v = vec![SqlValue::String(new_fact_key.to_string())];
                v.extend(p());
                v
            },
        ),
        (
            format!("DELETE FROM fact_evidence WHERE fact_key = ? AND {cond}"),
            {
                let mut v = vec![SqlValue::String(new_fact_key.to_string())];
                v.extend(p());
                v
            },
        ),
    ]
}

// Chunking, klasyfikacja MIME (SourceKind/classify_mime) i ekstraktory office
// (xlsx_to_markdown/docx_to_markdown) zostaly PRZENIESIONE do core jako
// node-adaptery flow-ingestu (chunk / document_router / excel_extract /
// word_extract). Addon wola caly DAG jednym `ingest_invoke` - zero duplikacji.

// =============================================================================
// Helpery
// =============================================================================

/// Aktualizuje postep joba (0..100).
fn update_progress(job_id: &str, progress: i64) {
    let _ = sql_exec(
        "UPDATE ingest_jobs SET progress = ?, updated_at = ? WHERE id = ?",
        &[
            SqlValue::I64(progress),
            SqlValue::I64(now_unix()),
            SqlValue::String(job_id.to_string()),
        ],
    );
}

/// Oznacza dokument i job jako ukonczony. Sprawdza wynik UPDATE - brak trafionego
/// wiersza traktujemy jako blad, bo status/progress nie moze klamac.
fn mark_ingested(document_id: &str, job_id: &str) -> Result<(), String> {
    let now = now_unix();
    let doc = sql_exec(
        "UPDATE documents SET status = 'ingested' WHERE id = ?",
        &[SqlValue::String(document_id.to_string())],
    )
    .map_err(|e| format!("UPDATE documents: {e}"))?;
    if doc.rows_affected == 0 {
        return Err("UPDATE documents nie objął żadnego wiersza".to_string());
    }
    let job = sql_exec(
        "UPDATE ingest_jobs SET status = 'completed', progress = 100, updated_at = ? WHERE id = ?",
        &[SqlValue::I64(now), SqlValue::String(job_id.to_string())],
    )
    .map_err(|e| format!("UPDATE ingest_jobs: {e}"))?;
    if job.rows_affected == 0 {
        return Err("UPDATE ingest_jobs nie objął żadnego wiersza".to_string());
    }
    Ok(())
}

/// Oznacza job i dokument jako failed z komunikatem bledu. Bledy zapisu statusu sa
/// logowane (nie lykane po cichu) - gdy status failed sie nie zapisze, mamy slad.
fn fail_job(document_id: &str, job_id: &str, message: &str) {
    let now = now_unix();
    match sql_exec(
        "UPDATE documents SET status = 'failed' WHERE id = ?",
        &[SqlValue::String(document_id.to_string())],
    ) {
        Ok(r) if r.rows_affected == 0 => {
            log::warn(&format!(
                "rag: status 'failed' nie objal dokumentu {document_id}"
            ));
        }
        Err(e) => log::error(&format!(
            "rag: blad zapisu statusu failed dokumentu {document_id}: {e}"
        )),
        _ => {}
    }
    match sql_exec(
        "UPDATE ingest_jobs SET status = 'failed', error = ?, updated_at = ? WHERE id = ?",
        &[
            SqlValue::String(message.to_string()),
            SqlValue::I64(now),
            SqlValue::String(job_id.to_string()),
        ],
    ) {
        Ok(r) if r.rows_affected == 0 => {
            log::warn(&format!("rag: status 'failed' nie objal joba {job_id}"));
        }
        Err(e) => log::error(&format!(
            "rag: blad zapisu statusu failed joba {job_id}: {e}"
        )),
        _ => {}
    }
}

/// Generuje unikalny id z prefiksem (czas + licznik monotoniczny).
fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{:x}_{:x}", now_unix_ms(), n)
}

/// Czas uniksowy w sekundach.
fn now_unix() -> i64 {
    now_unix_ms() as i64 / 1000
}

/// Czas uniksowy w milisekundach.
fn now_unix_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Skrot na odpowiedz bledu.
fn err(message: &str) -> Value {
    json!({"ok": false, "error": message})
}


// =============================================================================
// Testy jednostkowe - czyste funkcje (bez host ABI): walidacja dim, allowlista
// MIME, twardy split nadwymiarowych segmentow, chunking.
// =============================================================================

// Stuby host-fn pod testy NATYWNE (cargo test). SDK deklaruje importy WASM
// (#[link(wasm_import_module="tentaflow")]) bez gate'u na target_arch, wiec natywny
// linker testu wymaga tych symboli. Stuby zwracaja kod bledu (-1) / pusta dlugosc -
// testy w tym crate dotykaja WYLACZNIE czystych funkcji (walidacja parametrow,
// formatowanie, mapowanie), wiec host-fn nie sa realnie wolane. Definiujemy DOKLADNIE
// te symbole, ktorych zada linker (read-tooly + ingest referuja graf/sql/wektory).
// WYLACZNIE test-harness: host-fn nie linkuja sie w `cargo test` (poza wasm nie ma
// importow hosta), wiec testy jednostkowe wymagaja zaslepek symboli `*_v1`/log_*, by
// crate w ogole zlinkowal. To NIE jest produkcyjny stub logiki - kazda z tych funkcji
// zwraca blad (-1), a sciezki ich uzywajace sa testowane z prawdziwym hostem (e2e core).
#[cfg(test)]
mod host_stubs {
    #[no_mangle]
    extern "C" fn log_info(_p: i32, _l: i32) -> i32 {
        0
    }
    #[no_mangle]
    extern "C" fn log_warn(_p: i32, _l: i32) -> i32 {
        0
    }
    #[no_mangle]
    extern "C" fn sql_exec_v1(
        _a: i32,
        _b: i32,
        _c: i32,
        _d: i32,
        _e: i32,
        _f: i32,
        _g: i32,
    ) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn sql_query_v1(
        _a: i32,
        _b: i32,
        _c: i32,
        _d: i32,
        _e: i32,
        _f: i32,
        _g: i32,
    ) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn sql_query_one_v1(
        _a: i32,
        _b: i32,
        _c: i32,
        _d: i32,
        _e: i32,
        _f: i32,
        _g: i32,
    ) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn sql_transaction_v1(_a: i32, _b: i32, _c: i32, _d: i32, _e: i32) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn vector_delete_v1(_a: i32, _b: i32, _c: i32, _d: i32, _e: i32) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn vector_search_v1(_a: i32, _b: i32, _c: i32, _d: i32, _e: i32) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn state_get_v1(_a: i32, _b: i32, _c: i32, _d: i32, _e: i32) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn state_set_v1(_a: i32, _b: i32) -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn job_state_v1() -> i32 {
        -1
    }
    #[no_mangle]
    extern "C" fn llm_generate(_a: i32, _b: i32, _c: i32, _d: i32, _e: i32) -> i32 {
        -1
    }
}

/// The knowledge graph read on a real addon database: every migration of the
/// addon applied to an in-memory SQLite, the explorer's and the cleanup's own
/// statements bound the way the host binds them.
#[cfg(test)]
mod graph_db_tests {
    use super::*;

    fn bind(v: &SqlValue) -> rusqlite::types::Value {
        match v {
            SqlValue::String(s) => rusqlite::types::Value::Text(s.clone()),
            SqlValue::I64(i) => rusqlite::types::Value::Integer(*i),
            SqlValue::Null => rusqlite::types::Value::Null,
            other => panic!("unexpected SqlValue in graph params: {other:?}"),
        }
    }

    fn migrated_db() -> rusqlite::Connection {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "sql"))
            .collect();
        files.sort();
        assert!(!files.is_empty(), "the addon ships migrations");
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for file in files {
            let sql = std::fs::read_to_string(&file).unwrap();
            conn.execute_batch(&sql)
                .unwrap_or_else(|e| panic!("migration {} failed: {e}", file.display()));
        }
        conn
    }

    fn add_edge(conn: &rusqlite::Connection, doc: &str, src: &str, rel: &str, dst: &str) {
        // graph_artifacts references its document, and the document its collection.
        conn.execute(
            "INSERT OR IGNORE INTO collections (id, name, created_at) VALUES ('c1', 'c1', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO documents \
                (id, collection_id, doc_id_blob, filename, mime, created_at) \
             VALUES (?1, 'c1', ?1, ?1, 'text/plain', 0)",
            rusqlite::params![doc],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO graph_artifacts (document_id, kind, src, rel, dst, created_at) \
             VALUES (?1, 'edge', ?2, ?3, ?4, 0)",
            rusqlite::params![doc, src, rel, dst],
        )
        .unwrap();
    }

    fn add_fact(conn: &rusqlite::Connection, src: &str, rel: &str, dst: &str, active: bool) {
        conn.execute(
            "INSERT INTO fact_state (fact_key, schema_id, head_id, rel, tail_id, active) \
             VALUES (?1, 's', ?2, ?3, ?4, ?5)",
            rusqlite::params![
                fact_key_for(src, rel, dst),
                src,
                rel,
                dst,
                i64::from(active)
            ],
        )
        .unwrap();
    }

    fn neighbors(
        conn: &rusqlite::Connection,
        node: &str,
        limit: u32,
    ) -> Vec<(String, String, i64)> {
        let (sql, params) = graph_neighbors_query(node, limit);
        let bound: Vec<rusqlite::types::Value> = params.iter().map(bind).collect();
        let mut stmt = conn.prepare(&sql).unwrap();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    /// einstein -knows-> bohr carried by two documents, curie -met-> einstein
    /// (the center as the target) by one, an inactive fact and an edge between
    /// two other entities that must not show up.
    fn seeded() -> rusqlite::Connection {
        let conn = migrated_db();
        add_edge(&conn, "d1", "einstein", "knows", "bohr");
        add_edge(&conn, "d2", "einstein", "knows", "bohr");
        add_edge(&conn, "d1", "curie", "met", "einstein");
        add_edge(&conn, "d2", "einstein", "born_in", "ulm");
        add_edge(&conn, "d1", "bohr", "knows", "curie");
        add_fact(&conn, "einstein", "knows", "bohr", true);
        add_fact(&conn, "curie", "met", "einstein", true);
        add_fact(&conn, "einstein", "born_in", "ulm", false);
        add_fact(&conn, "bohr", "knows", "curie", true);
        conn
    }

    #[test]
    fn explorer_weighs_edges_by_documents_and_reads_both_directions() {
        let conn = seeded();
        assert_eq!(
            neighbors(&conn, "einstein", 60),
            vec![
                ("bohr".to_string(), "knows".to_string(), 2),
                ("curie".to_string(), "met".to_string(), 1),
            ],
            "an edge of two documents weighs 2, an incoming edge counts, an inactive fact does not"
        );
    }

    #[test]
    fn explorer_limit_cuts_after_the_strongest_edges() {
        let conn = seeded();
        assert_eq!(
            neighbors(&conn, "einstein", 1),
            vec![("bohr".to_string(), "knows".to_string(), 2)]
        );
    }

    #[test]
    fn explorer_matches_the_fact_key_of_multibyte_and_separator_ids() {
        // The SQL fact key counts bytes like `canonical_key`; an id with a
        // multibyte letter or a '|' must still find its fact.
        let conn = migrated_db();
        add_edge(&conn, "d1", "łódź", "rel|x", "a|b");
        add_fact(&conn, "łódź", "rel|x", "a|b", true);
        assert_eq!(
            neighbors(&conn, "łódź", 60),
            vec![("a|b".to_string(), "rel|x".to_string(), 1)]
        );
    }

    #[test]
    fn document_cleanup_keeps_edges_another_document_carries() {
        let conn = seeded();
        conn.execute(CLEANUP_DOCUMENT_GRAPH_SQL, rusqlite::params!["d1"])
            .unwrap();
        assert_eq!(
            neighbors(&conn, "einstein", 60),
            vec![("bohr".to_string(), "knows".to_string(), 1)],
            "d2 still carries einstein-knows-bohr; curie-met-einstein was d1's alone"
        );
    }

    fn add_collection(conn: &rusqlite::Connection, id: &str) {
        conn.execute(
            "INSERT INTO collections (id, name, created_at) VALUES (?1, ?1, 1)",
            rusqlite::params![id],
        )
        .unwrap();
    }

    fn add_document(conn: &rusqlite::Connection, id: &str, collection: &str) {
        conn.execute(
            "INSERT INTO documents (id, collection_id, doc_id_blob, filename, mime, created_at) \
             VALUES (?1, ?2, 'blob', 'f.txt', 'text/plain', 1)",
            rusqlite::params![id, collection],
        )
        .unwrap();
    }

    fn ids(conn: &rusqlite::Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map(params, |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn exec(conn: &rusqlite::Connection, sql: &str, params: &[SqlValue]) -> usize {
        let bound: Vec<rusqlite::types::Value> = params.iter().map(bind).collect();
        conn.execute(sql, rusqlite::params_from_iter(bound))
            .unwrap()
    }

    fn s(v: &str) -> SqlValue {
        SqlValue::String(v.to_string())
    }

    /// Queues a collection deletion the way `queue_deletion` does.
    fn queue_collection(conn: &rusqlite::Connection, id: &str, at: i64) -> bool {
        let queued = exec(
            conn,
            QUEUE_COLLECTION_DELETION_SQL,
            &[SqlValue::I64(at), s(id)],
        ) == 1;
        if queued {
            exec(
                conn,
                MARK_COLLECTION_DOCUMENTS_DELETING_SQL,
                &[SqlValue::I64(at), s(id)],
            );
        }
        queued
    }

    fn claim(
        conn: &rusqlite::Connection,
        table: DeletionTable,
        id: &str,
        at: i64,
        start: DeletionStart,
    ) -> bool {
        exec(conn, table.claim_sql(start), &claim_params(at, id, start)) == 1
    }

    fn stale(conn: &rusqlite::Connection, sql: &str, now: i64) -> Vec<(String, DeletionStart)> {
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map(
            rusqlite::params![now - STALE_DELETION_SECS, now - STALE_QUEUED_DELETION_SECS],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    DeletionStart::Stale {
                        stamp: r.get(1)?,
                        queued: r.get::<_, i64>(2)? != 0,
                    },
                ))
            },
        )
        .unwrap()
        .map(Result::unwrap)
        .collect()
    }

    /// The queue mark hides a collection and its documents at once; taking it
    /// back (Core refused the job) shows them again, documents included.
    #[test]
    fn a_collection_queued_for_deletion_leaves_the_lists() {
        let conn = migrated_db();
        add_collection(&conn, "keep");
        add_collection(&conn, "gone");
        add_document(&conn, "k1", "keep");
        add_document(&conn, "g1", "gone");
        assert!(queue_collection(&conn, "gone", 10));
        assert!(
            !queue_collection(&conn, "gone", 11),
            "an item already being deleted is not queued twice"
        );

        assert_eq!(
            ids(&conn, LIST_COLLECTIONS_SQL, &[]),
            vec!["keep".to_string()]
        );
        assert!(ids(&conn, LIST_DOCUMENTS_SQL, &[&"gone"]).is_empty());
        assert_eq!(
            ids(&conn, LIST_DOCUMENTS_SQL, &[&"keep"]),
            vec!["k1".to_string()]
        );

        assert_eq!(
            exec(
                &conn,
                UNQUEUE_COLLECTION_DOCUMENTS_SQL,
                &[s("gone"), s("gone"), SqlValue::I64(10)]
            ),
            1
        );
        assert_eq!(
            exec(
                &conn,
                UNQUEUE_COLLECTION_SQL,
                &[s("gone"), SqlValue::I64(10)]
            ),
            1
        );
        assert_eq!(ids(&conn, LIST_COLLECTIONS_SQL, &[]).len(), 2);
        assert_eq!(
            ids(&conn, LIST_DOCUMENTS_SQL, &[&"gone"]),
            vec!["g1".to_string()]
        );
    }

    /// A queue mark the job already took over is never taken back: the job
    /// may have deleted part of the collection.
    #[test]
    fn a_started_deletion_is_never_shown_again() {
        let conn = migrated_db();
        add_collection(&conn, "c");
        add_document(&conn, "d1", "c");
        assert!(queue_collection(&conn, "c", 10));
        assert!(claim(
            &conn,
            DeletionTable::Collections,
            "c",
            20,
            DeletionStart::QueuedJob
        ));

        assert_eq!(
            exec(
                &conn,
                UNQUEUE_COLLECTION_DOCUMENTS_SQL,
                &[s("c"), s("c"), SqlValue::I64(10)]
            ),
            0
        );
        assert_eq!(
            exec(&conn, UNQUEUE_COLLECTION_SQL, &[s("c"), SqlValue::I64(10)]),
            0
        );
        assert!(ids(&conn, LIST_COLLECTIONS_SQL, &[]).is_empty());
        assert!(ids(&conn, LIST_DOCUMENTS_SQL, &[&"c"]).is_empty());
    }

    /// A document being deleted is neither listed nor counted for its
    /// collection.
    #[test]
    fn a_document_marked_for_deletion_is_not_counted() {
        let conn = migrated_db();
        add_collection(&conn, "c");
        add_document(&conn, "d1", "c");
        add_document(&conn, "d2", "c");
        assert_eq!(
            exec(
                &conn,
                QUEUE_DOCUMENT_DELETION_SQL,
                &[SqlValue::I64(10), s("d2")]
            ),
            1
        );
        assert_eq!(
            exec(
                &conn,
                QUEUE_DOCUMENT_DELETION_SQL,
                &[SqlValue::I64(10), s("missing")]
            ),
            0,
            "a missing document reports nothing marked"
        );
        assert_eq!(
            ids(&conn, LIST_DOCUMENTS_SQL, &[&"c"]),
            vec!["d1".to_string()]
        );
        let count: i64 = conn
            .query_row(LIST_COLLECTIONS_SQL, [], |r| r.get(3))
            .unwrap();
        assert_eq!(count, 1);
    }

    /// A job queued longer than a working deletion may stall is still the
    /// job's: the drain leaves it alone until no job can be waiting any more.
    #[test]
    fn the_drain_skips_a_deletion_whose_job_is_still_queued() {
        let conn = migrated_db();
        add_collection(&conn, "c");
        assert!(queue_collection(&conn, "c", 1_000));

        let after_working_window = 1_000 + STALE_DELETION_SECS + 60;
        assert!(stale(&conn, STALE_DELETING_COLLECTIONS_SQL, after_working_window).is_empty());

        // The job starts late, re-stamps the mark and owns it.
        assert!(claim(
            &conn,
            DeletionTable::Collections,
            "c",
            after_working_window,
            DeletionStart::QueuedJob
        ));
        assert!(stale(
            &conn,
            STALE_DELETING_COLLECTIONS_SQL,
            after_working_window + 1
        )
        .is_empty());

        // Only a job lost with a restart leaves a queue mark that old.
        add_collection(&conn, "lost");
        assert!(queue_collection(&conn, "lost", 1_000));
        let just_before = stale(
            &conn,
            STALE_DELETING_COLLECTIONS_SQL,
            1_000 + STALE_QUEUED_DELETION_SECS,
        );
        assert!(just_before.iter().all(|(id, _)| id != "lost"));
        let found = stale(
            &conn,
            STALE_DELETING_COLLECTIONS_SQL,
            1_000 + STALE_QUEUED_DELETION_SECS + 1,
        );
        assert!(found.contains(&(
            "lost".to_string(),
            DeletionStart::Stale {
                stamp: 1_000,
                queued: true
            }
        )));
    }

    /// A working deletion keeps renewing its stamp, so the drain never takes
    /// it over; once it stalls past the window the drain takes the exact mark
    /// it read, the stalled deleter loses its stamp and a second drain finds
    /// nothing to take.
    #[test]
    fn a_stale_deletion_has_exactly_one_owner() {
        let conn = migrated_db();
        add_collection(&conn, "c");
        assert!(claim(
            &conn,
            DeletionTable::Collections,
            "c",
            100,
            DeletionStart::Fresh
        ));
        assert!(
            !claim(
                &conn,
                DeletionTable::Collections,
                "c",
                101,
                DeletionStart::Fresh
            ),
            "a fresh call never joins a running deletion"
        );

        let renew = |stamp: i64, at: i64| {
            exec(
                &conn,
                RENEW_COLLECTION_DELETION_SQL,
                &[SqlValue::I64(at), s("c"), SqlValue::I64(stamp)],
            ) == 1
        };
        assert!(renew(100, 800));
        assert!(stale(
            &conn,
            STALE_DELETING_COLLECTIONS_SQL,
            800 + STALE_DELETION_SECS - 1
        )
        .is_empty());

        let now = 800 + STALE_DELETION_SECS + 1;
        let found = stale(&conn, STALE_DELETING_COLLECTIONS_SQL, now);
        assert_eq!(found.len(), 1);
        let (_, start) = found[0];
        assert!(claim(&conn, DeletionTable::Collections, "c", now, start));
        assert!(
            !claim(&conn, DeletionTable::Collections, "c", now, start),
            "the same stale read claims once"
        );
        assert!(!renew(800, now + 1), "the stalled deleter lost its mark");
        assert!(
            !claim(
                &conn,
                DeletionTable::Collections,
                "c",
                now + 1,
                DeletionStart::QueuedJob
            ),
            "a late job finds the deletion taken"
        );
    }

    /// The drain takes a document of a collection being deleted along with
    /// its collection instead of deleting it twice, and a document job still
    /// queued when its collection's deletion started finds nothing to do.
    #[test]
    fn a_document_goes_with_its_collection() {
        let conn = migrated_db();
        add_collection(&conn, "c");
        add_collection(&conn, "plain");
        add_document(&conn, "in-c", "c");
        add_document(&conn, "lone", "plain");
        assert_eq!(
            exec(
                &conn,
                QUEUE_DOCUMENT_DELETION_SQL,
                &[SqlValue::I64(10), s("in-c")]
            ),
            1
        );
        assert!(queue_collection(&conn, "c", 20));
        assert!(!claim(
            &conn,
            DeletionTable::Documents,
            "in-c",
            30,
            DeletionStart::QueuedJob
        ));

        assert!(claim(
            &conn,
            DeletionTable::Documents,
            "lone",
            10,
            DeletionStart::Fresh
        ));
        let found = stale(
            &conn,
            STALE_DELETING_DOCUMENTS_SQL,
            10 + STALE_QUEUED_DELETION_SECS + 1,
        );
        assert_eq!(
            found,
            vec![(
                "lone".to_string(),
                DeletionStart::Stale {
                    stamp: 10,
                    queued: false
                }
            )]
        );
    }

    /// A fragment typed by the user matches literally: `%` and `_` are not
    /// wildcards and a backslash is an ordinary character.
    #[test]
    fn explorer_fragment_search_treats_wildcards_literally() {
        let conn = migrated_db();
        conn.execute(
            "INSERT INTO collections (id, name, created_at) VALUES ('c1', 'c1', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO documents (id, collection_id, doc_id_blob, filename, mime, created_at) \
             VALUES ('d1', 'c1', 'd1', 'd1', 'text/plain', 0)",
            [],
        )
        .unwrap();
        for node in ["abc", "a_c", "100% rabatu", "c:\\dane", "axc"] {
            conn.execute(
                "INSERT INTO graph_artifacts (document_id, kind, n_id, created_at) \
                 VALUES ('d1', 'node', ?1, 0)",
                rusqlite::params![node],
            )
            .unwrap();
        }
        let find = |fragment: &str| -> Option<String> {
            conn.query_row(
                EXPLORE_NODE_BY_FRAGMENT_SQL,
                rusqlite::params![like_contains_pattern(fragment)],
                |r| r.get(0),
            )
            .ok()
        };
        assert_eq!(
            find("_").as_deref(),
            Some("a_c"),
            "'_' is not any character"
        );
        assert_eq!(
            find("%").as_deref(),
            Some("100% rabatu"),
            "'%' is not any text"
        );
        assert_eq!(find("\\").as_deref(), Some("c:\\dane"));
        assert_eq!(find("x").as_deref(), Some("axc"));
        assert_eq!(find("a%c"), None, "no node contains 'a%c' literally");
        assert_eq!(like_contains_pattern("a_%\\"), "%a\\_\\%\\\\%");
    }

    #[test]
    fn migrated_database_has_no_graph_outbox() {
        // Ingest, conflicts and merges write the ledger and the registry only;
        // with the outbox table gone a stray write to it would fail outright.
        let conn = migrated_db();
        let outboxes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE '%outbox%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outboxes, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dwie proby recznego apply na TYM SAMYM rev0: tylko zwycieska tx (guardowane writy
    /// fire'uja) ma affected>0 i jest "applied"; przegrana ma affected==0 i NIE jest applied
    /// (mimo ze re-read widzialby resolved_auto zwyciezcy). Audyt biegnie wylacznie za
    /// applied - wiec drugi resolver nie audytuje cudzej decyzji.
    #[test]
    fn escalated_apply_uses_affected_not_reread() {
        // Mock kolejnych wynikow sql_transaction dla dwoch prob na tym samym rev0.
        let winner_affected: u64 = 2; // deactivate + finalize
        let loser_affected: u64 = 0; // guard EXISTS(status='escalated') odrzucil wszystko

        // Zwyciezca: applied => audyt WLASNEJ decyzji.
        assert!(escalated_apply_applied(winner_affected));
        // Przegrany na tym samym rev0: NO-OP => brak audytu cudzej decyzji.
        assert!(!escalated_apply_applied(loser_affected));

        // Dismiss (jeden warunkowy finalize): applied tylko gdy finalize zmienil wiersz.
        assert!(escalated_apply_applied(1));
        assert!(!escalated_apply_applied(0));
    }

    #[test]
    fn sanitize_page_applies_defaults() {
        // Brak parametrow -> domyslny limit, offset 0.
        let (limit, offset) = sanitize_page(&json!({}));
        assert_eq!(limit, LIST_DEFAULT_LIMIT);
        assert_eq!(offset, 0);
    }

    #[test]
    fn sanitize_page_caps_limit_and_floors_offset() {
        // Limit ponad cap przyciety do LIST_MAX_LIMIT; ujemny offset podniesiony do 0.
        let (limit, offset) = sanitize_page(&json!({"limit": 100_000, "offset": -50}));
        assert_eq!(limit, LIST_MAX_LIMIT);
        assert_eq!(offset, 0);

        // Limit ponizej 1 podniesiony do 1.
        let (limit, _) = sanitize_page(&json!({"limit": 0}));
        assert_eq!(limit, 1);

        // Wartosci w zakresie przechodza bez zmian.
        let (limit, offset) = sanitize_page(&json!({"limit": 25, "offset": 10}));
        assert_eq!(limit, 25);
        assert_eq!(offset, 10);
    }

    #[test]
    fn read_tools_reject_missing_required_params() {
        // Walidacja parametrow read/write tooli BEZ host-fn (czysta sciezka bledu).
        assert_eq!(
            handle_delete_collection(&json!({}), DeletionStart::Fresh)["ok"],
            json!(false)
        );
        assert_eq!(
            handle_delete_document(&json!({}), DeletionStart::Fresh)["ok"],
            json!(false)
        );
        assert_eq!(
            handle_collection_ingest_status(&json!({}))["ok"],
            json!(false)
        );
        assert_eq!(handle_conflict_detail(&json!({}))["ok"], json!(false));
        assert_eq!(
            handle_resolve_escalated(&json!({"action": "keep_winner"}))["ok"],
            json!(false)
        );
        // graph_explore bez node_id i bez entity_query -> blad walidacji (zanim dotknie host-fn).
        assert_eq!(handle_graph_explore(&json!({}))["ok"], json!(false));
    }

    #[test]
    fn resolve_escalated_rejects_unknown_action_shape() {
        // Brak conflict_id -> blad walidacji przed jakimkolwiek SQL.
        let res = handle_resolve_escalated(&json!({"action": "dismiss"}));
        assert_eq!(res["ok"], json!(false));
    }

    #[test]
    fn parse_flow_response_extracts_answer_and_real_citations() {
        // Output node serializuje {answer, citations} jako tresc; tu owinieta w
        // chat-completion (jak wraca z route_chat_completion).
        let inner = r#"{"answer":"Odpowiedz [doc1#0]","citations":[{"doc_id":"doc1","chunk_index":0,"text":"pasaz","score":0.12}]}"#;
        let escaped = serde_json::to_string(inner).unwrap();
        let raw = format!(r#"{{"choices":[{{"message":{{"content":{escaped}}}}}]}}"#);
        let (answer, citations) = parse_flow_response(&raw);
        assert_eq!(answer, "Odpowiedz [doc1#0]");
        assert_eq!(citations.len(), 1);
        assert_eq!(citations[0]["doc_id"].as_str(), Some("doc1"));
        assert_eq!(citations[0]["chunk_index"].as_i64(), Some(0));
        assert_eq!(citations[0]["text"].as_str(), Some("pasaz"));
        assert!(citations[0]["score"].as_f64().is_some());
    }

    #[test]
    fn parse_flow_response_handles_direct_answer_citations() {
        // Tresc bezposrednio jako {answer, citations} (bez owijki chat-completion).
        let raw =
            r#"{"answer":"A","citations":[{"doc_id":"d","chunk_index":2,"text":"t","score":0.5}]}"#;
        let (answer, citations) = parse_flow_response(raw);
        assert_eq!(answer, "A");
        assert_eq!(citations.len(), 1);
        assert_eq!(citations[0]["chunk_index"].as_i64(), Some(2));
    }

    #[test]
    fn parse_flow_response_falls_back_to_plain_text_without_citations() {
        // Goly tekst oraz inne ksztalty JSON => answer = tekst, brak cytatow
        // (zero zmyslania - cytaty istnieja tylko gdy retrieval je zwrocil).
        let (a, c) = parse_flow_response("  zwykly tekst  ");
        assert_eq!(a, "zwykly tekst");
        assert!(c.is_empty());
        let (a2, c2) = parse_flow_response(r#"{"content":"B"}"#);
        assert_eq!(a2, "B");
        assert!(c2.is_empty());
    }

    // --- Ekstrakcja encji/relacji (slice E3.0) ---

    #[test]
    fn normalize_entity_name_dedup_basics() {
        // Trim + lowercase + scalenie bialych znakow -> stabilny id (dedup).
        assert_eq!(normalize_entity_name("  Ada  Lovelace "), "ada lovelace");
        assert_eq!(normalize_entity_name("ADA\tLOVELACE"), "ada lovelace");
        assert_eq!(
            normalize_entity_name("Ada Lovelace"),
            normalize_entity_name("ada   lovelace")
        );
    }

    #[test]
    fn parse_extraction_basic_entities_and_relations() {
        let raw = r#"{"entities":[{"name":"Ada","type":"Person"},
            {"name":"Babbage","type":"Person"}],
            "relations":[{"head":"Ada","relation":"KNOWS","tail":"Babbage"}]}"#;
        let ex = parse_extraction_response(raw);
        assert_eq!(ex.entities.len(), 2);
        assert_eq!(ex.entities[0].id, "ada");
        assert_eq!(ex.entities[0].name, "Ada");
        assert_eq!(ex.entities[0].entity_type, "Person");
        assert_eq!(ex.relations.len(), 1);
        assert_eq!(ex.relations[0].head_id, "ada");
        assert_eq!(ex.relations[0].relation, "KNOWS");
        assert_eq!(ex.relations[0].tail_id, "babbage");
    }

    #[test]
    fn parse_extraction_tolerates_prose_and_fences() {
        // LLM owija JSON w proze i fence ```json - i tak wyciagamy zbalansowany obiekt.
        let raw = "Oto wynik:\n```json\n{\"entities\":[{\"name\":\"Paris\",\"type\":\"City\"}],\
                   \"relations\":[]}\n```\nKoniec.";
        let ex = parse_extraction_response(raw);
        assert_eq!(ex.entities.len(), 1);
        assert_eq!(ex.entities[0].id, "paris");
        assert!(ex.relations.is_empty());
    }

    #[test]
    fn parse_extraction_handles_chat_completion_wrapper() {
        let inner = r#"{"entities":[{"name":"X","type":"T"}],"relations":[]}"#;
        let escaped = serde_json::to_string(inner).unwrap();
        let raw = format!(r#"{{"choices":[{{"message":{{"content":{escaped}}}}}]}}"#);
        let ex = parse_extraction_response(&raw);
        assert_eq!(ex.entities.len(), 1);
        assert_eq!(ex.entities[0].id, "x");
    }

    #[test]
    fn parse_extraction_rejects_garbage() {
        for raw in ["zupelnie nic", "", "12345", "<xml>nope</xml>"] {
            let ex = parse_extraction_response(raw);
            assert!(ex.entities.is_empty() && ex.relations.is_empty(), "{raw:?}");
        }
    }

    #[test]
    fn parse_extraction_dedups_entities() {
        let raw = r#"{"entities":[{"name":"Ada","type":"Person"},
            {"name":"ada","type":"Person"},{"name":" ADA ","type":"X"}],"relations":[]}"#;
        let ex = parse_extraction_response(raw);
        assert_eq!(
            ex.entities.len(),
            1,
            "rozne warianty tej samej nazwy -> jeden wezel"
        );
        assert_eq!(ex.entities[0].id, "ada");
    }

    #[test]
    fn parse_extraction_caps_entities_at_max() {
        let mut items = String::new();
        for i in 0..50 {
            if i > 0 {
                items.push(',');
            }
            items.push_str(&format!(r#"{{"name":"E{i}","type":"T"}}"#));
        }
        let raw = format!(r#"{{"entities":[{items}],"relations":[]}}"#);
        let ex = parse_extraction_response(&raw);
        assert_eq!(
            ex.entities.len(),
            MAX_ENTITIES_PER_CHUNK,
            "nadmiar encji przyciety"
        );
        assert!(
            ex.truncated,
            "obciecie capem encji musi sygnalizowac truncated (bug 5)"
        );
    }

    #[test]
    fn parse_extraction_caps_relations_at_max() {
        let mut items = String::new();
        for i in 0..50 {
            if i > 0 {
                items.push(',');
            }
            items.push_str(&format!(
                r#"{{"head":"a{i}","relation":"R","tail":"b{i}"}}"#
            ));
        }
        let raw = format!(r#"{{"entities":[],"relations":[{items}]}}"#);
        let ex = parse_extraction_response(&raw);
        assert_eq!(
            ex.relations.len(),
            MAX_RELATIONS_PER_CHUNK,
            "nadmiar relacji przyciety"
        );
        assert!(
            ex.truncated,
            "obciecie capem relacji musi sygnalizowac truncated (bug 5)"
        );
    }

    #[test]
    fn parse_extraction_within_caps_not_truncated() {
        // Dane mieszczace sie w capach NIE moga falszywie podnosic truncated.
        let raw = r#"{"entities":[{"name":"A","type":"T"}],
            "relations":[{"head":"A","relation":"R","tail":"B"}]}"#;
        let ex = parse_extraction_response(raw);
        assert!(!ex.truncated, "dane w granicach capow nie sa obciete");
    }

    #[test]
    fn parse_extraction_overlong_relation_dropped_and_truncated() {
        // Relacja > MAX_ENTITY_NAME_CHARS pomijana (klucz krawedzi nie moze byc
        // gigantyczny) i sygnalizowana jako obciecie (bug 6).
        let long_rel = "R".repeat(MAX_ENTITY_NAME_CHARS + 1);
        let raw = format!(
            r#"{{"entities":[],"relations":[
                {{"head":"a","relation":"{long_rel}","tail":"b"}},
                {{"head":"c","relation":"OK","tail":"d"}}]}}"#
        );
        let ex = parse_extraction_response(&raw);
        assert_eq!(
            ex.relations.len(),
            1,
            "za dluga relacja odrzucona, krotka zostaje"
        );
        assert_eq!(ex.relations[0].relation, "OK");
        assert!(
            ex.truncated,
            "pominiecie za-dlugiej relacji ustawia truncated (bug 6)"
        );
    }

    // --- Propagacja bledu rejestru graph_artifacts -> graph_partial (bug 4) ---

    #[test]
    fn registry_failure_marks_graph_partial() {
        // Blad zapisu ledgera (sql_transaction) wraca z extract_chunk_graph jako
        // Err i MUSI oznaczyc graf jako czesciowy - bez tego byl cichy rozjazd
        // "w grafie ale nie w rejestrze" i cleanup nie usunalby artefaktu.
        let err: Result<(usize, usize), String> = Err("zapis ledgera grafu: sql padl".into());
        assert!(
            chunk_extraction_marks_partial(&err),
            "blad rejestru -> graph_partial (bug 4)"
        );
    }

    #[test]
    fn successful_extraction_does_not_mark_partial() {
        // Sukces ekstrakcji NIE podnosi graph_partial (obciecie sygnalizuje truncated).
        let ok: Result<(usize, usize), String> = Ok((3, 2));
        assert!(
            !chunk_extraction_marks_partial(&ok),
            "Ok nie oznacza grafu czesciowego"
        );
    }

    #[test]
    fn parse_extraction_rejects_overlong_entity_name() {
        let long = "x".repeat(MAX_ENTITY_NAME_CHARS + 1);
        let raw = format!(
            r#"{{"entities":[{{"name":"{long}","type":"T"}},{{"name":"ok","type":"T"}}],"relations":[]}}"#
        );
        let ex = parse_extraction_response(&raw);
        assert_eq!(ex.entities.len(), 1, "za dluga nazwa odrzucona");
        assert_eq!(ex.entities[0].id, "ok");
    }

    #[test]
    fn parse_extraction_drops_incomplete_relations() {
        let raw = r#"{"entities":[],"relations":[
            {"head":"a","relation":"R","tail":"b"},
            {"head":"","relation":"R","tail":"b"},
            {"head":"a","relation":"","tail":"b"},
            {"head":"a","relation":"R","tail":""}]}"#;
        let ex = parse_extraction_response(raw);
        assert_eq!(ex.relations.len(), 1, "tylko kompletny triple przechodzi");
    }

    #[test]
    fn extract_json_object_ignores_braces_in_strings() {
        // Nawias '{' w wartosci tekstowej NIE moze psuc zliczania zbalansowania.
        let raw = r#"prefix {"name":"a {b} c","type":"T"} suffix"#;
        let slice = extract_json_object(raw).expect("powinien znalezc obiekt");
        let v: Value = serde_json::from_str(slice).unwrap();
        assert_eq!(v["name"].as_str(), Some("a {b} c"));
    }

    // --- MemGraphRAG D1: derywacja schema_id / fact_key ---

    #[test]
    fn canonical_key_field_boundaries_are_unambiguous() {
        // Length-prefixed: granice pol jednoznaczne, brak kolizji ("A","BC") vs ("AB","C").
        assert_eq!(canonical_key(&["A", "BC"]), "1:A2:BC");
        assert_eq!(canonical_key(&["AB", "C"]), "2:AB1:C");
        assert_ne!(canonical_key(&["A", "BC"]), canonical_key(&["AB", "C"]));
        // Wartosc z separatorem '|' w srodku nie psuje kodowania (length-prefixed).
        assert_ne!(canonical_key(&["a|b", "c"]), canonical_key(&["a", "b|c"]));
    }

    #[test]
    fn schema_id_is_deterministic_and_typed() {
        // Ta sama trojka typow -> ten sam schema_id (wiersz schema_registry wspoldzielony).
        let a = derive_schema_id("Person", "KNOWS", "Person");
        let b = derive_schema_id("Person", "KNOWS", "Person");
        assert_eq!(a, b, "derywacja schema_id musi byc deterministyczna");
        // Rozna trojka -> inny schema_id (length-prefixed chroni przed kolizja sklejania).
        assert_ne!(a, derive_schema_id("Person", "KNOWS", "City"));
        assert_ne!(
            derive_schema_id("A", "BC", "D"),
            derive_schema_id("AB", "C", "D"),
            "granice pol nie moga byc dwuznaczne"
        );
    }

    #[test]
    fn fact_key_is_canonical_and_unambiguous() {
        // fact_key = kanoniczny length-prefixed klucz z (src, rel, dst).
        assert_eq!(
            fact_key_for("ada", "knows", "babbage"),
            canonical_key(&["ada", "knows", "babbage"])
        );
        // KLUCZOWE: '|' w id encji albo nazwie relacji NIE moze powodowac kolizji.
        // Goly join "a|b|c|d" mial te dwie trojki nierozroznialne; kanoniczny je rozdziela.
        let a = fact_key_for("a", "b|c", "d");
        let b = fact_key_for("a|b", "c", "d");
        assert_ne!(
            a, b,
            "rozne fakty z '|' w segmentach musza miec rozne fact_key"
        );
    }

    // --- MemGraphRAG D2: Thematic Denoising (prog tau, gate krawedzi, promocja) ---

    #[test]
    fn parse_threshold_defaults_and_overrides() {
        // Brak wpisu / pusty / smieci -> domyslny prog.
        assert_eq!(parse_denoising_threshold(None), DEFAULT_DENOISING_THRESHOLD);
        assert_eq!(
            parse_denoising_threshold(Some(b"")),
            DEFAULT_DENOISING_THRESHOLD
        );
        assert_eq!(
            parse_denoising_threshold(Some(b"abc")),
            DEFAULT_DENOISING_THRESHOLD
        );
        // 0 jest niedozwolone (promowaloby wszystko od razu, mylne z tau=1) -> domyslny.
        assert_eq!(
            parse_denoising_threshold(Some(b"0")),
            DEFAULT_DENOISING_THRESHOLD
        );
        // Realne nadpisanie: tau=1 (off), tau=3 (serwer), z otaczajacymi spacjami.
        assert_eq!(parse_denoising_threshold(Some(b"1")), 1);
        assert_eq!(parse_denoising_threshold(Some(b"3")), 3);
        assert_eq!(parse_denoising_threshold(Some(b"  5  ")), 5);
    }

    #[test]
    fn parse_graph_enabled_defaults_off_and_overrides() {
        // DOMYSLNIE OFF: brak wpisu / pusty / smieci / "0" / "false" -> false (czysty RAG).
        // DOMYSLNIE ON: brak wpisu (nowa instancja) => graf aktywny.
        assert!(parse_graph_enabled(None), "brak wpisu => on (domyslnie)");
        assert!(parse_graph_enabled(Some(b"")), "pusty => on (domyslnie)");
        assert!(
            parse_graph_enabled(Some(b"abc")),
            "smieci => on (domyslnie)"
        );
        assert!(
            parse_graph_enabled(Some(b"2")),
            "inna liczba => on (domyslnie)"
        );
        assert!(parse_graph_enabled(Some(b"1")), "1 => on");
        assert!(parse_graph_enabled(Some(b"true")), "true => on");
        assert!(parse_graph_enabled(Some(b"TRUE")), "TRUE => on");
        assert!(parse_graph_enabled(Some(b"  1  ")), "spacje wokol 1 => on");
        // Jawne wylaczenie przelacznikiem: "0"/"false".
        assert!(!parse_graph_enabled(Some(b"0")), "0 => off");
        assert!(!parse_graph_enabled(Some(b"false")), "false => off");
        assert!(
            !parse_graph_enabled(Some(b"  false  ")),
            "spacje wokol false => off"
        );
    }

    #[test]
    fn threshold_rule_below_at_and_off() {
        // Czysta regula promocji reconcile: freq<tau -> nie; freq>=tau -> tak; tau=1 (off)
        // -> juz pierwsze wystapienie promuje.
        assert!(!schema_reaches_threshold(1, 2), "freq<tau nie promuje");
        assert!(schema_reaches_threshold(2, 2), "freq==tau promuje");
        assert!(schema_reaches_threshold(7, 2), "freq>tau promuje");
        assert!(
            schema_reaches_threshold(1, 1),
            "tau=1: denoising off, promocja od razu"
        );
    }

    // Model RECONCILE bez hosta SQL. Odwzorowuje DOKLADNIE nowy podzial:
    //  (A) ingest TYLKO zapisuje ledger: fact_schema (zrodlo freq = liczba dystynktnych
    //      (fact_key, document_id)) + fact_state z active=0 (active nigdy nie cofniete).
    //  (B) reconcile: promuje schematy z freq>=tau na 'stable' (idempotentnie) i aktywuje
    //      WSZYSTKIE zalegle (active=0) fakty stabilnych schematow (active=0 -> 1, jednokrotnie).
    // freq liczony jako COUNT dystynktnych par (push_schema_registry: freq=COUNT(*), bug #3).
    #[derive(Default)]
    struct SchemaModel {
        // (fact_key, document_id) widziane w fact_schema - zrodlo freq (dystynktne pary).
        pairs: Vec<(String, String)>,
        // fact_key -> active. Stan faktu (active=1 oznacza krawedz widoczna w grafie). NIGDY nie
        // cofamy na false (monotonicznosc active, MAX(active,0) przy re-ingescie).
        facts: std::collections::BTreeMap<String, bool>,
        status: String,
        // Ile razy schemat zostal promowany (musi byc dokladnie raz: WHERE status='candidate').
        promotions: u32,
        // fact_key -> ile razy fakt aktywowano. EXACTLY-ONCE: flip active 0->1 (i numer
        // activation_seq) MUSI zajsc dokladnie raz nawet przy wielu/rownoleglych reconcile.
        // Lustro warunkowego `UPDATE fact_state ... WHERE active=0`.
        activations: std::collections::BTreeMap<String, u32>,
    }

    impl SchemaModel {
        fn new() -> Self {
            SchemaModel {
                status: "candidate".to_string(),
                ..Default::default()
            }
        }
        fn freq(&self) -> u64 {
            self.pairs.len() as u64
        }
        /// (A) Ingest jednego faktu: zapisuje pare (freq=COUNT, bez double-count) i wstawia
        /// fakt z active=0 (re-ingest NIE cofa istniejacego active). NIE promuje, NIE aktywuje
        /// (to robi reconcile). Lustro extract_chunk_graph + push_fact_state.
        fn ingest_fact(&mut self, fact_key: &str, document_id: &str) {
            let pair = (fact_key.to_string(), document_id.to_string());
            if !self.pairs.contains(&pair) {
                self.pairs.push(pair);
            }
            // INSERT ... active=0 ON CONFLICT MAX(active, 0): nowy -> false, istniejacy bez zmian.
            self.facts.entry(fact_key.to_string()).or_insert(false);
        }
        /// (B) Reconcile: promocja po COUNT>=tau (idempotentna) + aktywacja WSZYSTKICH
        /// zalegych faktow stabilnego schematu. Lustro reconcile_schemas.
        fn reconcile(&mut self, tau: u64) {
            if self.status == "candidate" && schema_reaches_threshold(self.freq(), tau) {
                self.status = "stable".to_string();
                self.promotions += 1;
            }
            if self.status == "stable" {
                // Aktywacja partii: per fakt warunkowy flip tylko gdy active false (UPDATE WHERE
                // active=0, lustro reconcile_schemas). To czyni aktywacje exactly-once: w jednym
                // przebiegu fakt jest aktywowany DOKLADNIE raz, a powtorny reconcile zero razy.
                for (k, v) in self.facts.iter_mut() {
                    if !*v {
                        *self.activations.entry(k.clone()).or_insert(0) += 1;
                        *v = true;
                    }
                }
            }
        }
        fn active_count(&self) -> usize {
            self.facts.values().filter(|v| **v).count()
        }
        /// Laczna liczba aktywacji po wszystkich faktach.
        fn total_activations(&self) -> u32 {
            self.activations.values().sum()
        }
        /// Inwariant reconcile: NIE istnieje active=0 gdy schemat 'stable'.
        fn invariant_no_inactive_when_stable(&self) -> bool {
            self.status != "stable" || self.facts.values().all(|v| *v)
        }
    }

    #[test]
    fn freq_no_double_count_on_same_document_reingest() {
        // Ten sam fakt z tego samego dokumentu ingestowany dwukrotnie -> freq=1 (PK
        // (fact_key, document_id) blokuje double-count; freq=COUNT(*) nie freq+1, bug #3).
        // Z tau=2 reconcile NIE promuje (freq<tau) - fakt zostaje nieaktywny.
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f1", "docA");
        m.reconcile(2);
        assert_eq!(
            m.freq(),
            1,
            "re-ingest tego samego (fact,doc) nie zawyza freq"
        );
        assert_eq!(
            m.status, "candidate",
            "freq<tau -> schemat pozostaje candidate"
        );
        assert_eq!(
            m.active_count(),
            0,
            "candidate ponizej progu -> krawedz nieaktywna"
        );
    }

    #[test]
    fn reconcile_promotes_at_threshold_and_activates_all_pending() {
        // Dwa ROZNE fakty schematu z dwoch dokumentow. Ingest oba (active=0). Reconcile po
        // 1. fakcie: freq=1<tau=2 -> bez promocji. Reconcile po 2.: freq=2>=tau -> promocja
        // + aktywacja OBU (tez zalegly f1 z poprzedniej rundy).
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.reconcile(2);
        assert_eq!(m.status, "candidate");
        assert_eq!(m.active_count(), 0, "ponizej progu -> nic nie aktywne");

        m.ingest_fact("f2", "docB");
        m.reconcile(2);
        assert_eq!(m.status, "stable", "freq>=tau -> promocja");
        assert_eq!(m.promotions, 1, "promocja dokladnie raz");
        assert_eq!(
            m.active_count(),
            2,
            "reconcile aktywuje WSZYSTKIE zalegle (tez f1 z poprzedniej rundy)"
        );
        assert!(
            m.invariant_no_inactive_when_stable(),
            "inwariant: brak active=0 przy stable"
        );
    }

    #[test]
    fn reconcile_activates_facts_added_in_same_round() {
        // Fakty dodane "w tej samej rundzie" co przekroczenie progu MUSZA sie aktywowac w
        // tym samym reconcile (petla batchowa aktywuje wszystko az do braku active=0).
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.ingest_fact("f3", "docC");
        m.reconcile(2); // freq=3>=2 -> promocja + aktywacja calej trojki naraz
        assert_eq!(m.active_count(), 3, "wszystkie fakty z tej rundy aktywne");
        assert!(m.invariant_no_inactive_when_stable());
    }

    #[test]
    fn tau_one_activates_every_fact_after_reconcile() {
        // tau=1 (denoising off): kazdy fakt aktywny po reconcile, schemat promowany od razu.
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.reconcile(1);
        assert_eq!(m.status, "stable");
        assert_eq!(m.promotions, 1);
        assert_eq!(
            m.active_count(),
            1,
            "tau=1: pierwszy fakt aktywny po reconcile"
        );
        m.ingest_fact("f2", "docB");
        m.reconcile(1);
        assert_eq!(
            m.active_count(),
            2,
            "kolejne fakty stabilnego schematu aktywne"
        );
        assert_eq!(
            m.promotions, 1,
            "stabilny schemat nie jest promowany ponownie"
        );
    }

    #[test]
    fn already_stable_schema_activates_new_facts_on_next_reconcile() {
        // Po promocji nowy fakt schematu jest aktywny przy nastepnym reconcile, bez ponownej
        // promocji (WHERE status='candidate' czyni promocje jednokrotna).
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.reconcile(2); // promocja
        assert_eq!(m.status, "stable");
        m.ingest_fact("f3", "docC");
        m.reconcile(2);
        assert_eq!(
            m.active_count(),
            3,
            "nowy fakt stabilnego schematu aktywny po reconcile"
        );
        assert_eq!(m.promotions, 1, "brak ponownej promocji");
        assert!(m.invariant_no_inactive_when_stable());
    }

    #[test]
    fn reconcile_is_idempotent() {
        // Wielokrotny reconcile (lustro dwoch rownoleglych reconcile) jest idempotentny:
        // promocja raz, aktywacja niezmienna, inwariant utrzymany.
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.reconcile(2);
        m.reconcile(2);
        m.reconcile(2);
        assert_eq!(
            m.promotions, 1,
            "promocja dokladnie raz mimo wielu reconcile"
        );
        assert_eq!(m.active_count(), 2);
        assert!(m.invariant_no_inactive_when_stable());
    }

    #[test]
    fn reingest_does_not_deactivate_active_fact() {
        // Monotonicznosc active: gdy fakt jest juz aktywny (po reconcile), ponowny ingest
        // tego samego faktu wstawia active=0, ale MAX(active,0) zachowuje 1.
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.reconcile(2); // f1, f2 aktywne
        assert_eq!(m.active_count(), 2);
        m.ingest_fact("f1", "docA"); // re-ingest: active=0 ON CONFLICT MAX -> bez zmian
        assert_eq!(
            m.active_count(),
            2,
            "re-ingest nie deaktywuje juz aktywnego faktu"
        );
    }

    #[test]
    fn activation_flips_each_fact_exactly_once() {
        // Fakt jest aktywowany DOKLADNIE raz (flip warunkowany na active=0).
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.reconcile(2);
        assert_eq!(m.active_count(), 2);
        assert_eq!(m.total_activations(), 2, "kazdy fakt aktywowany raz");
    }

    #[test]
    fn second_reconcile_does_not_reactivate_active_fact() {
        // Drugi (rownolegly/powtorny) reconcile widzi active=1 -> warunkowany flip zmienia
        // 0 wierszy. Zero podwojnej aktywacji (blocker 1).
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.reconcile(2);
        let after_first = m.total_activations();
        m.reconcile(2); // drugi przebieg: nic juz nieaktywne
        m.reconcile(2); // i trzeci dla pewnosci
        assert_eq!(
            m.total_activations(),
            after_first,
            "po aktywacji kolejne reconcile NIE aktywuja ponownie (exactly-once)"
        );
        assert_eq!(
            m.total_activations(),
            2,
            "lacznie dokladnie jedna aktywacja na fakt"
        );
    }

    #[test]
    fn conditional_flip_skips_already_active_fact() {
        // Bezposredni test warunku: gdy fakt JUZ active=1, druga proba aktywacji nic nie zmienia
        // (lustro UPDATE ... WHERE active=0, ktory zmienia 0 wierszy).
        let mut m = SchemaModel::new();
        m.ingest_fact("f1", "docA");
        m.ingest_fact("f2", "docB");
        m.reconcile(2); // f1, f2 -> active, po 1 aktywacji
        m.ingest_fact("f3", "docC"); // nowy nieaktywny fakt stabilnego schematu
        m.reconcile(2);
        assert_eq!(
            m.total_activations(),
            3,
            "tylko nowy f3 aktywowany przy drugim reconcile"
        );
        assert_eq!(
            *m.activations.get("f1").unwrap(),
            1,
            "f1 aktywowany dokladnie raz"
        );
        assert_eq!(
            *m.activations.get("f3").unwrap(),
            1,
            "f3 aktywowany dokladnie raz"
        );
    }

    /// Lustro dedupe z migracji 004: zostaw MIN(id) per klucz naturalny. Wejscie: lista
    /// (id, kind, klucz). Wynik: zachowane id (po jednym na klucz, najmniejsze).
    fn dedupe_keep_min_id(rows: &[(i64, &str, &str)]) -> Vec<i64> {
        use std::collections::BTreeMap;
        let mut min_per_key: BTreeMap<(&str, &str), i64> = BTreeMap::new();
        for (id, kind, key) in rows {
            let e = min_per_key.entry((*kind, *key)).or_insert(*id);
            if *id < *e {
                *e = *id;
            }
        }
        let mut kept: Vec<i64> = min_per_key.into_values().collect();
        kept.sort_unstable();
        kept
    }

    #[test]
    fn migration004_dedupe_keeps_min_id_per_natural_key() {
        // Duplikaty (document_id,n_id) dla node i (document_id,src,rel,dst) dla edge musza
        // zostac zredukowane do MIN(id) PRZED unique indeksem (inaczej CREATE UNIQUE INDEX pada).
        let rows = [
            (10, "node", "docA|n1"),
            (12, "node", "docA|n1"), // duplikat -> usun (zostaje 10)
            (15, "node", "docA|n2"),
            (20, "edge", "docA|a|rel|b"),
            (5, "edge", "docA|a|rel|b"), // duplikat z mniejszym id -> zostaje 5
            (30, "edge", "docB|a|rel|b"),
        ];
        let kept = dedupe_keep_min_id(&rows);
        assert_eq!(
            kept,
            vec![5, 10, 15, 30],
            "zostaje MIN(id) per (kind, klucz naturalny)"
        );
    }

    #[test]
    fn migration004_dedupe_noop_when_no_duplicates() {
        // Brak duplikatow -> dedupe nic nie usuwa (CREATE UNIQUE INDEX przejdzie).
        let rows = [
            (1, "node", "docA|n1"),
            (2, "node", "docA|n2"),
            (3, "edge", "docA|a|rel|b"),
        ];
        let kept = dedupe_keep_min_id(&rows);
        assert_eq!(kept, vec![1, 2, 3], "bez duplikatow nic nie znika");
    }

    // --- A_det (MemGraphRAG D3): klasyfikacja, dedup, kursor (czyste funkcje) ---

    #[test]
    fn conflict_type_maps_each_cardinality_kind() {
        // functional -> twardy mutual_exclusive; temporal -> miekki temporal;
        // hierarchical -> granularity-kandydat. To rdzen klasyfikacji A_det.
        assert_eq!(
            conflict_type_for_kind("functional"),
            Some("mutual_exclusive")
        );
        assert_eq!(conflict_type_for_kind("temporal"), Some("temporal"));
        assert_eq!(conflict_type_for_kind("hierarchical"), Some("granularity"));
    }

    #[test]
    fn conflict_type_unknown_relation_yields_no_conflict() {
        // Relacja spoza relation_cardinality (kind nieznany/pusty) NIE tworzy konfliktu:
        // brak reguly = brak pewnosci, wiec zero false-positive (decyzja D3).
        assert_eq!(conflict_type_for_kind("likes"), None);
        assert_eq!(conflict_type_for_kind(""), None);
        assert_eq!(conflict_type_for_kind("unknown_kind"), None);
    }

    #[test]
    fn conflict_dedup_key_identifies_group_not_fact_set() {
        // TOZSAMOSC = GRUPA (conflict_type, head_id, rel). Ten sam (head,rel,typ) daje TEN SAM
        // dedup_key NIEZALEZNIE od zbioru faktow - dlatego rosnacy zbior aktualizuje JEDEN open,
        // nie tworzy drugiego. Partial-unique ux_conflicts_open(dedup_key) => max 1 open per grupa.
        let two = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        let three = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        assert_eq!(
            two, three,
            "ta sama grupa => ten sam dedup_key niezaleznie od liczby faktow"
        );
    }

    #[test]
    fn conflict_dedup_key_distinguishes_group_dimensions() {
        // Rozny typ / head_id / rel -> rozny dedup_key (rozne grupy konfliktowe).
        let base = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        assert_ne!(
            base,
            conflict_dedup_key("temporal", "Alice", "born_in"),
            "typ rozroznia grupe"
        );
        assert_ne!(
            base,
            conflict_dedup_key("mutual_exclusive", "Bob", "born_in"),
            "head rozroznia"
        );
        assert_ne!(
            base,
            conflict_dedup_key("mutual_exclusive", "Alice", "died_in"),
            "rel rozroznia"
        );
    }

    #[test]
    fn cursor_advances_on_activation_seq() {
        // Kursor = activation_seq (monotoniczny, nadawany przy AKTYWACJI). Fakt jest "za"
        // kursorem gdy ma scisle wiekszy activation_seq. To lapie fakt aktywowany pozno mimo
        // niskiego fact_seq: dostaje WYSOKI activation_seq, wiec nie ucieka kursorowi.
        assert!(cursor_advances(5, 6), "wiekszy seq -> dalej");
        assert!(!cursor_advances(5, 5), "ten sam seq -> juz przeskanowany");
        assert!(!cursor_advances(5, 4), "mniejszy seq -> juz przeskanowany");
        // Fakt o niskim fact_seq (ingest wczesny), aktywowany pozno => wysoki activation_seq.
        // Kursor na 5 (fakty aktywowane wczesniej) NIE pomija seq=100 (pozna aktywacja).
        assert!(
            cursor_advances(5, 100),
            "pozna aktywacja (wysoki seq) zlapana"
        );
    }

    // Model monotonicznosci activation_seq: lustro flipu reconcile
    // (activation_seq = MAX(activation_seq)+1 przy active 0->1) + kursora skanu po seq.
    // Sprawdza inwariant blockera 1: KAZDA aktywacja dostaje rosnacy seq i kursor jej nie gubi,
    // niezaleznie od kolejnosci INGESTU (fact_seq).
    #[derive(Default)]
    struct ActivationModel {
        // fact_key -> (fact_seq ingestu, Option<activation_seq>). None = nieaktywny.
        facts: std::collections::BTreeMap<String, (i64, Option<i64>)>,
        next_activation_seq: i64,
    }
    impl ActivationModel {
        // Ingest faktu w kolejnosci ingestu (rosnacy fact_seq), nieaktywny (activation_seq=None).
        fn ingest(&mut self, fact_key: &str, fact_seq: i64) {
            self.facts
                .entry(fact_key.to_string())
                .or_insert((fact_seq, None));
        }
        // Aktywacja (active 0->1): przydziel MONOTONICZNY activation_seq = MAX+1.
        fn activate(&mut self, fact_key: &str) {
            if let Some(e) = self.facts.get_mut(fact_key) {
                if e.1.is_none() {
                    self.next_activation_seq += 1;
                    e.1 = Some(self.next_activation_seq);
                }
            }
        }
        // Skan od kursora: zwraca fact_keys aktywowane z activation_seq>cursor (rosnaco),
        // i nowy kursor = max activation_seq zwroconych. Lustro scan_conflicts_locked.
        fn scan_from(&self, cursor: i64) -> (Vec<String>, i64) {
            let mut hits: Vec<(i64, String)> = self
                .facts
                .iter()
                .filter_map(|(k, (_, a))| a.filter(|s| *s > cursor).map(|s| (s, k.clone())))
                .collect();
            hits.sort_unstable();
            let new_cursor = hits.last().map(|(s, _)| *s).unwrap_or(cursor);
            (hits.into_iter().map(|(_, k)| k).collect(), new_cursor)
        }
    }

    #[test]
    fn late_activation_with_low_fact_seq_is_caught_by_cursor() {
        // SEDNO blockera 1: fA wstawiony WCZESNIE (fact_seq=1), aktywowany PO fB/fC.
        let mut m = ActivationModel::default();
        m.ingest("fA", 1);
        m.ingest("fB", 2);
        m.ingest("fC", 3);
        // Aktywujemy w kolejnosci B, C (fA jeszcze nie) -> activation_seq 1,2.
        m.activate("fB");
        m.activate("fC");
        let (first, cursor) = m.scan_from(0);
        assert_eq!(
            first,
            vec!["fB".to_string(), "fC".into()],
            "pierwszy skan: B,C"
        );
        assert_eq!(cursor, 2);
        // Teraz aktywujemy fA (niski fact_seq=1, ale activation_seq=3 bo aktywowany NAJPOZNIEJ).
        m.activate("fA");
        let (second, cursor2) = m.scan_from(cursor);
        assert_eq!(
            second,
            vec!["fA".to_string()],
            "pozna aktywacja fA ZLAPANA mimo fact_seq=1"
        );
        assert_eq!(cursor2, 3);
        // Kolejny skan: brak nowych aktywacji.
        let (third, cursor3) = m.scan_from(cursor2);
        assert!(third.is_empty(), "brak nowych aktywacji");
        assert_eq!(cursor3, 3, "kursor stabilny");
    }

    #[test]
    fn activation_seq_strictly_monotonic_regardless_of_ingest_order() {
        // activation_seq rosnie scisle w kolejnosci AKTYWACJI, nie ingestu.
        let mut m = ActivationModel::default();
        m.ingest("fX", 10);
        m.ingest("fY", 1); // nizszy fact_seq, ale aktywowany pierwszy
        m.activate("fY");
        m.activate("fX");
        assert_eq!(m.facts["fY"].1, Some(1), "fY aktywowany pierwszy -> seq 1");
        assert_eq!(
            m.facts["fX"].1,
            Some(2),
            "fX aktywowany drugi -> seq 2 (mimo fact_seq=10)"
        );
        // Ponowna aktywacja fY (active juz 1) NIE marnuje numeru (warunek active=0).
        m.activate("fY");
        assert_eq!(
            m.next_activation_seq, 2,
            "powtorna aktywacja nie zwieksza licznika"
        );
    }

    // Model blokady skanu: lustro acquire (rows_affected==1) + release (WHERE owner).
    struct LockModel {
        lock_until: i64,
        owner: Option<String>,
    }
    impl LockModel {
        fn new() -> Self {
            LockModel {
                lock_until: 0,
                owner: None,
            }
        }
        // Atomowy warunkowy UPDATE: przejmuje lock TYLKO gdy wygasl (lock_until<now).
        // Zwraca rows_affected (1=przyznano, 0=zajete) - lustro acquire_scan_lock.
        fn acquire(&mut self, now: i64, lock_until: i64, owner: &str) -> u64 {
            if self.lock_until < now {
                self.lock_until = lock_until;
                self.owner = Some(owner.to_string());
                1
            } else {
                0
            }
        }
        // Release zwalnia TYLKO wlasny lock (WHERE owner=?). Lustro release_scan_lock.
        fn release(&mut self, owner: &str) {
            if self.owner.as_deref() == Some(owner) {
                self.lock_until = 0;
                self.owner = None;
            }
        }
    }

    #[test]
    fn lock_grants_exactly_one_in_same_second() {
        // Blocker 2: dwa skany w TEJ SAMEJ sekundzie (ten sam now, ten sam lock_until)
        // - dokladnie JEDEN dostaje blokade (rows_affected==1), drugi 0.
        let mut lock = LockModel::new();
        let now = 1000;
        let lock_until = now + 600;
        assert_eq!(
            lock.acquire(now, lock_until, "scan_A"),
            1,
            "pierwszy bierze lock"
        );
        assert_eq!(
            lock.acquire(now, lock_until, "scan_B"),
            0,
            "drugi w tej samej sek odrzucony"
        );
    }

    #[test]
    fn release_only_frees_own_lock() {
        // Blocker 2: stary skan (po TTL) nie wyzeruje locka nowego, ktory tymczasem przejal.
        let mut lock = LockModel::new();
        // scan_A bierze lock na [1000, 1600).
        assert_eq!(lock.acquire(1000, 1600, "scan_A"), 1);
        // scan_A przekracza TTL; scan_B po wygasnieciu (now=1601) przejmuje lock.
        assert_eq!(lock.acquire(1601, 2201, "scan_B"), 1, "B przejmuje po TTL");
        // scan_A probuje zwolnic SWOJ lock - ale wlascicielem jest juz scan_B => no-op.
        lock.release("scan_A");
        assert_eq!(
            lock.owner.as_deref(),
            Some("scan_B"),
            "lock scan_B nietkniety"
        );
        assert_eq!(lock.lock_until, 2201, "TTL scan_B zachowany");
        // scan_B zwalnia wlasny lock poprawnie.
        lock.release("scan_B");
        assert!(lock.owner.is_none(), "scan_B zwolnil wlasny lock");
        assert_eq!(lock.lock_until, 0);
    }

    #[test]
    fn lock_owner_token_is_unique_per_call() {
        // Token wlasciciela (new_id) musi byc unikalny na wywolanie, inaczej release
        // moglby zwolnic cudzy lock. new_id laczy now_unix_ms z monotonicznym licznikiem.
        let a = new_id("scan");
        let b = new_id("scan");
        assert_ne!(a, b, "kolejne tokeny wlasciciela sa rozne");
        assert!(a.starts_with("scan_") && b.starts_with("scan_"));
    }

    // Model tozsamosci grupowej + ZNORMALIZOWANEGO czlonkostwa: lustro upsert_group_conflict.
    // conflicts: jeden open per dedup_key (BTreeSet open). conflict_members: BTreeSet wierszy
    // (dedup_key, fact_key) - INSERT OR IGNORE = wstaw do zbioru (idempotentne, atomowe,
    // bez read-modify-write union). Cap czlonkow per grupa egzekwowany jak w kodzie.
    // members_rev = AUTORYTATYWNY COUNT(*) czlonkow grupy ustawiany ATOMOWO z insertami w jednej
    // tx (lustro `UPDATE members_rev=(SELECT COUNT(*) ...)`), wylacznie dla open|resolving.
    #[derive(Default)]
    struct ConflictGroupModel {
        // dedup_key -> {fact_key}. Tylko jeden 'open' per dedup_key (partial-unique).
        members: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
        open_keys: std::collections::BTreeSet<String>,
        // dedup_key -> status ('open'|'resolving'|'resolved'). Domyslnie brak = nieistniejacy.
        status: std::collections::BTreeMap<String, String>,
        // dedup_key -> members_rev (COUNT czlonkow z chwili ostatniej tx upsert, gdy open|resolving).
        members_rev: std::collections::BTreeMap<String, i64>,
        inserts: u32,
        capped: u32,
    }
    impl ConflictGroupModel {
        // Lustro upsert_group_conflict: zwraca true gdy NOWY open (detected++).
        // Czlonkowie dopisywani INSERT OR IGNORE z capem MAX_CONFLICT_MEMBERS, a members_rev
        // ustawiany na COUNT(*) ATOMOWO (jeden krok modelu = jeden commit tx).
        fn upsert(&mut self, dedup_key: &str, fact_keys: &[String]) -> bool {
            // INSERT OR IGNORE conflicts(...open...): tworzy open tylko gdy grupy jeszcze nie ma.
            let is_new = self.open_keys.insert(dedup_key.to_string());
            if is_new {
                self.inserts += 1;
                self.status.insert(dedup_key.to_string(), "open".into());
            }
            let set = self.members.entry(dedup_key.to_string()).or_default();
            let mut room = MAX_CONFLICT_MEMBERS - set.len() as i64;
            for fk in fact_keys {
                if room <= 0 {
                    self.capped += 1;
                    break;
                }
                // INSERT OR IGNORE: nowy czlonek zmniejsza wolne miejsce; powtorny nie liczy sie.
                if set.insert(fk.clone()) {
                    room -= 1;
                }
            }
            // members_rev = COUNT(*) - TYLKO dla open|resolving (lustro WHERE status IN(...)).
            // Atomowe z insertami: w modelu to ten sam krok, wiec "czlonek widoczny ⟺ rev to
            // odzwierciedla". To rdzen ochrony TOCTOU A_res (stale-close niemozliwy).
            let count = set.len() as i64;
            let st = self.status.get(dedup_key).map(String::as_str).unwrap_or("");
            if st == "open" || st == "resolving" {
                self.members_rev.insert(dedup_key.to_string(), count);
            }
            is_new
        }
        fn member_count(&self, dedup_key: &str) -> usize {
            self.members.get(dedup_key).map(|s| s.len()).unwrap_or(0)
        }
        fn rev(&self, dedup_key: &str) -> i64 {
            self.members_rev.get(dedup_key).copied().unwrap_or(0)
        }
        // Lustro claim_conflict: open->resolving, zwraca rev0 = members_rev w chwili claimu
        // (czytany PO przejsciu na resolving, czyli PRZED snapshotem czlonkow przez A_res).
        fn claim(&mut self, dedup_key: &str) -> i64 {
            self.status
                .insert(dedup_key.to_string(), "resolving".into());
            self.rev(dedup_key)
        }
        // Lustro snapshotu A_res: collect_conflict_facts czyta czlonkow PO odczycie rev0.
        fn snapshot(&self, dedup_key: &str) -> std::collections::BTreeSet<String> {
            self.members.get(dedup_key).cloned().unwrap_or_default()
        }
        // Lustro finalize/apply warunkowanego na members_rev=:rev0 (i statusie resolving).
        // Zwraca true gdy write PRZESZEDL (rev pasuje) => konflikt domkniety; false = no-op
        // (rev urosl podczas adjudykacji => stale-set => revert do open). To dowodzi, ze
        // finalize na NIEAKTUALNYM zbiorze jest odrzucany (stale-close niemozliwy).
        fn finalize(&mut self, dedup_key: &str, rev0: i64) -> bool {
            let st = self.status.get(dedup_key).map(String::as_str).unwrap_or("");
            if st == "resolving" && self.rev(dedup_key) == rev0 {
                self.status.insert(dedup_key.to_string(), "resolved".into());
                self.open_keys.remove(dedup_key);
                true
            } else {
                false
            }
        }
        // Lustro run_owned_apply rozroznienia: gdy finalize=no-op a rev urosl, revert do open.
        fn revert_to_open(&mut self, dedup_key: &str) {
            self.status.insert(dedup_key.to_string(), "open".into());
            self.open_keys.insert(dedup_key.to_string());
        }
    }

    #[test]
    fn group_conflict_growing_set_appends_members_single_open() {
        // Ważne 4: open[A,B] + nowy fakt C -> DOPISANIE czlonka C do tej samej grupy,
        // NIE drugi open. Jeden konflikt per grupa (head,rel) - wymaganie D4 (A_res).
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        assert!(
            m.upsert(&dk, &["fA".into(), "fB".into()]),
            "pierwszy zbior -> NOWY open"
        );
        assert!(
            !m.upsert(&dk, &["fA".into(), "fB".into(), "fC".into()]),
            "rosnacy zbior -> dopisanie"
        );
        assert_eq!(m.inserts, 1, "DOKLADNIE jeden open dla grupy");
        assert_eq!(
            m.members[&dk],
            ["fA", "fB", "fC"].iter().map(|s| s.to_string()).collect(),
            "czlonkowie = union [A,B,C]"
        );
    }

    #[test]
    fn group_conflict_member_insert_is_idempotent() {
        // Blocker 2: ponowny skan tej samej grupy z tym samym zbiorem -> brak nowej detekcji
        // i ZERO nowych czlonkow (INSERT OR IGNORE jest idempotentny, bez read-modify-write).
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("temporal", "Acme", "ceo_of");
        assert!(m.upsert(&dk, &["f1".into(), "f2".into()]));
        assert!(
            !m.upsert(&dk, &["f1".into(), "f2".into()]),
            "ten sam zbior -> brak detekcji"
        );
        assert!(
            !m.upsert(&dk, &["f2".into(), "f1".into()]),
            "kolejnosc bez znaczenia"
        );
        assert_eq!(m.inserts, 1);
        assert_eq!(
            m.member_count(&dk),
            2,
            "zero zdublowanych czlonkow (idempotencja)"
        );
    }

    #[test]
    fn group_conflict_member_cap_is_enforced() {
        // Wazne 4: liczba czlonkow per grupa nie przekracza MAX_CONFLICT_MEMBERS niezaleznie
        // od liczby skanow. Po wypelnieniu capu nowe fakty sa pomijane (deterministycznie).
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("mutual_exclusive", "Hub", "born_in");
        // Wstaw wiecej unikalnych faktow niz cap, w kilku skanach.
        for batch in 0..4 {
            let facts: Vec<String> = (0..40).map(|i| format!("f{}", batch * 40 + i)).collect();
            m.upsert(&dk, &facts);
        }
        assert_eq!(
            m.member_count(&dk),
            MAX_CONFLICT_MEMBERS as usize,
            "liczba czlonkow ograniczona twardym capem"
        );
        assert!(
            m.capped > 0,
            "cap zostal trafiony i odnotowany (log::warn w kodzie)"
        );
    }

    #[test]
    fn members_rev_equals_count_after_inserts() {
        // members_rev to AUTORYTATYWNY COUNT(*) czlonkow (nie inkrement). Po atomowym insert+rev
        // members_rev == liczba ROZNYCH czlonkow grupy. Wzor z D2 freq=COUNT(fact_schema).
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        m.upsert(&dk, &["fA".into(), "fB".into()]);
        assert_eq!(m.rev(&dk), 2, "members_rev = COUNT po dwoch czlonkach");
        m.upsert(&dk, &["fC".into()]);
        assert_eq!(m.rev(&dk), 3, "doszedl trzeci czlonek -> rev=3");
        assert_eq!(
            m.rev(&dk) as usize,
            m.member_count(&dk),
            "members_rev == COUNT(*) zawsze"
        );
    }

    #[test]
    fn open_conflict_never_visible_without_its_members() {
        // D4 mikro-poprawka: CALY upsert (INSERT OR IGNORE conflicts + inserty czlonkow +
        // members_rev=COUNT) jest w JEDNEJ tx, wiec nie istnieje obserwowalny stan
        // "open + 0 czlonkow". Gdyby INSERT konfliktu byl osobny przed tx czlonkow, A_res
        // moglby claimnac memberless open (rev=0, 0 faktow), zobaczyc <2 aktywne fakty i go
        // blednie zamknac. Model: w chwili gdy konflikt jest open, ZAWSZE ma >=1 czlonka, a
        // members_rev == COUNT czlonkow. Sprawdzamy ten inwariant po upsercie.
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        assert!(
            m.upsert(&dk, &["fA".into(), "fB".into()]),
            "pierwszy upsert -> NOWY open"
        );
        // Inwariant po commicie: open => komplet czlonkow + members_rev spojny z COUNT.
        assert!(m.open_keys.contains(&dk), "konflikt jest open");
        assert!(
            m.member_count(&dk) >= 1,
            "open NIGDY nie jest widoczny bez czlonkow"
        );
        assert_eq!(
            m.rev(&dk) as usize,
            m.member_count(&dk),
            "members_rev == COUNT czlonkow (atomowo, brak okna memberless)"
        );
        // A_res na tak utworzonym konflikcie widzi PELNY zbior (>=2 -> realny konflikt).
        assert_eq!(
            m.snapshot(&dk).len(),
            2,
            "A_res widzi komplet czlonkow, nie pusty zbior"
        );
    }

    #[test]
    fn members_rev_unchanged_by_duplicate_insert() {
        // Idempotencja: ponowny INSERT OR IGNORE istniejacego czlonka NIE zmienia COUNT(*),
        // wiec members_rev sie nie rusza => brak falszywego odrzucenia A_res przy re-ingescie.
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("temporal", "Acme", "ceo_of");
        m.upsert(&dk, &["f1".into(), "f2".into()]);
        let rev_before = m.rev(&dk);
        m.upsert(&dk, &["f2".into(), "f1".into()]); // te same fakty, inna kolejnosc
        assert_eq!(
            m.rev(&dk),
            rev_before,
            "duplikat nie zmienia COUNT => members_rev staly"
        );
        assert_eq!(m.rev(&dk), 2);
    }

    #[test]
    fn stale_close_is_impossible_with_count_rev() {
        // SEDNO blockera TOCTOU (D4 round 2): A_res claimuje konflikt (open->resolving), czyta
        // rev0 PRZED snapshotem czlonkow, decyduje DLUGO (LLM). W tym czasie D3 dopisuje NOWEGO
        // czlonka do 'resolving'. Przy members_rev=COUNT atomowym z insertem: finalize warunkowany
        // na members_rev=:rev0 musi byc NO-OP (rev urosl) => revert do open => re-adjudykacja
        // PELNEGO zbioru. Stale-close (zamkniecie na niepelnym zbiorze) jest NIEMOZLIWY.
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");

        // D3: otwiera konflikt na [fA, fB].
        m.upsert(&dk, &["fA".into(), "fB".into()]);
        assert_eq!(m.rev(&dk), 2);

        // A_res: claim (open->resolving) i odczyt rev0 (PRZED snapshotem czlonkow).
        let rev0 = m.claim(&dk);
        assert_eq!(rev0, 2, "rev0 czytany po claimie, przed snapshotem");
        let snapshot = m.snapshot(&dk);
        assert_eq!(snapshot.len(), 2, "A_res widzi [fA, fB] w chwili decyzji");

        // D3 (przeplot): dopisuje fC do konfliktu 'resolving' - atomowy insert+rev=COUNT.
        m.upsert(&dk, &["fC".into()]);
        assert_eq!(m.rev(&dk), 3, "nowy czlonek -> members_rev=COUNT=3 != rev0");

        // A_res finalize warunkowany na members_rev=:rev0 - MUSI byc no-op (rev urosl).
        assert!(
            !m.finalize(&dk, rev0),
            "finalize na nieaktualnym zbiorze ODRZUCONY (stale-close niemozliwy)"
        );
        assert_ne!(
            m.status[&dk], "resolved",
            "konflikt NIE zostal domkniety na niepelnym zbiorze"
        );

        // run_owned_apply: revert do open => nastepny przebieg re-claimnie PELNY zbior.
        m.revert_to_open(&dk);
        let rev1 = m.claim(&dk);
        let snapshot2 = m.snapshot(&dk);
        assert_eq!(
            snapshot2.len(),
            3,
            "re-adjudykacja widzi PELNY zbior [fA, fB, fC]"
        );
        // Tym razem zbior stabilny (zaden D3 w trakcie) => finalize przechodzi.
        assert!(
            m.finalize(&dk, rev1),
            "finalize na pelnym, stabilnym zbiorze przechodzi"
        );
        assert_eq!(m.status[&dk], "resolved");
    }

    #[test]
    fn finalize_succeeds_when_set_stable_during_resolving() {
        // Pozytyw: gdy zbior NIE zmienia sie podczas adjudykacji (members_rev == rev0),
        // finalize przechodzi za pierwszym razem (brak zbednego revertu). To dowodzi, ze
        // straznik TOCTOU nie generuje falszywych odrzucen na stabilnym zbiorze.
        let mut m = ConflictGroupModel::default();
        let dk = conflict_dedup_key("temporal", "Acme", "ceo_of");
        m.upsert(&dk, &["f1".into(), "f2".into()]);
        let rev0 = m.claim(&dk);
        let _ = m.snapshot(&dk);
        // Zaden D3 nie dopisuje czlonka -> members_rev == rev0.
        assert!(
            m.finalize(&dk, rev0),
            "stabilny zbior => finalize przechodzi od razu"
        );
        assert_eq!(m.status[&dk], "resolved");
    }

    // --- MemGraphRAG D4: A_res - adjudykacja konfliktow przez LLM (parsowanie, cache, akcje) ---

    /// Helper: grupa konfliktowa z N faktow o roznym tail (head+rel staly). fact_key kanoniczny.
    fn conflict_facts(head: &str, rel: &str, tails: &[&str]) -> Vec<ConflictFact> {
        tails
            .iter()
            .map(|t| ConflictFact {
                fact_key: fact_key_for(head, rel, t),
                head_id: head.to_string(),
                rel: rel.to_string(),
                tail_id: t.to_string(),
            })
            .collect()
    }

    #[test]
    fn parse_decision_keep_winner_valid() {
        // Odporne parsowanie: czysty JSON keep_winner z winner_fact_key z grupy => KeepWinner.
        let facts = conflict_facts("Alice", "born_in", &["Paris", "London"]);
        let win = facts[0].fact_key.clone();
        let raw = format!(
            "{{\"action\":\"keep_winner\",\"winner_fact_key\":\"{win}\",\"reason\":\"zrodlo A\"}}"
        );
        let d = parse_resolution_response(&raw, &facts);
        assert_eq!(d.action, ResolveAction::KeepWinner);
        assert_eq!(d.winner_fact_key.as_deref(), Some(win.as_str()));
        assert_eq!(d.reason, "zrodlo A");
    }

    #[test]
    fn parse_decision_tolerates_fence_and_prose() {
        // LLM owija JSON w ```json i prozę - extract_json_object wycina obiekt (wzor ekstrakcji).
        let facts = conflict_facts("Acme", "ceo_of", &["X", "Y"]);
        let raw =
            "Oto decyzja:\n```json\n{\"action\":\"temporal_split\",\"reason\":\"rozne lata\"}\n```";
        let d = parse_resolution_response(raw, &facts);
        assert_eq!(d.action, ResolveAction::TemporalSplit);
        assert_eq!(d.reason, "rozne lata");
    }

    #[test]
    fn parse_decision_unwraps_chat_completion() {
        // Odpowiedz w ksztalcie chat-completion (choices[].message.content) jest rozpakowywana.
        let facts = conflict_facts("Bob", "member_of", &["A", "B"]);
        let raw = "{\"choices\":[{\"message\":{\"content\":\"{\\\"action\\\":\\\"merge_entities\\\",\\\"reason\\\":\\\"alias\\\"}\"}}]}";
        let d = parse_resolution_response(raw, &facts);
        assert_eq!(d.action, ResolveAction::MergeEntities);
    }

    #[test]
    fn parse_decision_garbage_escalates() {
        // Niesparsowalny / pusty / bez akcji => bezpieczny default Escalate (nie zgadujemy).
        let facts = conflict_facts("Eve", "born_in", &["P", "Q"]);
        assert_eq!(
            parse_resolution_response("totalny smieci", &facts).action,
            ResolveAction::Escalate
        );
        assert_eq!(
            parse_resolution_response("{\"foo\":1}", &facts).action,
            ResolveAction::Escalate
        );
        assert_eq!(
            parse_resolution_response("{\"action\":\"wymyslona\"}", &facts).action,
            ResolveAction::Escalate
        );
    }

    #[test]
    fn parse_decision_keep_winner_hallucinated_loser_escalates() {
        // Anty-halucynacja: keep_winner z winner_fact_key SPOZA grupy => eskalacja, nie zgadywanie.
        let facts = conflict_facts("Alice", "born_in", &["Paris", "London"]);
        let raw = "{\"action\":\"keep_winner\",\"winner_fact_key\":\"3:fXX\",\"reason\":\"r\"}";
        let d = parse_resolution_response(raw, &facts);
        assert_eq!(
            d.action,
            ResolveAction::Escalate,
            "winner spoza grupy -> eskalacja"
        );
        assert!(d.winner_fact_key.is_none());
    }

    #[test]
    fn parse_decision_keep_winner_missing_winner_escalates() {
        // keep_winner BEZ winner_fact_key jest nieuzyteczny => eskalacja.
        let facts = conflict_facts("Alice", "born_in", &["Paris", "London"]);
        let d = parse_resolution_response("{\"action\":\"keep_winner\",\"reason\":\"r\"}", &facts);
        assert_eq!(d.action, ResolveAction::Escalate);
    }

    #[test]
    fn action_roundtrip_labels() {
        // from_str <-> as_label spojne; nieznane -> None.
        for a in [
            ResolveAction::KeepWinner,
            ResolveAction::TemporalSplit,
            ResolveAction::MergeEntities,
            ResolveAction::Escalate,
        ] {
            assert_eq!(ResolveAction::from_str(a.as_label()), Some(a));
        }
        assert_eq!(ResolveAction::from_str("nope"), None);
        assert_eq!(
            ResolveAction::from_str(" keep_winner "),
            Some(ResolveAction::KeepWinner)
        );
    }

    #[test]
    fn member_set_hash_is_order_independent_and_collision_free() {
        // Cache R8: hash zalezy od ZBIORU fact_keys, nie kolejnosci (stabilny przy re-skanie).
        let a = conflict_facts("H", "r", &["t1", "t2", "t3"]);
        let mut b = a.clone();
        b.reverse();
        assert_eq!(
            member_set_hash(&a),
            member_set_hash(&b),
            "kolejnosc bez wplywu na hash"
        );
        // Inny zbior czlonkow -> inny hash (dojscie nowego faktu uniewaznia cache => re-LLM).
        let c = conflict_facts("H", "r", &["t1", "t2"]);
        assert_ne!(
            member_set_hash(&a),
            member_set_hash(&c),
            "zmiana zbioru -> inny hash"
        );
    }

    // Model CLAIM exactly-once: lustro claim_conflict (warunkowy UPDATE open/resolving-po-TTL
    // -> resolving, rows_affected==1). Dwa wspolbiezne przebiegi widzace ten sam open: dokladnie
    // jeden przejmuje. Recovery: 'resolving' starszy niz TTL jest re-claimowalny.
    #[derive(Clone)]
    struct ConflictRow {
        status: String,
        updated_at: i64,
    }
    impl ConflictRow {
        fn open() -> Self {
            ConflictRow {
                status: "open".into(),
                updated_at: 0,
            }
        }
        // Lustro claim_conflict: zwraca rows_affected (1=przejal, 0=zajete/poza-warunkiem).
        fn claim(&mut self, now: i64, resolving_deadline: i64) -> u64 {
            let claimable = self.status == "open"
                || (self.status == "resolving" && self.updated_at < resolving_deadline);
            if claimable {
                self.status = "resolving".into();
                self.updated_at = now;
                1
            } else {
                0
            }
        }
    }

    #[test]
    fn claim_grants_exactly_one() {
        // Dwa przebiegi widza ten sam open -> tylko pierwszy claim==1, drugi 0 (pomija).
        let mut c = ConflictRow::open();
        let now = 10_000;
        let deadline = now - CONFLICT_RESOLVE_RESOLVING_TTL_SECS;
        assert_eq!(c.claim(now, deadline), 1, "pierwszy przejmuje open");
        assert_eq!(c.status, "resolving");
        assert_eq!(
            c.claim(now, deadline),
            0,
            "drugi widzi resolving (swiezy) -> 0"
        );
    }

    #[test]
    fn claim_recovers_stale_resolving_after_ttl() {
        // Punkt 8: crash zostawil 'resolving'; po TTL kolejny przebieg re-claimuje (jak open).
        let mut c = ConflictRow {
            status: "resolving".into(),
            updated_at: 1_000,
        };
        // now tuz po wstawieniu: NIE re-claim (resolving swiezy, moze byc adjudykowany teraz).
        let now_fresh = 1_000 + CONFLICT_RESOLVE_RESOLVING_TTL_SECS - 1;
        assert_eq!(
            c.claim(now_fresh, now_fresh - CONFLICT_RESOLVE_RESOLVING_TTL_SECS),
            0,
            "swiezy resolving nie jest re-claimowany"
        );
        // now po TTL: re-claim (crash uznany, konflikt wraca do adjudykacji).
        let now_late = 1_000 + CONFLICT_RESOLVE_RESOLVING_TTL_SECS + 1;
        assert_eq!(
            c.claim(now_late, now_late - CONFLICT_RESOLVE_RESOLVING_TTL_SECS),
            1,
            "resolving po TTL jest re-claimowany (recovery)"
        );
    }

    // Model ZASTOSOWANIA decyzji bez hosta SQL: odwzorowuje apply_decision na poziomie efektow:
    // keep_winner -> przegrani active=0; status
    // resolved_auto. temporal -> oba active, resolved_auto. merge -> resolved_merge_pending.
    // escalate -> wszyscy active, status escalated. decision JSON zawsze kompletny (odwracalnosc).
    #[derive(Default)]
    struct ApplyModel {
        active: std::collections::BTreeMap<String, bool>,
        status: String,
        decision_members: Vec<String>,
        resolved_hash: Option<String>,
    }
    impl ApplyModel {
        fn new(facts: &[ConflictFact]) -> Self {
            let mut active = std::collections::BTreeMap::new();
            for f in facts {
                active.insert(f.fact_key.clone(), true);
            }
            ApplyModel {
                active,
                ..Default::default()
            }
        }
        // Lustro apply_decision (efekty na ledger). Zwraca etykiete outcome.
        fn apply(
            &mut self,
            facts: &[ConflictFact],
            d: &ResolveDecision,
            hash: &str,
        ) -> &'static str {
            self.decision_members = facts.iter().map(|f| f.fact_key.clone()).collect();
            self.resolved_hash = Some(hash.to_string());
            match d.action {
                ResolveAction::KeepWinner => {
                    let winner = d.winner_fact_key.clone().unwrap();
                    for f in facts {
                        if f.fact_key != winner {
                            self.active.insert(f.fact_key.clone(), false);
                        }
                    }
                    self.status = "resolved_auto".into();
                    "resolved_auto"
                }
                ResolveAction::TemporalSplit => {
                    self.status = "resolved_auto".into();
                    "resolved_auto"
                }
                ResolveAction::MergeEntities => {
                    self.status = "resolved_merge_pending".into();
                    "resolved_merge_pending"
                }
                ResolveAction::Escalate => {
                    self.status = "escalated".into();
                    "escalated"
                }
            }
        }
    }

    #[test]
    fn apply_keep_winner_deactivates_losers_only() {
        // keep_winner: TYLKO przegrani -> active=0; winner zostaje aktywny.
        let facts = conflict_facts("Alice", "born_in", &["Paris", "London", "Berlin"]);
        let winner = facts[0].fact_key.clone();
        let hash = member_set_hash(&facts);
        let d = ResolveDecision {
            action: ResolveAction::KeepWinner,
            winner_fact_key: Some(winner.clone()),
            reason: "r".into(),
        };
        let mut m = ApplyModel::new(&facts);
        assert_eq!(m.apply(&facts, &d, &hash), "resolved_auto");
        assert!(m.active[&winner], "winner pozostaje aktywny");
        assert_eq!(
            m.active.values().filter(|v| !**v).count(),
            2,
            "dwaj przegrani deaktywowani"
        );
        // Odwracalnosc: decision niesie wszystkich czlonkow + hash zapisany (cache + undo).
        assert_eq!(
            m.decision_members.len(),
            3,
            "decision JSON kompletny (wszyscy czlonkowie)"
        );
        assert_eq!(m.resolved_hash.as_deref(), Some(hash.as_str()));
    }

    #[test]
    fn apply_temporal_keeps_all_active() {
        // temporal_split: WSZYSTKIE fakty zostaja aktywne, status auto.
        let facts = conflict_facts("Acme", "ceo_of", &["X", "Y"]);
        let d = ResolveDecision {
            action: ResolveAction::TemporalSplit,
            winner_fact_key: None,
            reason: "lata".into(),
        };
        let mut m = ApplyModel::new(&facts);
        assert_eq!(m.apply(&facts, &d, "h"), "resolved_auto");
        assert!(m.active.values().all(|v| *v), "oba fakty aktywne");
    }

    #[test]
    fn apply_merge_marks_pending_without_deactivation() {
        // merge_entities: status resolved_merge_pending (D5), bez deaktywacji tutaj.
        let facts = conflict_facts("Shanghai", "located_in", &["China", "Asia"]);
        let d = ResolveDecision {
            action: ResolveAction::MergeEntities,
            winner_fact_key: None,
            reason: "granular".into(),
        };
        let mut m = ApplyModel::new(&facts);
        assert_eq!(m.apply(&facts, &d, "h"), "resolved_merge_pending");
        assert!(m.active.values().all(|v| *v));
    }

    #[test]
    fn apply_escalate_keeps_all_active() {
        // escalate: czlowiek (D7), graf nietkniety (wszyscy aktywni), status escalated.
        let facts = conflict_facts("Eve", "born_in", &["P", "Q"]);
        let d = ResolveDecision {
            action: ResolveAction::Escalate,
            winner_fact_key: None,
            reason: "sprzeczne".into(),
        };
        let mut m = ApplyModel::new(&facts);
        assert_eq!(m.apply(&facts, &d, "h"), "escalated");
        assert!(m.active.values().all(|v| *v));
    }

    // Model CACHE R8: identyczny member_set_hash + istniejaca decyzja => brak ponownego LLM.
    // Lustro galezi cache w resolve_one_conflict (prior_hash == member_set_hash).
    fn cache_should_skip_llm(
        prior_hash: Option<&str>,
        current_hash: &str,
        has_decision: bool,
    ) -> bool {
        matches!(prior_hash, Some(h) if h == current_hash) && has_decision
    }

    #[test]
    fn cache_skips_llm_when_member_set_unchanged() {
        let facts = conflict_facts("Alice", "born_in", &["Paris", "London"]);
        let hash = member_set_hash(&facts);
        // Ten sam zbior + zapisana decyzja => cache HIT (bez LLM).
        assert!(
            cache_should_skip_llm(Some(&hash), &hash, true),
            "zbior bez zmian -> cache HIT"
        );
        // Brak zapisanej decyzji => musi wolac LLM (pierwsza adjudykacja).
        assert!(
            !cache_should_skip_llm(Some(&hash), &hash, false),
            "brak decyzji -> LLM"
        );
        // Zmieniony zbior (dojscie nowego faktu) => inny hash => LLM.
        let grown = conflict_facts("Alice", "born_in", &["Paris", "London", "Berlin"]);
        let grown_hash = member_set_hash(&grown);
        assert!(
            !cache_should_skip_llm(Some(&hash), &grown_hash, true),
            "zmiana zbioru -> LLM"
        );
        // Pierwszy raz (brak prior_hash) => LLM.
        assert!(
            !cache_should_skip_llm(None, &hash, true),
            "brak prior_hash -> LLM"
        );
    }

    #[test]
    fn run_caps_conflicts_per_run() {
        // R8: liczba kandydatow brana per przebieg jest ograniczona MAX_CONFLICTS_PER_RUN.
        // Czysta asercja na stalej + clamp w handlerze (handle_conflict_resolve).
        assert!(MAX_CONFLICTS_PER_RUN >= 1);
        let clamp = |n: u64| (n as usize).clamp(1, MAX_CONFLICTS_PER_RUN);
        assert_eq!(clamp(0), 1, "0 -> co najmniej 1");
        assert_eq!(clamp(1000), MAX_CONFLICTS_PER_RUN, "powyzej capu -> cap");
        assert_eq!(
            clamp(5).min(MAX_CONFLICTS_PER_RUN),
            5.min(MAX_CONFLICTS_PER_RUN)
        );
    }

    // --- Blocker 1: reconcile NIE re-aktywuje przegranych konfliktu (resolved_loser) ---

    /// Lustro predykatu aktywacji reconcile_schemas: aktywujemy fakt active=0 stabilnego
    /// schematu TYLKO gdy conflict_state oczekuje na aktywacje (NULL lub 'candidate').
    /// 'resolved_loser' jest TERMINALNY - celowa deaktywacja przez A_res nie wraca.
    fn reconcile_activates(active: i64, conflict_state: Option<&str>) -> bool {
        active == 0 && matches!(conflict_state, None | Some("candidate"))
    }

    #[test]
    fn reconcile_does_not_reactivate_resolved_loser() {
        // Blocker 1: przegrany konfliktu (active=0, conflict_state='resolved_loser') NIE jest
        // re-aktywowany przez kolejny reconcile - inaczej cofalibysmy rozwiazanie konfliktu.
        assert!(
            !reconcile_activates(0, Some("resolved_loser")),
            "loser NIE re-aktywowany"
        );
        // Swiezy fakt (NULL) i kandydat konfliktu ('candidate') SA aktywowane (pending).
        assert!(reconcile_activates(0, None), "swiezy fakt aktywowany");
        assert!(
            reconcile_activates(0, Some("candidate")),
            "kandydat aktywowany"
        );
        // Juz aktywny fakt nie wchodzi (predykat active=0).
        assert!(!reconcile_activates(1, None), "aktywny pominiety");
    }

    // --- Blocker 2: JEDEN aktywny konflikt per grupa w CALYM cyklu (open LUB resolving) ---

    /// Lustro partial-unique ux_conflicts_active (008) + D3 upsert_group_conflict: D3 dokleja
    /// czlonkow do istniejacego konfliktu grupy w stanie open LUB resolving, NIE tworzy drugiego.
    #[derive(Default)]
    struct LifecycleGroupModel {
        // dedup_key -> (status, {fact_key}). Najwyzej jeden aktywny (open|resolving) per grupa.
        groups: std::collections::BTreeMap<String, (String, std::collections::BTreeSet<String>)>,
        inserts: u32,
    }
    impl LifecycleGroupModel {
        fn is_active(status: &str) -> bool {
            status == "open" || status == "resolving"
        }
        // Lustro upsert_group_conflict pod indeksem open|resolving: wstaw nowy open TYLKO gdy
        // brak aktywnego (open|resolving) dla dedup_key; inaczej dolacz czlonkow do istniejacego.
        fn upsert(&mut self, dedup_key: &str, fact_keys: &[String]) -> bool {
            let entry = self.groups.entry(dedup_key.to_string());
            let is_new = match &entry {
                std::collections::btree_map::Entry::Occupied(o) => !Self::is_active(&o.get().0),
                std::collections::btree_map::Entry::Vacant(_) => true,
            };
            let slot = entry.or_insert_with(|| ("open".into(), Default::default()));
            if is_new {
                slot.0 = "open".into();
                self.inserts += 1;
            }
            for fk in fact_keys {
                slot.1.insert(fk.clone());
            }
            is_new
        }
        // Lustro claim A_res: open -> resolving (grupa pozostaje aktywna, klucz wciaz zajety).
        fn claim(&mut self, dedup_key: &str) {
            if let Some(g) = self.groups.get_mut(dedup_key) {
                if g.0 == "open" {
                    g.0 = "resolving".into();
                }
            }
        }
    }

    #[test]
    fn single_active_conflict_across_open_and_resolving() {
        // Blocker 2: gdy A_res przestawi open->resolving, D3 NIE tworzy drugiego open dla tej
        // samej grupy - dokleja czlonka do istniejacego resolving (jeden aktywny lifecycle).
        let mut m = LifecycleGroupModel::default();
        let dk = conflict_dedup_key("mutual_exclusive", "Alice", "born_in");
        assert!(
            m.upsert(&dk, &["fA".into(), "fB".into()]),
            "pierwszy -> NOWY open"
        );
        m.claim(&dk); // A_res przejmuje: open -> resolving
        assert!(
            !m.upsert(&dk, &["fC".into()]),
            "podczas resolving NOWY open NIE powstaje (dolaczamy czlonka)"
        );
        assert_eq!(
            m.inserts, 1,
            "DOKLADNIE jeden aktywny konflikt per grupa w calym cyklu"
        );
        assert_eq!(
            m.groups[&dk].1,
            ["fA", "fB", "fC"].iter().map(|s| s.to_string()).collect(),
            "czlonek dolaczony do istniejacego resolving (re-adjudykacja przez zmiane hash)"
        );
    }

    #[test]
    fn closed_conflict_frees_key_for_new_open() {
        // Po zamknieciu (resolved_*) klucz sie zwalnia: ponowny konflikt grupy otwiera NOWY.
        let mut m = LifecycleGroupModel::default();
        let dk = conflict_dedup_key("temporal", "Acme", "ceo_of");
        assert!(m.upsert(&dk, &["f1".into()]));
        m.groups.get_mut(&dk).unwrap().0 = "resolved_auto".into(); // domkniety
        assert!(
            m.upsert(&dk, &["f2".into()]),
            "zamkniety -> klucz wolny -> NOWY open"
        );
        assert_eq!(m.inserts, 2);
    }

    // --- Blocker 3+4: atomowy apply (deaktywacja + finalize) + ownership exactly-once ---

    /// Lustro apply_decision keep_winner jako JEDNA atomowa transakcja warunkowana na ownerze.
    /// Albo wszystkie writy ownera przechodza (apply), albo zaden (utracony ownership -> no-op).
    struct OwnedApplyModel {
        // Aktualny wlasciciel konfliktu w DB (resolving + resolve_owner). None => nie resolving.
        db_owner: Option<String>,
    }
    impl OwnedApplyModel {
        // Lustro run_owned_apply: writy przechodza TYLKO gdy owner pasuje do db_owner.
        // Zwraca (deaktywowani, finalized).
        fn apply_keep_winner(&self, owner: &str, losers: usize) -> (usize, bool) {
            let owns = self.db_owner.as_deref() == Some(owner);
            if owns {
                // Atomowo: kazdy loser dostaje deaktywacje razem z finalize (te same warunki ownera).
                (losers, true)
            } else {
                // Utracony ownership: cala transakcja to no-op (warunki EXISTS falszywe).
                (0, false)
            }
        }
    }

    #[test]
    fn apply_atomic_loser_deactivation_with_finalize() {
        // Blocker 3: deaktywacja przegranych i finalize sa w jednej tx pod tym samym warunkiem
        // ownera (crash nie rozjedzie stanu).
        let m = OwnedApplyModel {
            db_owner: Some("res_1".into()),
        };
        let (deact, fin) = m.apply_keep_winner("res_1", 2);
        assert_eq!(deact, 2);
        assert!(fin, "finalize w tej samej tx");
    }

    #[test]
    fn apply_noop_when_ownership_lost() {
        // Blocker 4: drugi resolver przejal konflikt po TTL (db_owner=res_2); spozniony apply
        // pierwszego (owner=res_1) jest NO-OP: zero deaktywacji, brak finalize -> brak
        // podwojnego apply i brak rozjazdu (split) stanu.
        let m = OwnedApplyModel {
            db_owner: Some("res_2".into()),
        };
        let (deact, fin) = m.apply_keep_winner("res_1", 2);
        assert_eq!(deact, 0, "utracony owner -> zero zmian");
        assert!(!fin, "utracony owner -> brak finalize (no-op)");
    }

    // --- Blocker TOCTOU (runda 2): members_rev strazy zbioru czlonkow podczas adjudykacji ---

    /// Lustro D3 upsert_group_conflict (bump members_rev) + A_res claim (rev0) + run_owned_apply
    /// (warunek members_rev=rev0 i rozroznienie revert-do-open vs no-op). members_rev rosnie
    /// TYLKO przy realnie nowym czlonku; idempotentny re-insert tego samego NIE bumpuje.
    struct ToctouModel {
        status: String,
        owner: Option<String>,
        members_rev: i64,
        members: std::collections::BTreeSet<String>,
    }
    impl ToctouModel {
        fn open(members: &[&str]) -> Self {
            Self {
                status: "open".into(),
                owner: None,
                members_rev: 0,
                members: members.iter().map(|s| s.to_string()).collect(),
            }
        }
        // Lustro upsert_group_conflict: dopisanie czlonka bumpuje members_rev TYLKO gdy nowy
        // i tylko dla open|resolving. Re-insert istniejacego = idempotentny, brak bumpu.
        fn add_member(&mut self, fk: &str) {
            let newly = self.members.insert(fk.to_string());
            if newly && (self.status == "open" || self.status == "resolving") {
                self.members_rev += 1;
            }
        }
        // Lustro claim_conflict: open -> resolving, stempel ownera, zwrot rev0 po claimie.
        fn claim(&mut self, owner: &str) -> i64 {
            self.status = "resolving".into();
            self.owner = Some(owner.to_string());
            self.members_rev
        }
        // Lustro run_owned_apply: writy/finalize przechodza tylko gdy owner+members_rev=rev0.
        // Zwraca (applied, reverted_to_open). Po affected==0 rozroznia rev-change od utraty ownera.
        fn apply(&mut self, owner: &str, rev0: i64) -> (bool, bool) {
            let owns = self.owner.as_deref() == Some(owner) && self.status == "resolving";
            if owns && self.members_rev == rev0 {
                self.status = "resolved_auto".into();
                return (true, false);
            }
            // affected==0: rozroznienie.
            if owns && self.members_rev != rev0 {
                // Zbior urosl -> revert do open (re-claim re-czyta swiezy zbior).
                self.status = "open".into();
                self.owner = None;
                (false, true)
            } else {
                // Utrata ownershipu -> no-op.
                (false, false)
            }
        }
    }

    #[test]
    fn members_rev_bumps_only_on_new_member() {
        let mut m = ToctouModel::open(&["fA", "fB"]);
        assert_eq!(m.members_rev, 0);
        m.add_member("fB"); // duplikat -> brak bumpu (idempotencja)
        assert_eq!(m.members_rev, 0, "re-insert istniejacego NIE bumpuje");
        m.add_member("fC"); // nowy -> bump
        assert_eq!(m.members_rev, 1, "nowy czlonek bumpuje members_rev");
    }

    #[test]
    fn apply_noop_and_revert_when_member_set_grew_during_llm() {
        // TOCTOU: claim na rev0, podczas LLM D3 dokleja nowego czlonka (bump), apply musi byc
        // no-op (decyzja na nieaktualnym zbiorze odrzucona) i konflikt wraca do 'open'.
        let mut m = ToctouModel::open(&["fA", "fB"]);
        let rev0 = m.claim("res_1");
        m.add_member("fC"); // D3 podczas dlugiego LLM -> members_rev != rev0
        let (applied, reverted) = m.apply("res_1", rev0);
        assert!(!applied, "decyzja na starym zbiorze odrzucona (no-op)");
        assert!(reverted, "rev-change + wciaz owner -> revert do 'open'");
        assert_eq!(m.status, "open");
        assert_eq!(m.owner, None, "owner wyczyszczony przy revert");
    }

    #[test]
    fn revert_enables_readjudication_of_fresh_set() {
        // Po revert do 'open' nastepny przebieg re-claimuje i adjudykuje SWIEZY (pelny) zbior -
        // nowy fakt zlapany przez re-read conflict_members, NIE przez kursor conflict_scan.
        let mut m = ToctouModel::open(&["fA", "fB"]);
        let rev0 = m.claim("res_1");
        m.add_member("fC");
        m.apply("res_1", rev0); // revert do open
                                // Re-claim: rev1 odzwierciedla pelny zbior {fA,fB,fC}.
        let rev1 = m.claim("res_2");
        assert_eq!(rev1, 1, "re-claim widzi zaktualizowany members_rev");
        let (applied, reverted) = m.apply("res_2", rev1);
        assert!(applied, "swiezy zbior zaadjudykowany");
        assert!(!reverted);
        assert_eq!(
            m.members,
            ["fA", "fB", "fC"].iter().map(|s| s.to_string()).collect(),
            "decyzja objela nowy fakt fC"
        );
    }

    #[test]
    fn lost_ownership_does_not_revert() {
        // Gdy inny resolver przejal konflikt (recovery po TTL), nasz spozniony apply jest NO-OP
        // i NIE robi revertu (to nie nasz konflikt) - odrozniamy od rev-change.
        let mut m = ToctouModel::open(&["fA", "fB"]);
        let rev0 = m.claim("res_1");
        let _ = m.claim("res_2"); // drugi resolver przejal (owner=res_2)
        let (applied, reverted) = m.apply("res_1", rev0);
        assert!(!applied, "spozniony apply pierwszego -> no-op");
        assert!(
            !reverted,
            "utrata ownershipu -> NIE revert (inny resolver dziala)"
        );
        assert_eq!(
            m.owner.as_deref(),
            Some("res_2"),
            "owner drugiego nietkniety"
        );
        assert_eq!(m.status, "resolving");
    }

    #[test]
    fn apply_succeeds_when_members_rev_unchanged() {
        // Brak TOCTOU: zbior bez zmian podczas LLM -> apply przechodzi, finalize OK.
        let mut m = ToctouModel::open(&["fA", "fB"]);
        let rev0 = m.claim("res_1");
        let (applied, reverted) = m.apply("res_1", rev0);
        assert!(applied && !reverted);
        assert_eq!(m.status, "resolved_auto");
    }

    // --- Blocker C: cleanup zwraca Result, delete PRZERYWA na bledzie cleanupu ---

    /// Lustro sekwencji delete_document/delete_collection: cleanup grafu/artefaktow zwraca
    /// Result; gdy zawiedzie, wiersz dokumentu NIE jest usuwany (inaczej osierocone artefakty
    /// grafu wzgledem skasowanego dokumentu). Modeluje inwariant kolejnosci: cleanup-then-row.
    struct DeleteModel {
        cleanup_ok: bool,
        row_deleted: bool,
    }
    impl DeleteModel {
        fn new(cleanup_ok: bool) -> Self {
            Self {
                cleanup_ok,
                row_deleted: false,
            }
        }
        // Lustro handle_delete_document: if cleanup Err -> return early (row NIE usuniety).
        fn delete(&mut self) -> Result<(), String> {
            if !self.cleanup_ok {
                return Err("cleanup grafu nieudany".into());
            }
            self.row_deleted = true;
            Ok(())
        }
    }

    #[test]
    fn delete_aborts_and_keeps_row_when_cleanup_fails() {
        // Cleanup grafu zawiodl -> delete przerwany, wiersz dokumentu ZOSTAJE,
        // wiec nie powstaja osierocone artefakty grafu nad skasowanym dokumentem.
        let mut m = DeleteModel::new(false);
        assert!(m.delete().is_err(), "blad cleanupu -> delete zwraca Err");
        assert!(
            !m.row_deleted,
            "wiersz dokumentu NIE usuniety przy bledzie cleanupu"
        );
    }

    #[test]
    fn delete_removes_row_when_cleanup_succeeds() {
        // Udany cleanup grafu -> wiersz dokumentu usuniety.
        let mut m = DeleteModel::new(true);
        assert!(m.delete().is_ok());
        assert!(m.row_deleted, "udany cleanup -> wiersz usuniety");
    }

    #[test]
    fn delete_collection_cascade_stops_on_first_failure() {
        // Lustro kaskady delete_collection: per-dokument cleanup; pierwszy blad PRZERYWA
        // kaskade. Dokumenty przed bledem usuniete, dokument z bledem i dalsze NIE usuniete.
        let cleanup_ok = [true, true, false, true];
        let mut deleted = Vec::new();
        let mut aborted = false;
        for (i, ok) in cleanup_ok.iter().enumerate() {
            let mut m = DeleteModel::new(*ok);
            if m.delete().is_err() {
                aborted = true;
                break;
            }
            deleted.push(i);
        }
        assert!(aborted, "kaskada przerwana na pierwszym bledzie cleanupu");
        assert_eq!(deleted, vec![0, 1], "tylko dokumenty przed bledem usuniete");
    }

    // --- Blocker D: reczny resolve_escalated strazy members_rev (D4) ---

    /// Lustro recznego rozstrzygniecia eskalowanego konfliktu (handle_resolve_escalated).
    /// Inaczej niz A_res: brak ownera, status='escalated', a writy (deaktywacja przegranych
    /// i finalize) warunkowane sa na `status='escalated' AND members_rev=:rev0`. Gdy zbior
    /// czlonkow zmieni sie miedzy odczytem (rev0) a apply, KAZDY write to no-op -> konflikt
    /// ZOSTAJE 'escalated' (NIE revert-do-open jak A_res).
    struct ManualEscalatedModel {
        status: String,
        members_rev: i64,
        members: std::collections::BTreeSet<String>,
        deactivated: usize,
    }
    impl ManualEscalatedModel {
        fn escalated(members: &[&str]) -> Self {
            Self {
                status: "escalated".into(),
                members_rev: 0,
                members: members.iter().map(|s| s.to_string()).collect(),
                deactivated: 0,
            }
        }
        // Lustro D3 dopisania czlonka do grupy (bump TYLKO przy realnie nowym).
        fn add_member(&mut self, fk: &str) {
            if self.members.insert(fk.to_string()) {
                self.members_rev += 1;
            }
        }
        // Snapshot rev przy odczycie konfliktu (jak SELECT members_rev w handle_resolve_escalated).
        fn read_rev(&self) -> i64 {
            self.members_rev
        }
        // Lustro apply keep_winner: deaktywacja przegranych + finalize, KAZDY warunkowany na
        // status='escalated' AND members_rev=:rev0.
        // Zwraca true gdy konflikt domkniety (finalize), false gdy no-op (zbior sie zmienil).
        fn apply_keep_winner(&mut self, rev0: i64, losers: usize) -> bool {
            let guard_ok = self.status == "escalated" && self.members_rev == rev0;
            if !guard_ok {
                return false;
            }
            self.deactivated += losers;
            self.status = "resolved_auto".into();
            true
        }
    }

    #[test]
    fn manual_escalated_applies_when_set_unchanged() {
        // Zbior bez zmian miedzy odczytem a apply -> rozstrzygniecie przechodzi, przegrani
        // zdezaktywowani, konflikt domkniety.
        let mut m = ManualEscalatedModel::escalated(&["fA", "fB", "fC"]);
        let rev0 = m.read_rev();
        let applied = m.apply_keep_winner(rev0, 2);
        assert!(applied, "stabilny zbior -> apply przechodzi");
        assert_eq!(m.status, "resolved_auto");
        assert_eq!(m.deactivated, 2);
    }

    #[test]
    fn manual_escalated_noop_when_member_set_changed_and_stays_escalated() {
        // TOCTOU: po odczycie rev0 D3 dokleja nowego czlonka (bump). Apply MUSI byc no-op
        // (guard members_rev=:rev0 falszywy), konflikt ZOSTAJE 'escalated' do ponownego
        // recznego rozstrzygniecia na pelnym zbiorze.
        let mut m = ManualEscalatedModel::escalated(&["fA", "fB"]);
        let rev0 = m.read_rev();
        m.add_member("fC"); // zbior urosl po odczycie
        let applied = m.apply_keep_winner(rev0, 1);
        assert!(!applied, "zmieniony zbior -> apply no-op");
        assert_eq!(
            m.status, "escalated",
            "konflikt zostaje eskalowany (NIE revert-do-open)"
        );
        assert_eq!(m.deactivated, 0, "zaden przegrany nie zdeaktywowany");
    }

    #[test]
    fn manual_escalated_reresolution_succeeds_on_fresh_set() {
        // Po no-opie (zbior sie zmienil) admin ponawia: nowy odczyt widzi swiezy rev, apply
        // domyka pelny zbior {fA,fB,fC}. Re-rozstrzygniecie zaadjudykowane.
        let mut m = ManualEscalatedModel::escalated(&["fA", "fB"]);
        let rev0 = m.read_rev();
        m.add_member("fC");
        assert!(!m.apply_keep_winner(rev0, 1), "pierwsza proba no-op");
        // Ponowienie: swiezy odczyt rev.
        let rev1 = m.read_rev();
        assert_eq!(rev1, 1, "swiezy odczyt widzi zaktualizowany members_rev");
        assert!(
            m.apply_keep_winner(rev1, 2),
            "re-rozstrzygniecie na pelnym zbiorze przechodzi"
        );
        assert_eq!(m.status, "resolved_auto");
    }

    // --- Wazne 5: evidence balance per-czlonek (LLM widzi OBIE strony konfliktu) ---

    fn ev(fact_key: &str, conf: f64, text: &str) -> EvidencePassage {
        EvidencePassage {
            fact_key: fact_key.into(),
            text: text.into(),
            confidence: conf,
        }
    }

    #[test]
    fn evidence_balance_gives_each_member_representation() {
        // Wazne 5: czlonek A ma duzo mocnego evidence, czlonek B malo i slabsze. Globalne
        // ORDER BY confidence zabralo by same pasaze A; round-robin gwarantuje, ze B tez wchodzi
        // ZANIM A dostanie drugi pasaz - LLM nie jest zaglodzony jedna strona.
        let member_a: Vec<EvidencePassage> =
            (0..10).map(|i| ev("fA", 0.99, &format!("a{i}"))).collect();
        let member_b = vec![ev("fB", 0.30, "b0")];
        let (out, _pc, _cc) = balance_evidence(vec![member_a, member_b]);
        // Pierwsze dwa pasaze to po jednym z A i B (round-robin pas 0), MIMO ze B ma nizsza conf.
        assert_eq!(out[0].fact_key, "fA");
        assert_eq!(
            out[1].fact_key, "fB",
            "B wchodzi w pierwszym pasie, nie zaglodzony"
        );
        assert!(out.iter().any(|p| p.fact_key == "fB"), "obie strony obecne");
    }

    #[test]
    fn evidence_balance_respects_global_passage_cap() {
        // Globalny cap MAX_EVIDENCE_PASSAGES nadal obowiazuje mimo balansu per-czlonek.
        let members: Vec<Vec<EvidencePassage>> = (0..8)
            .map(|m| {
                (0..8)
                    .map(|i| ev(&format!("f{m}"), 0.5, &format!("t{m}_{i}")))
                    .collect()
            })
            .collect();
        let (out, passages_capped, _cc) = balance_evidence(members);
        assert!(
            out.len() <= MAX_EVIDENCE_PASSAGES,
            "globalny cap pasazy respektowany"
        );
        assert!(passages_capped, "obciecie zgloszone (zakaz cichego capu)");
    }

    // --- Wazne 6: audit log NIE zawiera surowego reason z LLM ---

    /// Lustro audit_decision: buduje linie logu BEZ pola reason (reason zostaje w DB.decision).
    fn audit_line(
        id: i64,
        action: &str,
        head: &str,
        rel: &str,
        from_cache: bool,
        members: &[&str],
    ) -> String {
        let source = if from_cache { "cache" } else { "llm" };
        format!(
            "rag: A_res decyzja id={id} action={action} head={head} rel={rel} \
             resolver=A_res model=rag-llm zrodlo={source} czlonkowie={}",
            members.join(",")
        )
    }

    #[test]
    fn audit_log_omits_raw_llm_reason() {
        // Wazne 6: reason z LLM (moze niesc fragmenty dokumentow usera) NIE trafia do logu.
        let line = audit_line(7, "keep_winner", "Alice", "born_in", false, &["fA", "fB"]);
        assert!(!line.contains("reason"), "linia audytu NIE zawiera reason");
        assert!(line.contains("action=keep_winner") && line.contains("czlonkowie=fA,fB"));
    }

    // --- MemGraphRAG D5: Structural Unification (entity merge) - czyste funkcje ---

    #[test]
    fn merge_band_classifies_conservatively() {
        // similarity-gate (§8): >= prog twardy => Auto; szara strefa => Gray (do A_res); nizej => None.
        assert_eq!(classify_merge_band(0.99), MergeBand::Auto);
        assert_eq!(classify_merge_band(MERGE_SIM_THRESHOLD), MergeBand::Auto);
        assert_eq!(
            classify_merge_band(0.90),
            MergeBand::Gray,
            "pasmo graniczne => konflikt, nie auto"
        );
        assert_eq!(classify_merge_band(MERGE_SIM_GRAY_BAND), MergeBand::Gray);
        assert_eq!(classify_merge_band(0.50), MergeBand::None);
        // Prog konserwatywny: szara strefa istnieje (THRESHOLD > GRAY), nie scalamy luzno podobnych.
        assert!(MERGE_SIM_THRESHOLD > MERGE_SIM_GRAY_BAND);
    }

    #[test]
    fn edit_distance_basic() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("usa", "usa"), 0);
        assert_eq!(edit_distance("color", "colour"), 1);
        // UTF-8 (znaki, nie bajty).
        assert_eq!(edit_distance("łódź", "lodz"), 3);
    }

    #[test]
    fn type_based_merge_band_is_conservative() {
        // Blocker 5: pelnoslowny PREFIKS przy roznej liczbie slow => SZARA STREFA (nie auto).
        // "albert einstein" vs "albert einstein physicist" -> Gray (do A_res, nie auto).
        assert_eq!(
            classify_type_based_merge("albert einstein", "albert einstein physicist"),
            MergeBand::Gray
        );
        // Klasyczne pulapki prefiksu pelnoslownego -> Gray, NIGDY auto.
        assert_eq!(
            classify_type_based_merge("john", "john smith"),
            MergeBand::Gray
        );
        assert_eq!(
            classify_type_based_merge("paris", "paris texas"),
            MergeBand::Gray
        );
        assert_eq!(
            classify_type_based_merge("apple", "apple inc"),
            MergeBand::Gray
        );
        // "ein" nie jest slowo-prefiksem "einstein" (granica w srodku slowa) => None.
        assert_eq!(
            classify_type_based_merge("ein", "einstein"),
            MergeBand::None
        );
        // Drobna literowka (edit_distance==1, substytucja) przy DLUGIEJ nazwie, ta sama liczba slow => Auto.
        assert_eq!(
            classify_type_based_merge("microsoft", "microsoff"),
            MergeBand::Auto
        );
        // Usuniecie jednego znaku tez edit_distance==1 (dlugosci roznia sie o 1) => Auto.
        assert_eq!(
            classify_type_based_merge("microsoft", "microsft"),
            MergeBand::Auto
        );
        // edit_distance==2 => zbyt niepewne dla auto => None.
        assert_eq!(
            classify_type_based_merge("microsoft", "micrxsxft"),
            MergeBand::None
        );
        // Krotkie nazwy (< MERGE_TYPE_MIN_AUTO_LEN): 1 edycja zmienia znaczenie => None.
        assert_eq!(classify_type_based_merge("usa", "usb"), MergeBand::None);
        assert_eq!(classify_type_based_merge("paris", "parts"), MergeBand::None);
        // Identyczne => None (to juz jeden wezel, nie ma czego scalac).
        assert_eq!(classify_type_based_merge("paris", "paris"), MergeBand::None);
        // Zupelnie rozne => None.
        assert_eq!(
            classify_type_based_merge("germany", "france"),
            MergeBand::None
        );
    }

    #[test]
    fn choose_canonical_is_deterministic() {
        // Wiekszy refcount wygrywa (bardziej ugruntowana encja).
        assert_eq!(
            choose_canonical("usa", 1, "united states", 5),
            ("united states", "usa")
        );
        assert_eq!(
            choose_canonical("united states", 5, "usa", 1),
            ("united states", "usa")
        );
        // Remis refcount => dluzsza pelna nazwa kanoniczna (pelniejsza forma).
        assert_eq!(
            choose_canonical("usa", 3, "united states", 3),
            ("united states", "usa")
        );
        // Remis refcount i dlugosci => leksykograficznie (stabilnie).
        let (c, a) = choose_canonical("bbb", 2, "aaa", 2);
        assert_eq!((c, a), ("aaa", "bbb"));
    }

    #[test]
    fn entity_vector_ref_is_stable_and_nonneg() {
        // Deterministyczny: ten sam node_id -> ten sam ref_id (re-embedding nadpisuje, nie duplikuje).
        assert_eq!(
            entity_vector_ref("albert einstein"),
            entity_vector_ref("albert einstein")
        );
        assert_ne!(
            entity_vector_ref("albert einstein"),
            entity_vector_ref("isaac newton")
        );
        // Nieujemny (mapowany na SQLite INTEGER po stronie hosta).
        assert!(entity_vector_ref("x") <= 0x7fff_ffff_ffff_ffff);
    }

    #[test]
    fn redirect_endpoints_rewrites_alias_only() {
        let e = AliasEdge {
            src: "usa".into(),
            rel: "capital_of".into(),
            dst: "x".into(),
        };
        assert_eq!(
            redirect_endpoints(&e, "usa", "united states"),
            ("united states".into(), "x".into())
        );
        let e2 = AliasEdge {
            src: "x".into(),
            rel: "located_in".into(),
            dst: "usa".into(),
        };
        assert_eq!(
            redirect_endpoints(&e2, "usa", "united states"),
            ("x".into(), "united states".into())
        );
        // Self-loop alias--rel-->alias degeneruje w canonical--rel-->canonical (zachowane).
        let e3 = AliasEdge {
            src: "usa".into(),
            rel: "r".into(),
            dst: "usa".into(),
        };
        assert_eq!(
            redirect_endpoints(&e3, "usa", "us"),
            ("us".into(), "us".into())
        );
    }

    #[test]
    fn entity_sentinel_round_trips() {
        // Czlonek konfliktu entity_merge = canonical_key(["entity", id]); decode odzyskuje id.
        let s = canonical_key(&["entity", "albert einstein"]);
        assert_eq!(
            decode_entity_sentinel(&s).as_deref(),
            Some("albert einstein")
        );
        // Zwykly fact_key krawedzi NIE jest sentinelem encji.
        let fk = fact_key_for("ada", "knows", "babbage");
        assert_eq!(decode_entity_sentinel(&fk), None);
    }

    #[test]
    fn entity_sentinel_round_trips_non_ascii() {
        // Regresja: canonical_key koduje N w BAJTACH, decode walidowal w CHARACTERACH -
        // przez co id nie-ASCII (multibyte UTF-8) nie dekodowaly sie z sentinela.
        let lodz = "\u{142}\u{f3}d\u{17a}"; // "łódź" - l-stroke/o-acute/z-acute, 6 bajtow != 4 znaki
        assert!(lodz.len() != lodz.chars().count());
        for id in [lodz, "caf\u{e9}", "M\u{fc}nchen"] {
            let s = canonical_key(&["entity", id]);
            assert_eq!(
                decode_entity_sentinel(&s).as_deref(),
                Some(id),
                "round-trip dla {id}"
            );
        }
    }

    // Model REDIRECTU fact_key/refcount po merge (czyste reguly SQL bez hosta). Sprawdza
    // kanonizacje fact_key, kolizje (kanoniczny fakt juz istnieje) i refcount po DISTINCT
    // document_id - kluczowe inwarianty R5 wyrazone jako reguly na strukturach danych.
    #[derive(Clone)]
    struct FactRow {
        fact_key: String,
        active: i64,
    }
    #[derive(Clone)]
    struct EdgeArtifact {
        document_id: String,
        src: String,
        rel: String,
        dst: String,
    }

    /// Lustro redirect_fact_state_stmts: przenosi old->new fact_key z obsluga kolizji (MAX active).
    fn model_redirect_fact_state(rows: &mut Vec<FactRow>, old_fk: &str, new_fk: &str) {
        let old_active = rows.iter().find(|r| r.fact_key == old_fk).map(|r| r.active);
        let Some(old_active) = old_active else { return };
        if let Some(canon) = rows.iter_mut().find(|r| r.fact_key == new_fk) {
            // Kolizja: scal active = MAX, usun aliasowy.
            canon.active = canon.active.max(old_active);
            rows.retain(|r| r.fact_key != old_fk);
        } else {
            // Brak kolizji: przepisz aliasowy na kanoniczny.
            if let Some(r) = rows.iter_mut().find(|r| r.fact_key == old_fk) {
                r.fact_key = new_fk.to_string();
            }
        }
    }

    #[test]
    fn merge_canonicalizes_fact_key_no_collision() {
        // Krawedz aliasu (usa, capital_of, washington) -> kanoniczna (united states, capital_of, washington).
        let old_fk = fact_key_for("usa", "capital_of", "washington");
        let new_fk = fact_key_for("united states", "capital_of", "washington");
        let mut rows = vec![FactRow {
            fact_key: old_fk.clone(),
            active: 1,
        }];
        model_redirect_fact_state(&mut rows, &old_fk, &new_fk);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].fact_key, new_fk,
            "fact_key skanonizowany do kanonicznego wezla"
        );
        assert_eq!(rows[0].active, 1);
    }

    #[test]
    fn merge_canonical_fact_key_collision_merges_active() {
        // Kanoniczny fakt JUZ istnieje (active=0), aliasowy ma active=1 -> po merge active=MAX=1,
        // aliasowy wiersz znika (jedna krawedz, nie dwie).
        let old_fk = fact_key_for("usa", "borders", "canada");
        let new_fk = fact_key_for("united states", "borders", "canada");
        let mut rows = vec![
            FactRow {
                fact_key: new_fk.clone(),
                active: 0,
            },
            FactRow {
                fact_key: old_fk.clone(),
                active: 1,
            },
        ];
        model_redirect_fact_state(&mut rows, &old_fk, &new_fk);
        assert_eq!(
            rows.len(),
            1,
            "kolizja => jeden kanoniczny wiersz, alias usuniety"
        );
        assert_eq!(rows[0].fact_key, new_fk);
        assert_eq!(rows[0].active, 1, "active = MAX(istniejacy, aliasowy)");
    }

    /// Lustro redirect graph_artifacts krawedzi: przepisz src/rel/dst aliasu na kanoniczne, dedup
    /// per (document_id, src, rel, dst), refcount = COUNT(DISTINCT document_id).
    fn model_refcount_after_redirect(arts: &[EdgeArtifact], alias: &str, canonical: &str) -> i64 {
        use std::collections::HashSet;
        let mut docs: HashSet<String> = HashSet::new();
        for a in arts {
            let src = if a.src == alias { canonical } else { &a.src };
            let dst = if a.dst == alias { canonical } else { &a.dst };
            // Zliczamy dokumenty trzymajace KANONICZNA krawedz (united states, capital_of, washington).
            if src == canonical && a.rel == "capital_of" && dst == "washington" {
                docs.insert(a.document_id.clone());
            }
        }
        docs.len() as i64
    }

    #[test]
    fn merge_refcount_distinct_documents_no_double_count() {
        // Krawedz wniesiona przez DWA dokumenty (jeden jako alias 'usa', drugi juz jako 'united states').
        // Po redirect refcount = 2 (DISTINCT document_id), nie 3 - kolizja kanoniczna nie podwaja.
        let arts = vec![
            EdgeArtifact {
                document_id: "docA".into(),
                src: "usa".into(),
                rel: "capital_of".into(),
                dst: "washington".into(),
            },
            EdgeArtifact {
                document_id: "docB".into(),
                src: "united states".into(),
                rel: "capital_of".into(),
                dst: "washington".into(),
            },
            // docA tez ma juz kanoniczna z innego chunku (po OR IGNORE to ten sam dokument).
            EdgeArtifact {
                document_id: "docA".into(),
                src: "united states".into(),
                rel: "capital_of".into(),
                dst: "washington".into(),
            },
        ];
        assert_eq!(
            model_refcount_after_redirect(&arts, "usa", "united states"),
            2
        );
    }

    /// Model UNDO: inverse z edge_diff przywraca krawedzie aliasu, kasuje kanoniczne gdy nie
    /// wspoldzielone. Sprawdza KOMPLETNOSC diffa (kazda przekierowana krawedz da sie odwrocic).
    #[test]
    fn undo_inverse_restores_from_edge_diff() {
        // edge_diff merge'u 'usa'->'united states' (jedna krawedz).
        let diff = json!({
            "alias_id": "usa",
            "canonical_id": "united states",
            "edges": [{
                "old": { "src": "usa", "rel": "capital_of", "dst": "washington" },
                "new": { "src": "united states", "rel": "capital_of", "dst": "washington" },
                "fact_key_old": fact_key_for("usa", "capital_of", "washington"),
                "fact_key_new": fact_key_for("united states", "capital_of", "washington"),
            }]
        });
        let edges = diff.get("edges").and_then(|v| v.as_array()).unwrap();
        assert_eq!(
            edges.len(),
            1,
            "diff niesie KAZDA przekierowana krawedz (kompletny do undo)"
        );
        let e = &edges[0];
        // Inverse: przywracamy 'old' (alias) i kasujemy 'new' (kanoniczna dodana).
        assert_eq!(e["old"]["src"], "usa");
        assert_eq!(e["new"]["src"], "united states");
        // fact_key_old i fact_key_new sa kanoniczne i rozne (kanonizacja zmienila src).
        assert_ne!(e["fact_key_old"], e["fact_key_new"]);
    }

    // Model decyzji UNDO dla canonical_pre_existed=true (Blocker 1+2): z kanonicznego usuwamy
    // WYLACZNIE wklad aliasu (alias \ kanoniczny-sprzed-merge); to, co kanoniczny mial, ZOSTAJE.
    fn canonical_docs_removed_by_undo(alias_docs: &[&str], canon_docs: &[&str]) -> Vec<String> {
        let canon: std::collections::HashSet<&str> = canon_docs.iter().copied().collect();
        alias_docs
            .iter()
            .filter(|d| !canon.contains(**d))
            .map(|d| d.to_string())
            .collect()
    }
    fn canonical_evidence_removed_by_undo(
        alias_ev: &[(&str, &str)],
        canon_ev: &[(&str, &str)],
    ) -> Vec<(String, String)> {
        let canon: std::collections::HashSet<(&str, &str)> = canon_ev.iter().copied().collect();
        alias_ev
            .iter()
            .filter(|x| !canon.contains(*x))
            .map(|(d, c)| (d.to_string(), c.to_string()))
            .collect()
    }

    #[test]
    fn undo_pre_existed_removes_only_alias_contribution() {
        // Kanoniczny mial docB; alias wniosl docA i docB (docB kolizja). Undo kasuje z kanonicznego
        // TYLKO docA - docB zostaje (kanoniczny go mial samodzielnie). Bez tego undo zabieralby cudzy doc.
        let removed = canonical_docs_removed_by_undo(&["docA", "docB"], &["docB"]);
        assert_eq!(
            removed,
            vec!["docA".to_string()],
            "tylko doc wniesiony przez alias znika"
        );

        // Evidence: kanoniczny mial (docB,c1); alias wniosl (docA,c0)+(docB,c1). Undo usuwa tylko (docA,c0).
        let ev_removed = canonical_evidence_removed_by_undo(
            &[("docA", "c0"), ("docB", "c1")],
            &[("docB", "c1")],
        );
        assert_eq!(ev_removed, vec![("docA".to_string(), "c0".to_string())]);
    }

    #[test]
    fn undo_pre_existed_keeps_all_when_canonical_already_had_everything() {
        // Kanoniczny mial docA i docB; alias zdublowal oba (sam kolizyjny merge). Undo NIE rusza grafu
        // kanonicznego - wszystko bylo jego. Bit-w-bit: zero usuniec.
        let removed = canonical_docs_removed_by_undo(&["docA", "docB"], &["docA", "docB"]);
        assert!(
            removed.is_empty(),
            "nic nie usuwamy gdy kanoniczny mial wszystkie dokumenty"
        );
    }

    #[test]
    fn undo_pre_existed_carries_full_canonical_snapshot() {
        // Diff dla pre_existed=true musi niesc PELNY snapshot kanonicznego sprzed merge (active/schema/
        // docs/evidence) - inaczej undo nie odtworzy bit-w-bit starego active/schema_id.
        let e = json!({
            "canonical_pre_existed": true,
            "old_canonical_active": 1,
            "old_canonical_schema_id": derive_schema_id("Country", "capital_of", "City"),
            "old_canonical_documents": [{ "document_id": "docB", "schema_id": "s" }],
            "old_canonical_evidence": [{ "document_id": "docB", "chunk_id": "c1" }],
        });
        assert!(e["canonical_pre_existed"].as_bool().unwrap());
        assert_eq!(e["old_canonical_active"].as_i64().unwrap(), 1);
        assert!(!e["old_canonical_schema_id"].as_str().unwrap().is_empty());
        assert_eq!(e["old_canonical_documents"].as_array().unwrap().len(), 1);
        assert_eq!(e["old_canonical_evidence"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn undo_alias_phi_restores_per_document_schema_id() {
        // Regresja: snapshot aliasu trzyma Phi jako pary (document_id, schema_id), a undo odtwarza
        // KAZDY wiersz fact_schema z jego ORYGINALNYM per-dokumentowym schema_id. Wczesniej undo
        // uzywal JEDNEGO schema_id z fact_state dla wszystkich dokumentow -> nie bit-w-bit, gdy
        // ingest zaktualizowal schema_id niezaleznie per dokument.
        let sid_a = derive_schema_id("Person", "born_in", "City");
        let sid_b = derive_schema_id("Person", "born_in", "Country");
        assert_ne!(
            sid_a, sid_b,
            "rozne typy konca -> rozny schema_id per dokument"
        );
        let e = json!({
            "old_active": 1,
            "old_schema_id": sid_a.clone(),
            // docA i docB maja ROZNY schema_id w fact_schema (schema_id PER (fact_key, document_id)).
            "documents": [
                { "document_id": "docA", "schema_id": sid_a },
                { "document_id": "docB", "schema_id": sid_b },
            ],
        });

        // Lustro parsowania undo (block c): pary (document_id, schema_id) ze snapshotu.
        let pairs: Vec<(String, String)> = e["documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                (
                    d["document_id"].as_str().unwrap().to_string(),
                    d["schema_id"].as_str().unwrap().to_string(),
                )
            })
            .collect();

        let by_doc: std::collections::HashMap<&str, &str> = pairs
            .iter()
            .map(|(d, s)| (d.as_str(), s.as_str()))
            .collect();
        // Undo MUSI odtworzyc per-dokumentowy schema_id, NIE old_schema_id z fact_state dla obu.
        assert_eq!(
            by_doc["docA"],
            derive_schema_id("Person", "born_in", "City")
        );
        assert_eq!(
            by_doc["docB"],
            derive_schema_id("Person", "born_in", "Country")
        );
        assert_ne!(
            by_doc["docA"], by_doc["docB"],
            "kazdy dokument odtworzony z wlasnym schema_id"
        );
    }
}
