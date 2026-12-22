// =============================================================================
// Plik: mesh/inference_proxy.rs
// Opis: Obsluga odwrotnych QUIC requestow od kontenerow. Kontenery moga
//       otwierac strumienie bi-directional na istniejacym polaczeniu, aby
//       wyslac ModelRequest do routera (np. sidecar wola STT/TTS).
// =============================================================================

use crate::routing::Router;

use dashmap::DashMap;
use std::sync::OnceLock;
use tracing::{debug, error, info, warn};

pub use crate::meeting::flow_turn::ReverseCaller;

/// Cache `meeting_key -> session_id` współdzielony przez wszystkie wywołania
/// `persist_meeting_event`. Każdy MeetingEvent (TranscriptEntry, RosterSnapshot,
/// BackendUpdate, …) trafia do reverse handlera setki razy w trakcie spotkania -
/// `get_or_create_session` to synchroniczny rusqlite call (~5–30 ms). Cache redukuje
/// to do ~50 ns DashMap hit po pierwszym uderzeniu w danej sesji.
///
/// Wpisy są ważne do końca procesu (sesje nie są usuwane w trakcie życia routera).
/// Gdy admin usunie meeting w GUI, wywołanie `invalidate_meeting_session` musi
/// wyczyścić wpis - inaczej kolejny event z tym kluczem trafiłby na zerwany
/// foreign-key. Obecnie żadna ścieżka produkcyjna nie kasuje sesji, więc helper
/// czeka na podpięcie przy delete-meeting endpoint.
fn meeting_session_cache() -> &'static DashMap<String, i64> {
    static CACHE: OnceLock<DashMap<String, i64>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

/// Czyści wpis cache `meeting_key -> session_id`. Wołane przy usunięciu sesji
/// z DB (delete meeting endpoint). Jeśli nic nie ma w cache - no-op.
pub fn invalidate_meeting_session(meeting_key: &str) {
    meeting_session_cache().remove(meeting_key);
}

/// Sidecar payload policy for the unary reverse path.
///
/// A mesh peer (`caller = None`) goes through `authorize_mesh_peer_request`.
/// A sidecar (`caller = Some`) is a container Core spawned: it may only drive
/// the meeting it was spawned for, so every payload that names a meeting goes
/// through `lookup_owned_session`, and every payload that would turn Core into
/// an anonymous inference proxy (embeddings, vision, rerank, camera-cv, …) is
/// refused outright - the bot has no use for them and they would run without a
/// user context, model ACL or quota.
///
/// `Completion` and `PromptFetch` stay reachable because the meeting
/// summarizer runs inside the sidecar, but both are bound to an owned meeting
/// through the `meeting_id` request metadata.
fn authorize_sidecar_request(
    router: &Router,
    request: &tentaflow_protocol::ModelRequest,
    caller: &ReverseCaller,
) -> Result<(), String> {
    use tentaflow_protocol::ModelPayload;

    let Some(ref db) = router.db else {
        return Err("reverse request from a sidecar needs a database".to_string());
    };
    let meta_meeting_id =
        || -> Option<&str> {
            request.metadata.as_ref()?.iter().find_map(|(k, v)| {
                (k == "meeting_id" && !v.trim().is_empty()).then_some(v.as_str())
            })
        };
    let owned = |meeting_id: Option<&str>| -> Result<(), String> {
        let meeting_id = meeting_id.ok_or_else(|| {
            "reverse request from a sidecar must carry the meeting_id it owns".to_string()
        })?;
        crate::meeting::flow_turn::lookup_owned_session(db, meeting_id, caller).map(|_| ())
    };

    match &request.payload {
        ModelPayload::Audio(_) | ModelPayload::Completion(_) | ModelPayload::PromptFetch(_) => {
            owned(meta_meeting_id())
        }
        ModelPayload::MeetingEvent(event) => owned(Some(event.meeting_key.as_str())),
        other => Err(format!(
            "payload {:?} is not accepted from service '{}'",
            std::mem::discriminant(other),
            caller.service_name
        )),
    }
}

/// Mesh peer payload policy for the unary forward path.
///
/// A trust-paired node forwards inference its own router could not serve, so
/// inference payloads pass. Meeting payloads are different: only the sidecar
/// Core spawned for a meeting produces them, and it is bound to that meeting by
/// `authorize_sidecar_request`. A peer has no such binding, so accepting them
/// here would let any node in the fleet write into, or read prompts on behalf
/// of, a meeting it has nothing to do with.
fn authorize_mesh_peer_request(request: &tentaflow_protocol::ModelRequest) -> Result<(), String> {
    use tentaflow_protocol::ModelPayload;

    match &request.payload {
        ModelPayload::MeetingEvent(_) | ModelPayload::PromptFetch(_) => Err(
            "meeting payloads are accepted only from the sidecar that owns the meeting"
                .to_string(),
        ),
        _ => Ok(()),
    }
}

/// Dispatchuje odwrotny request przez odpowiednia metode Routera. Dostepne
/// publicznie zeby forward handler mesh mogl uzyc tej samej sciezki.
/// `caller` identifies a sidecar that opened the stream back to Core; mesh
/// forwarding passes `None` (trust-paired peer, mesh peer policy).
pub async fn dispatch_reverse_request(
    router: &Router,
    request: tentaflow_protocol::ModelRequest,
    caller: Option<&ReverseCaller>,
) -> tentaflow_protocol::ModelResponse {
    use tentaflow_protocol::*;

    let request_id = request.request_id.clone();

    let authorized = match caller {
        Some(caller) => authorize_sidecar_request(router, &request, caller),
        None => authorize_mesh_peer_request(&request),
    };
    if let Err(message) = authorized {
        warn!(
            request_id = %request_id,
            service = caller.map(|c| c.service_name.as_str()).unwrap_or("mesh peer"),
            "reverse request refused: {message}"
        );
        return ModelResponse {
            request_id,
            result: ModelResult::Error(ErrorInfo {
                error_type: ErrorType::Unauthorized,
                message,
                details: None,
            }),
            metrics: None,
        };
    }

    // Codex R3b.7 H2: anti-loop. Forwarding peer carries hop count in
    // metadata (key `x-tentaflow-mesh-hop`). Refuse when we are at or
    // past `MAX_HOP_COUNT` - A→B→A cycles would otherwise reset hop
    // tracking on each node and run forever.
    if let Some(meta) = request.metadata.as_ref() {
        for (k, v) in meta {
            if k == crate::services::runtime::context::MESH_HOP_HEADER {
                if let Ok(received_hop) = v.parse::<u8>() {
                    if received_hop >= crate::services::runtime::context::MAX_HOP_COUNT {
                        warn!(
                            request_id = %request_id,
                            hop = received_hop,
                            limit = crate::services::runtime::context::MAX_HOP_COUNT,
                            "rejecting reverse mesh request: hop limit exceeded"
                        );
                        return ModelResponse {
                            request_id: request_id.clone(),
                            result: ModelResult::Error(ErrorInfo {
                                error_type: ErrorType::InvalidRequest,
                                message: format!(
                                    "mesh hop limit {} reached - refusing re-forward",
                                    crate::services::runtime::context::MAX_HOP_COUNT
                                ),
                                details: None,
                            }),
                            metrics: None,
                        };
                    }
                }
                break;
            }
        }
    }

    match request.payload {
        ModelPayload::Audio(audio_payload) => {
            // Meeting context - bot dopisuje "meeting_id" do ModelRequest.metadata
            // przy kazdym STT requescie. Router uzywa go jako klucza do
            // voice_temp_speakers i transcript_store.
            let meeting_id: Option<String> = request.metadata.as_ref().and_then(|kv| {
                kv.iter()
                    .find(|(k, _)| k == "meeting_id")
                    .map(|(_, v)| v.clone())
            });

            // Diarization runs concurrently with STT (both read the same
            // segment); the join happens once the transcript is known.
            let diarization = match (&audio_payload.operation, meeting_id.as_deref()) {
                (AudioOperation::STT { audio_data, .. }, Some(mid)) => {
                    crate::meeting::flow_turn::spawn_diarization(
                        router.db.clone(),
                        Some(audio_data.as_slice()),
                        mid,
                    )
                }
                _ => crate::meeting::flow_turn::spawn_diarization(None, None, ""),
            };

            match router
                .route_audio_via_protocol(&audio_payload.operation)
                .await
            {
                Ok(response) => {
                    // Jesli to STT (Text result), zapisz do transcript_store dla GUI Bot Status
                    if let ModelResult::Audio(ref audio_result) = response.result {
                        if let AudioResultData::Text(ref text) = audio_result.data {
                            if let Some(ref mid) = meeting_id {
                                crate::meeting::flow_turn::record_transcript(
                                    mid,
                                    text,
                                    &audio_result.model,
                                    diarization,
                                )
                                .await;
                            } else if !text.trim().is_empty() {
                                crate::routing::transcript_store::push(
                                    crate::routing::transcript_store::TranscriptBuilder::new(
                                        text.clone(),
                                        audio_result.model.clone(),
                                    ),
                                );
                                // Metrics only - a transcript is participant
                                // speech and must not land in the log.
                                info!(
                                    model = %audio_result.model,
                                    chars = text.chars().count(),
                                    "transcript recorded without meeting context"
                                );
                            }
                        }
                    }
                    response
                }
                Err(e) => make_error_response(request_id, &format!("Błąd routingu audio: {}", e)),
            }
        }

        ModelPayload::Completion(ref completion_payload) => {
            match build_chat_request(completion_payload) {
                Ok(chat_request) => {
                    // Codex R3b.8 round 2 H1: dispatch through executor
                    // directly with `hop_count = MAX_HOP_COUNT` so a peer
                    // cannot push us into A→B→A bouncing. `route_chat_completion`
                    // would build a fresh `ExecutionContext` with hop=0,
                    // which loses the cross-mesh hop boundary.
                    let executor_snapshot = router.executor().clone();
                    let Some(executor) = executor_snapshot else {
                        return make_error_response(
                            request_id,
                            "router executor not wired for mesh-reverse chat",
                        );
                    };
                    // §2.5 - the originating user stays on the initiator's
                    // node; the acting identity here is the mesh peer.
                    let mut exec_ctx = crate::services::runtime::context::ExecutionContext::new(
                        None,
                        crate::flow_engine::dispatcher::FlowOrigin::Mesh,
                        crate::flow_engine::dispatcher::FlowActor::system_component("mesh_peer"),
                    );
                    exec_ctx.hop_count = crate::services::runtime::context::MAX_HOP_COUNT;
                    // EXEMPT-MESH-INBOUND (stage 3d v1.5): mesh reverse chat -
                    // peer forwarduje request, my wykonujemy direct executor
                    // żeby zachować ultra-low latency LAN budżet. Flow żyje
                    // po stronie inicjatora (Node A), peer = remote backend
                    // call. Plan v1.5: jeden z 3 dozwolonych wyjątków
                    // (chat tutaj + STT routing/stt.rs:301 + embeddings
                    // routing/embeddings.rs:222), wszystkie wywoływane
                    // wyłącznie z mesh reverse path.
                    let chat_response =
                        match executor.execute_chat(chat_request, &mut exec_ctx).await {
                            Ok(r) => r,
                            Err(e) => {
                                return make_error_response(
                                    request_id,
                                    &format!("Błąd chat completion: {}", e),
                                );
                            }
                        };
                    let text = chat_response
                        .choices
                        .first()
                        .and_then(|c| c.message.content.as_ref())
                        .map(|c| match c {
                            crate::api::openai::types::MessageContent::Text(t) => t.clone(),
                            crate::api::openai::types::MessageContent::Parts(parts) => parts
                                .iter()
                                .filter_map(|p| {
                                    if let crate::api::openai::types::ContentPart::Text { text } = p
                                    {
                                        Some(text.as_str())
                                    } else {
                                        None
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join(""),
                        })
                        .unwrap_or_default();
                    let reasoning_content = chat_response
                        .choices
                        .first()
                        .and_then(|c| c.message.reasoning_content.clone());
                    let metrics = crate::routing::chat::completion_metrics(
                        &chat_response.model,
                        chat_response.usage.as_ref(),
                    );

                    ModelResponse {
                        request_id,
                        result: ModelResult::Completion(CompletionResult {
                            text,
                            reasoning_content,
                            model: chat_response.model,
                            finish_reason: chat_response
                                .choices
                                .first()
                                .and_then(|c| c.finish_reason.clone()),
                            tool_calls: None,
                            detected_intent: None,
                            detected_tools: None,
                            transcribed_text: None,
                            speaker_id: None,
                            speaker_name: None,
                        }),
                        metrics,
                    }
                }
                Err(e) => make_error_response(request_id, &e),
            }
        }

        ModelPayload::Embeddings(ref emb_payload) => {
            match router
                .route_embeddings_via_quic(&emb_payload.model, emb_payload.input.clone())
                .await
            {
                Ok(response) => response,
                Err(e) => make_error_response(request_id, &format!("Błąd embeddings: {}", e)),
            }
        }

        ModelPayload::PromptFetch(req) => {
            // Kontener (np. meeting-bot) pobiera treść promptu z DB routera -
            // jedno źródło prawdy zamiast kopiowania seed-a po stronie obrazu.
            let Some(ref pool) = router.db else {
                return make_error_response(request_id, "PromptFetch: router bez DB");
            };
            handle_prompt_fetch(pool, request_id, req)
        }

        ModelPayload::MeetingEvent(event) => {
            // Bot meetingowy otwiera reverse stream i pcha eventy summary/action
            // items. Router resolvuje meeting_key -> session_id przez get_or_create
            // (bot moze miec inny widok sesji niz DB, np. przy restarcie routera).
            let Some(ref pool) = router.db else {
                return make_error_response(request_id, "MeetingEvent persist: router bez DB");
            };

            // Zachowujemy kopie do live broadcastu przed move do persist.
            // Persist moze nie zapisywac danego wariantu do DB (TranscriptEntry,
            // RosterSnapshot, BackendUpdate tylko logują), ale broadcastujemy
            // WSZYSTKIE - GUI potrzebuje pełnego stream'u do live view.
            let live_event = tentaflow_protocol::MeetingLiveEvent {
                meeting_key: event.meeting_key.clone(),
                timestamp_ms: event.timestamp_ms,
                payload: event.payload.clone(),
            };
            // VideoFrame wyzwala vision pipeline (face → emotion + age/gender)
            // - wynik leci jako osobny event `ParticipantAttributes` na ten
            // sam broadcast bus. Pipeline ma własny throttle 1 inf/2s per
            // uczestnik, więc bezpiecznie wołamy go na każdy frame.
            if let tentaflow_protocol::MeetingEventPayload::VideoFrame {
                participant_id,
                name,
                ts_ms,
                jpeg,
            } = &live_event.payload
            {
                crate::routing::video_pipeline::maybe_spawn_inference(
                    pool.clone(),
                    live_event.meeting_key.clone(),
                    live_event.timestamp_ms,
                    participant_id.clone(),
                    name.clone(),
                    *ts_ms,
                    jpeg.clone(),
                );
            }
            match persist_meeting_event(pool, event) {
                Ok(()) => {
                    crate::dispatch::meeting_live_broadcast::publish(live_event);
                    ModelResponse {
                        request_id,
                        result: ModelResult::Completion(CompletionResult {
                            text: String::new(),
                            reasoning_content: None,
                            model: String::new(),
                            finish_reason: Some("stop".to_string()),
                            tool_calls: None,
                            detected_intent: None,
                            detected_tools: None,
                            transcribed_text: None,
                            speaker_id: None,
                            speaker_name: None,
                        }),
                        metrics: None,
                    }
                }
                Err(e) => make_error_response(request_id, &e),
            }
        }

        ModelPayload::Rerank(ref rerank_payload) => {
            match router.route_rerank_via_quic(rerank_payload).await {
                Ok(response) => response,
                Err(e) => make_error_response(request_id, &format!("Błąd rerank: {}", e)),
            }
        }

        // Documents (typed surface `/v1/infer`, detektory struktury) - peer bez
        // lokalnego serwisu Documents forwarduje obraz strony w DocumentInferPayload.
        // Mesh hop binarny (image_bytes serde_bytes); route_documents_via_protocol
        // gada z lokalnym serwisem przez REST `/v1/infer`. Fundament flow-ingestu RAG.
        ModelPayload::Documents(ref documents_payload) => {
            match router.route_documents_via_protocol(documents_payload).await {
                Ok(response) => response,
                Err(e) => make_error_response(request_id, &format!("Błąd documents: {}", e)),
            }
        }

        // Vision-chat (VLM przez /v1/chat/completions, np. nemotron-parse) - peer
        // forwarduje obraz strony w VisionPayload. Bez tego ramienia parse PDF z
        // węzła bez lokalnego modelu vision padał (catch-all). Mesh hop binarny;
        // route_vision_via_protocol gada z lokalnym serwisem przez REST.
        ModelPayload::Vision(ref vision_payload) => {
            match router.route_vision_via_protocol(vision_payload).await {
                Ok(response) => response,
                Err(e) => make_error_response(request_id, &format!("Błąd vision: {}", e)),
            }
        }

        // CameraCv (typed surface, operacje CV na klatkach z kamer) - peer bez
        // lokalnego modelu CV forwarduje klatki w CameraCvPayload (serde_bytes,
        // mesh hop binarny). Wykonujemy przez executor z hop_count na limicie
        // (jak ramię Completion) - resolver trafi Local(Embedded) na tym węźle,
        // a ewentualna próba re-forwardu pada na hop-limit zamiast krążyć A→B→A.
        ModelPayload::CameraCv(ref cv_payload) => {
            let Some(executor) = router.executor() else {
                return make_error_response(
                    request_id,
                    "router executor not wired for mesh-reverse camera-cv",
                );
            };
            match build_camera_cv_request(cv_payload) {
                Ok(cv_request) => {
                    // §2.5 - the originating user stays on the initiator's
                    // node; the acting identity here is the mesh peer.
                    let mut exec_ctx = crate::services::runtime::context::ExecutionContext::new(
                        None,
                        crate::flow_engine::dispatcher::FlowOrigin::Mesh,
                        crate::flow_engine::dispatcher::FlowActor::system_component("mesh_peer"),
                    );
                    exec_ctx.hop_count = crate::services::runtime::context::MAX_HOP_COUNT;
                    match executor.execute_camera_cv(cv_request, &mut exec_ctx).await {
                        Ok(result) => ModelResponse {
                            request_id,
                            result: ModelResult::CameraCv(result),
                            metrics: None,
                        },
                        Err(e) => {
                            make_error_response(request_id, &format!("Błąd camera-cv: {}", e))
                        }
                    }
                }
                Err(e) => make_error_response(request_id, &e),
            }
        }

        _ => make_error_response(
            request_id,
            &format!(
                "Nieobsługiwany typ payload w reverse request: {:?}",
                std::mem::discriminant(&request.payload)
            ),
        ),
    }
}

/// Tworzy ChatCompletionRequest z CompletionPayload.
fn build_chat_request(
    payload: &tentaflow_protocol::CompletionPayload,
) -> Result<crate::api::openai::types::ChatCompletionRequest, String> {
    use crate::api::openai::types::{ChatCompletionRequest, Message, MessageContent};

    let mut messages: Vec<Message> = payload
        .messages
        .iter()
        .map(|m| Message {
            role: m.role.clone(),
            content: Some(MessageContent::Text(m.content.clone())),
            reasoning_content: m.reasoning_content.clone(),
            ..Default::default()
        })
        .collect();

    // Codex R3b.8 round 2 M2: prompt-only `CompletionPayload` (legacy
    // peers that still send `prompt: Some(_)` with empty `messages`).
    // Pre-cutover `route_completion_via_protocol` accepted both shapes;
    // now we synthesise a single `user`-role message from the prompt so
    // the executor receives chat-shaped input.
    if messages.is_empty() {
        if let Some(prompt) = payload.prompt.as_ref().filter(|p| !p.is_empty()) {
            messages.push(Message {
                role: "user".to_string(),
                content: Some(MessageContent::Text(prompt.clone())),
                ..Default::default()
            });
        } else {
            return Err("CompletionPayload has neither messages nor prompt".to_string());
        }
    }

    Ok(ChatCompletionRequest {
        reasoning_effort: None,
        modalities: None,
        audio: None,
        model: payload.model.clone(),
        messages,
        temperature: payload.temperature,
        max_tokens: payload.max_tokens,
        stream: false,
        stream_options: None,
        top_p: payload.top_p,
        frequency_penalty: None,
        presence_penalty: payload.presence_penalty,
        stop: payload.stop.clone(),
        user: None,
        response_format: None,
        tools: None,
        tool_choice: None,
        n: None,
        memory_options: None,
        audio_input: None,
        extra: Default::default(),
    })
}

/// Buduje lokalny `CameraCvRequest` z mesh-owego `CameraCvPayload`.
/// Klatki Rgb24 przechodzą wprost do `Arc<[u8]>` (jedna kopia z bufora CBOR);
/// Jpeg jest dekodowany do RGB24 crate'em `image` - wymiary bierzemy z
/// dekodera, nie z pól payloadu.
fn build_camera_cv_request(
    payload: &tentaflow_protocol::CameraCvPayload,
) -> std::result::Result<crate::services::runtime::local_cv::CameraCvRequest, String> {
    use crate::services::runtime::local_cv::{CameraCvOpLocal, CameraCvRequest};
    use tentaflow_protocol::CameraCvOp;

    let op = match &payload.op {
        CameraCvOp::Detect { frames, threshold } => CameraCvOpLocal::Detect {
            frames: frames
                .iter()
                .map(decode_cv_frame)
                .collect::<std::result::Result<Vec<_>, _>>()?,
            threshold: *threshold,
        },
        CameraCvOp::ClassifyState { crop } => CameraCvOpLocal::ClassifyState {
            crop: decode_cv_frame(crop)?,
        },
        CameraCvOp::Ocr { crop, mode } => CameraCvOpLocal::Ocr {
            crop: decode_cv_frame(crop)?,
            mode: mode.clone(),
        },
    };

    Ok(CameraCvRequest {
        model: payload.model.clone(),
        op,
    })
}

/// Twardy limit rozmiaru pojedynczej zdekodowanej klatki RGB przychodzącej
/// z mesh: 1080p RGB to ~6.2 MB, więc 32 MiB to bezpieczny sufit dla
/// pojedynczej ramki - większe wymiary to błędny lub złośliwy payload.
const MAX_CV_RGB_BYTES: usize = 32 * 1024 * 1024;

/// Liczy rozmiar bufora RGB24 (`width * height * 3`) dla klatki z mesh -
/// to granica zdalnego inputu, więc odrzuca wymiary zerowe, przepełnienie
/// mnożenia (`checked_mul`) i przekroczenie `MAX_CV_RGB_BYTES`.
fn checked_cv_rgb_bytes(width: u32, height: u32) -> std::result::Result<usize, String> {
    if width == 0 || height == 0 {
        return Err(format!(
            "camera-cv: klatka o zerowym wymiarze {}x{}",
            width, height
        ));
    }
    let bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| {
            format!(
                "camera-cv: wymiary klatki {}x{} przepełniają usize",
                width, height
            )
        })?;
    if bytes > MAX_CV_RGB_BYTES {
        return Err(format!(
            "camera-cv: klatka {}x{} ({} bajtów RGB) przekracza limit {} bajtów",
            width, height, bytes, MAX_CV_RGB_BYTES
        ));
    }
    Ok(bytes)
}

/// Dekoduje pojedynczą klatkę mesh (`CvFrame`) do lokalnego wariantu RGB24.
/// Rgb24 waliduje rozmiar bufora (`width * height * 3`); Jpeg najpierw
/// sprawdza wymiary z nagłówka (ochrona przed decompression bomb), potem
/// dekompresuje strumień do surowych pikseli RGB. Obie ścieżki podlegają
/// limitowi `MAX_CV_RGB_BYTES`.
fn decode_cv_frame(
    frame: &tentaflow_protocol::CvFrame,
) -> std::result::Result<crate::services::runtime::local_cv::CvFrameLocal, String> {
    use crate::services::runtime::local_cv::CvFrameLocal;
    use tentaflow_protocol::CvFrameEncoding;

    match frame.encoding {
        CvFrameEncoding::Rgb24 => {
            let expected = checked_cv_rgb_bytes(frame.width, frame.height)?;
            if frame.data.len() != expected {
                return Err(format!(
                    "camera-cv: klatka Rgb24 {}x{} wymaga {} bajtów, otrzymano {}",
                    frame.width,
                    frame.height,
                    expected,
                    frame.data.len()
                ));
            }
            Ok(CvFrameLocal {
                data: std::sync::Arc::from(frame.data.as_slice()),
                width: frame.width,
                height: frame.height,
            })
        }
        CvFrameEncoding::Jpeg => {
            // Wymiary z samego nagłówka JPEG, bez dekodowania pikseli -
            // limit rozmiaru musi zadziałać ZANIM zaalokujemy bufor RGB.
            let (header_w, header_h) = image::ImageReader::new(std::io::Cursor::new(&frame.data))
                .with_guessed_format()
                .map_err(|e| format!("camera-cv: odczyt nagłówka JPEG nieudany: {}", e))?
                .into_dimensions()
                .map_err(|e| format!("camera-cv: wymiary z nagłówka JPEG nieudane: {}", e))?;
            checked_cv_rgb_bytes(header_w, header_h)?;
            let img = image::load_from_memory_with_format(&frame.data, image::ImageFormat::Jpeg)
                .map_err(|e| format!("camera-cv: dekodowanie JPEG nieudane: {}", e))?
                .to_rgb8();
            let (width, height) = img.dimensions();
            Ok(CvFrameLocal {
                data: std::sync::Arc::from(img.into_raw()),
                width,
                height,
            })
        }
    }
}

/// Streaming reverse dispatch. `caller` identifies the sidecar that opened the
/// stream (set by the per-service reverse listener); mesh forward handlers
/// pass `None`, which keeps `FlowInvoke` - a meeting-bot-only payload -
/// unreachable from a peer node.
pub async fn dispatch_reverse_stream_request(
    router: &Router,
    request: tentaflow_protocol::ModelRequest,
    tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    caller: Option<&ReverseCaller>,
) {
    use futures::StreamExt;
    use tentaflow_protocol::{
        ErrorInfo, ErrorType, ModelPayload, ModelStreamChunk, StreamChunkType,
    };

    let request_id = request.request_id.clone();
    // A sidecar streams exactly one thing: a flow turn for its own meeting.
    // Streaming a raw completion would make Core a free inference proxy with
    // no user context, model ACL or quota behind it.
    if let (Some(caller), false) = (
        caller,
        matches!(request.payload, ModelPayload::FlowInvoke(_)),
    ) {
        send_stream_chunk_bytes(
            &tx,
            ModelStreamChunk {
                request_id,
                chunk: StreamChunkType::Error(ErrorInfo {
                    error_type: ErrorType::Unauthorized,
                    message: format!(
                        "only FlowInvoke may be streamed from service '{}'",
                        caller.service_name
                    ),
                    details: None,
                }),
            },
        );
        return;
    }
    let completion_payload = match &request.payload {
        ModelPayload::Completion(p) => p,
        ModelPayload::FlowInvoke(payload) => {
            crate::meeting::flow_turn::run_flow_turn(
                router,
                request_id,
                payload.clone(),
                caller,
                &tx,
            )
            .await;
            return;
        }
        _ => {
            send_stream_chunk_bytes(
                &tx,
                ModelStreamChunk {
                    request_id,
                    chunk: StreamChunkType::Error(ErrorInfo {
                        error_type: ErrorType::InvalidRequest,
                        message: "stream forward supports completion payloads".to_string(),
                        details: None,
                    }),
                },
            );
            return;
        }
    };

    // Diagnostic anchor: every mesh-forwarded chat stream logs which model it
    // asked for and how it ended on THIS node - without it, errors travel back
    // to the initiator as opaque strings and the serving node leaves no trace.
    tracing::info!(
        target: "mesh::reverse",
        request_id = %request_id,
        model = %completion_payload.model,
        "mesh reverse chat stream start"
    );
    let mut chat_request = match build_chat_request(completion_payload) {
        Ok(req) => req,
        Err(e) => {
            send_stream_chunk_bytes(
                &tx,
                ModelStreamChunk {
                    request_id,
                    chunk: StreamChunkType::Error(ErrorInfo {
                        error_type: ErrorType::InvalidRequest,
                        message: e,
                        details: None,
                    }),
                },
            );
            return;
        }
    };
    chat_request.stream = true;

    // Mesh reverse stream = the INITIATOR's flow already ran; its llm node
    // forwarded a model call here. A RAW model MUST stream straight from the
    // backend on this node - no flow re-entry, no is_default "Default Chat"
    // fallback, no hidden PII redaction (all of which live only inside the
    // flow-engine path of route_chat_completion_stream). The forwarding node
    // owns the flow; this node provides raw model compute only. Only a model
    // that IS an explicit published flow on this node runs as a flow - the
    // forwarded name resolves to that flow's definition, which is what the model
    // means. `model_resolves_to_flow` is true ONLY for an explicit Flow catalog
    // entry, never for the is_default fallback, so it is the exact raw-vs-flow
    // discriminator. Mirrors the direct-executor rule of the non-streaming
    // Completion branch (`executor.execute_chat`).
    let model_name = chat_request.model.clone();
    let mut stream: std::pin::Pin<
        Box<
            dyn futures::Stream<
                    Item = crate::error::Result<crate::api::openai::types::ChatCompletionChunk>,
                > + Send,
        >,
    > = if crate::routing::chat::model_resolves_to_flow(&router.catalog_snapshot(), &model_name) {
        // Published flow-as-model: execute THAT flow on this node.
        match router
            .route_chat_completion_stream(
                chat_request,
                None,
                // A peer node forwarded this request over the mesh; there is no
                // local session behind it.
                crate::flow_engine::dispatcher::FlowOrigin::Mesh,
                crate::flow_engine::dispatcher::FlowActor::system(),
                None,
                crate::routing::streaming::ChatFlowSelector::Auto,
            )
            .await
        {
            Ok(result) => result.response,
            Err(e) => {
                send_stream_chunk_bytes(
                    &tx,
                    ModelStreamChunk {
                        request_id,
                        chunk: StreamChunkType::Error(ErrorInfo {
                            error_type: ErrorType::InternalError,
                            message: format!("route_chat_completion_stream: {}", e),
                            details: None,
                        }),
                    },
                );
                return;
            }
        }
    } else {
        // Raw model: direct executor stream. `hop_count = MAX_HOP_COUNT` is the
        // same A→B→A re-forward guard the non-streaming branch applies.
        let Some(executor) = router.executor() else {
            send_stream_chunk_bytes(
                &tx,
                ModelStreamChunk {
                    request_id,
                    chunk: StreamChunkType::Error(ErrorInfo {
                        error_type: ErrorType::InternalError,
                        message: "router executor not wired for mesh-reverse chat stream"
                            .to_string(),
                        details: None,
                    }),
                },
            );
            return;
        };
        // §2.5 - the originating user stays on the initiator's node; the
        // acting identity here is the mesh peer.
        let mut exec_ctx = crate::services::runtime::context::ExecutionContext::new(
            None,
            crate::flow_engine::dispatcher::FlowOrigin::Mesh,
            crate::flow_engine::dispatcher::FlowActor::system_component("mesh_peer"),
        );
        exec_ctx.hop_count = crate::services::runtime::context::MAX_HOP_COUNT;
        match executor.stream_chat(chat_request, &mut exec_ctx).await {
            Ok(s) => s,
            Err(e) => {
                send_stream_chunk_bytes(
                    &tx,
                    ModelStreamChunk {
                        request_id,
                        chunk: StreamChunkType::Error(ErrorInfo {
                            error_type: ErrorType::InternalError,
                            message: format!("mesh reverse direct stream: {}", e),
                            details: None,
                        }),
                    },
                );
                return;
            }
        }
    };
    let mut errored = false;
    while let Some(chunk_result) = stream.next().await {
        match chunk_result {
            Ok(chat_chunk) => relay_chat_chunk(&request_id, chat_chunk, &tx),
            Err(e) => {
                errored = true;
                tracing::warn!(
                    target: "mesh::reverse",
                    request_id = %request_id,
                    "mesh reverse chat stream error on this node: {e}"
                );
                send_stream_chunk_bytes(
                    &tx,
                    ModelStreamChunk {
                        request_id: request_id.clone(),
                        chunk: StreamChunkType::Error(ErrorInfo {
                            error_type: ErrorType::InternalError,
                            message: format!("Completion stream błąd: {}", e),
                            details: None,
                        }),
                    },
                );
                break;
            }
        }
    }

    if !errored {
        send_stream_chunk_bytes(
            &tx,
            ModelStreamChunk {
                request_id,
                chunk: StreamChunkType::Done {
                    final_metrics: None,
                },
            },
        );
    }
}

/// Map one local OpenAI backend chunk onto 0..n wire chunks. Thinking must ride
/// its own `ReasoningDelta` variant - the requester maps it back onto
/// `delta.reasoning_content` (routing::stream_helpers), so folding it into
/// `TextDelta` would corrupt both channels. Split out of the reverse-stream
/// loop so the mapping stays unit-testable without a Router.
fn relay_chat_chunk(
    request_id: &str,
    chat_chunk: crate::api::openai::types::ChatCompletionChunk,
    tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) {
    use tentaflow_protocol::{ModelStreamChunk, StreamChunkType};

    let Some(choice) = chat_chunk.choices.into_iter().next() else {
        return;
    };
    if let Some(reasoning) = choice.delta.reasoning_content {
        if !reasoning.is_empty() {
            send_stream_chunk_bytes(
                tx,
                ModelStreamChunk {
                    request_id: request_id.to_string(),
                    chunk: StreamChunkType::ReasoningDelta(reasoning),
                },
            );
        }
    }
    if let Some(text) = choice.delta.content {
        if !text.is_empty() {
            send_stream_chunk_bytes(
                tx,
                ModelStreamChunk {
                    request_id: request_id.to_string(),
                    chunk: StreamChunkType::TextDelta(text),
                },
            );
        }
    }
}

fn send_stream_chunk_bytes(
    tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    chunk: tentaflow_protocol::ModelStreamChunk,
) {
    if let Ok(bytes) = crate::mesh::cbor::encode(&chunk) {
        let _ = tx.send(bytes);
    }
}

/// Tworzy ModelResponse z bledem.
fn make_error_response(request_id: String, message: &str) -> tentaflow_protocol::ModelResponse {
    use tentaflow_protocol::*;
    error!("Reverse request error: {}", message);
    ModelResponse {
        request_id,
        result: ModelResult::Error(ErrorInfo {
            error_type: ErrorType::InternalError,
            message: message.to_string(),
            details: None,
        }),
        metrics: None,
    }
}

/// Buduje `ModelResponse` dla `PromptFetch`. Wydzielone żeby test mógł uderzyć
/// bezpośrednio w DB bez budowania pełnego Routera (mesh + QUIC to ciężki setup).
fn handle_prompt_fetch(
    pool: &crate::db::DbPool,
    request_id: String,
    req: tentaflow_protocol::PromptFetchRequest,
) -> tentaflow_protocol::ModelResponse {
    use tentaflow_protocol::*;
    match crate::db::repository::find_prompt(pool, &req.prompt_id, &req.language) {
        Ok(Some(prompt)) => ModelResponse {
            request_id,
            result: ModelResult::PromptFetched(PromptFetchResponse {
                content: prompt.content,
                name: prompt.name,
                resolved_language: prompt.language,
            }),
            metrics: None,
        },
        Ok(None) => make_error_response(
            request_id,
            &format!(
                "PromptFetch: prompt '{}' nie istnieje (language={})",
                req.prompt_id, req.language
            ),
        ),
        Err(e) => make_error_response(request_id, &format!("PromptFetch: błąd DB: {}", e)),
    }
}

/// Resolvuje `meeting_key` do `session_id` przez cache; przy miss woła
/// `get_or_create_session` (synchroniczne rusqlite) i zapisuje wynik.
/// Wołane wyłącznie z wariantów które faktycznie zapisują do DB -
/// pure-broadcast warianty (TranscriptEntry/RosterSnapshot) pomijają to
/// całkiem i nie obciążają SQLite.
fn resolve_session_id_cached(
    pool: &crate::db::DbPool,
    meeting_key: &str,
) -> std::result::Result<i64, String> {
    if let Some(cached) = meeting_session_cache().get(meeting_key) {
        return Ok(*cached);
    }
    let id =
        crate::db::repository::transcripts::get_or_create_session(pool, meeting_key, None, None)
            .map_err(|e| {
                format!(
                    "MeetingEvent: resolve session '{}' failed: {}",
                    meeting_key, e
                )
            })?;
    meeting_session_cache().insert(meeting_key.to_string(), id);
    Ok(id)
}

/// Persistuje pojedynczy MeetingEvent do DB. Wydzielone zeby mozna testowac
/// logike bez budowania calego Routera (Router + QUIC + mesh to ciezkie setup).
///
/// Każdy wariant decyduje sam, czy potrzebuje `session_id`. Warianty które
/// tylko logują (TranscriptEntry, RosterSnapshot) nie odpytują DB w ogóle -
/// SQLite hit dla setek per-meeting eventów byłby pasożytniczy. Warianty
/// zapisujące (Summary, ActionItems, Backend, Lifecycle) idą przez
/// `resolve_session_id_cached`, więc po pierwszym evencie sesja siedzi
/// w DashMap i kolejne eventy nie dotykają SQLite na resolve.
fn persist_meeting_event(
    pool: &crate::db::DbPool,
    event: tentaflow_protocol::MeetingEventData,
) -> std::result::Result<(), String> {
    use tentaflow_protocol::MeetingEventPayload;

    match event.payload {
        MeetingEventPayload::SummaryUpdate {
            decisions_text,
            summary_text,
            model,
        } => {
            let session_id = resolve_session_id_cached(pool, &event.meeting_key)?;
            crate::db::repository::transcripts::insert_meeting_summary(
                pool,
                session_id,
                &decisions_text,
                &summary_text,
                &model,
            )
            .map_err(|e| format!("MeetingEvent: insert_meeting_summary failed: {}", e))?;
            info!(
                "MeetingEvent SummaryUpdate: session_id={} model={} dec_len={} sum_len={}",
                session_id,
                model,
                decisions_text.len(),
                summary_text.len()
            );
        }
        MeetingEventPayload::ActionItemsUpdate { items } => {
            let session_id = resolve_session_id_cached(pool, &event.meeting_key)?;
            let count = items.len();
            for item in items {
                crate::db::repository::transcripts::upsert_meeting_action_item(
                    pool,
                    session_id,
                    &item.owner,
                    &item.task,
                    item.deadline.as_deref(),
                )
                .map_err(|e| format!("MeetingEvent: upsert_meeting_action_item failed: {}", e))?;
            }
            info!(
                "MeetingEvent ActionItemsUpdate: session_id={} items={}",
                session_id, count
            );
        }
        // TranscriptEntry nie jest persistowany tym handlerem: chunki transkryptu
        // trafiają do DB osobną ścieżką (STT ModelRequest z metadata meeting_id →
        // transcript_store). Ten wariant istnieje wyłącznie po to, żeby dashboard
        // dostał live broadcast - broadcast woła caller z `meeting_key`, więc
        // `session_id` nie jest tu potrzebny i pomijamy SQLite hit całkowicie.
        MeetingEventPayload::TranscriptEntry {
            speaker_id,
            text,
            latency_ms,
            resolved_stt_model,
            ..
        } => {
            info!(
                "MeetingEvent TranscriptEntry: meeting_key={} speaker={} model={} latency_ms={} text_len={}",
                event.meeting_key,
                speaker_id,
                resolved_stt_model,
                latency_ms,
                text.len()
            );
        }
        // RosterSnapshot: brak tabeli participants per-session. Roster to stan
        // runtime'owy trzymany w pamięci bota i broadcastowany live. Zapis do
        // DB nie jest potrzebny - rekonstrukcja możliwa z transcript_entries
        // (DISTINCT speaker_name). Pomijamy session resolve.
        MeetingEventPayload::RosterSnapshot { entries } => {
            info!(
                "MeetingEvent RosterSnapshot: meeting_key={} count={}",
                event.meeting_key,
                entries.len()
            );
            // Per-entry trace - debug-level zeby zweryfikowac ze speaker_id
            // i nazwa rzeczywiscie sa w payload (frontend filtrowal entries
            // bez speakerId i nigdy nie pokazywal listy uczestnikow).
            for e in entries.iter() {
                tracing::debug!(
                    "  roster entry: speaker_id={} name={:?} status={} has_video={} has_audio={}",
                    e.speaker_id,
                    e.speaker_name,
                    e.status,
                    e.has_video,
                    e.has_audio
                );
            }
        }
        // BackendUpdate: persisted on meeting_sessions so a live view mounted
        // after the broadcast still sees the BACKEND panel populated. The same
        // event is broadcast to dashboards; this branch only owns DB durability.
        // `update_session_backend` operuje po `meeting_key` (a nie session_id),
        // ale i tak rozgrzewamy cache, żeby kolejne warianty zapisujące miały
        // ścieżkę bez SQLite na resolve.
        MeetingEventPayload::BackendUpdate {
            stt_model,
            tts_model,
            summarization_model,
            diarization_model,
            streaming_latency_ms,
            enrolled_speakers,
            total_participants,
        } => {
            let session_id = resolve_session_id_cached(pool, &event.meeting_key)?;
            // The bot no longer knows its STT/TTS (Core resolves them per turn
            // from the session row), so empty names are filled from there.
            let (stt_model, tts_model) = if stt_model.is_empty() || tts_model.is_empty() {
                let pipeline = crate::db::repository::transcripts::get_session_by_meeting_key(
                    pool,
                    &event.meeting_key,
                )
                .ok()
                .flatten()
                .map(|row| crate::meeting::flow_turn::SessionPipeline::from_row(&row));
                match pipeline {
                    Some(p) => (
                        if stt_model.is_empty() {
                            p.stt_alias
                        } else {
                            stt_model
                        },
                        if tts_model.is_empty() {
                            p.tts_alias
                        } else {
                            tts_model
                        },
                    ),
                    None => (stt_model, tts_model),
                }
            } else {
                (stt_model, tts_model)
            };
            if let Err(e) = crate::db::repository::transcripts::update_session_backend(
                pool,
                &event.meeting_key,
                &stt_model,
                &tts_model,
                &summarization_model,
                &diarization_model,
                streaming_latency_ms.map(|v| v as i64),
                enrolled_speakers.map(|v| v as i64),
                total_participants.map(|v| v as i64),
            ) {
                warn!("update_session_backend failed: {}", e);
            }
            info!(
                "MeetingEvent BackendUpdate: session_id={} stt={} tts={} sum={} diar={}",
                session_id, stt_model, tts_model, summarization_model, diarization_model
            );
        }
        // Lifecycle stage z bota - persistuje do meeting_sessions.lifecycle_stage
        // żeby reload GUI w trakcie joiningu zobaczył aktualny etap bez zależności
        // od tego, czy WSS broadcast już trafił. Broadcast i tak idzie równolegle
        // przez publish() w callerze.
        // VideoFrame: per-uczestnik klatka wideo do live broadcastu. Nie
        // persistujemy do DB - frames lecą wyłącznie do dashboard subscribers
        // przez ten sam kanał co pozostałe MeetingEventPayload (publish() w
        // callerze). Trzymanie histori klatek w SQLite zalałoby bazę
        // (1 fps × 320x180 JPEG q=0.6 ≈ 15 KB → 54 MB / godzinę / uczestnika).
        MeetingEventPayload::VideoFrame {
            participant_id,
            name,
            ts_ms,
            jpeg,
        } => {
            // VideoFrame leci 1 fps per uczestnik - info-level spamowal logi.
            // Debug zostawiony zeby diagnozowac pipeline gdy potrzeba.
            tracing::debug!(
                "MeetingEvent VideoFrame: meeting_key={} participant={} name={:?} ts_ms={} bytes={}",
                event.meeting_key,
                participant_id,
                name,
                ts_ms,
                jpeg.len()
            );
        }
        // ParticipantAttributes: w obecnym pipeline emitowany WYŁĄCZNIE przez
        // `routing::video_pipeline` po inferencji vision modeli, czyli nigdy
        // nie wpada tutaj jako reverse request od bota. Branch zachowany
        // wyłącznie dla wyczerpania match'a - bot nie pcha takich eventów,
        // a debug log byłby logiem-fantomem.
        MeetingEventPayload::ParticipantAttributes { participant_id, .. } => {
            debug!(
                "MeetingEvent ParticipantAttributes (nieoczekiwany od bota): meeting_key={} participant={}",
                event.meeting_key, participant_id
            );
        }
        MeetingEventPayload::LifecycleUpdate { stage, details } => {
            let session_id = resolve_session_id_cached(pool, &event.meeting_key)?;
            if let Err(e) = crate::db::repository::transcripts::update_session_lifecycle(
                pool,
                &event.meeting_key,
                &stage,
                details.as_deref(),
            ) {
                warn!("update_session_lifecycle failed: {}", e);
            }
            info!(
                "MeetingEvent LifecycleUpdate: meeting_key={} session_id={} stage={}",
                event.meeting_key, session_id, stage
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::*;

    // =========================================================================
    // Sidecar policy (CR-002): a service that opened a reverse stream may only
    // drive the meeting it was spawned for, and may not use Core as an
    // anonymous inference proxy. Mesh peers (`caller = None`) keep inference but
    // lose the meeting payloads.
    // =========================================================================

    /// Router with a database and a session owned by `meeting-bot-1`.
    fn policy_router() -> (Router, crate::db::DbPool) {
        let tmp = tempfile::NamedTempFile::new().expect("tempfile");
        let path = tmp.path().to_path_buf();
        std::mem::forget(tmp);
        let db = crate::db::init(&path).expect("init db");
        let id =
            crate::db::repository::transcripts::get_or_create_session(&db, "mtg-owned", None, None)
                .expect("session");
        crate::db::repository::transcripts::update_session_spawned_native(
            &db,
            id,
            "meeting-bot-1",
            41000,
            "endpoint",
            "secret",
            "teams",
            None,
        )
        .expect("mark spawned");
        let router =
            Router::new(crate::config::RouterConfig::default(), Some(db.clone())).expect("router");
        (router, db)
    }

    /// Summaries stored for a meeting key (0 when the session does not exist).
    fn summary_count(db: &crate::db::DbPool, meeting_key: &str) -> usize {
        let Some(session) =
            crate::db::repository::transcripts::get_session_by_meeting_key(db, meeting_key)
                .expect("session lookup")
        else {
            return 0;
        };
        crate::db::repository::transcripts::list_summaries_for_meeting(db, session.id, 100)
            .expect("list summaries")
            .len()
    }

    fn bot_caller() -> ReverseCaller {
        ReverseCaller {
            service_name: "meeting-bot-1".to_string(),
        }
    }

    fn meeting_event_request(meeting_key: &str) -> ModelRequest {
        ModelRequest {
            request_id: "ev-1".to_string(),
            payload: ModelPayload::MeetingEvent(MeetingEventData {
                meeting_key: meeting_key.to_string(),
                timestamp_ms: 1_700_000_000_000,
                payload: MeetingEventPayload::SummaryUpdate {
                    decisions_text: "D".to_string(),
                    summary_text: "S".to_string(),
                    model: "qwen".to_string(),
                },
            }),
            stream: false,
            metadata: None,
            session_id: None,
        }
    }

    fn error_of(response: &ModelResponse) -> &ErrorInfo {
        match &response.result {
            ModelResult::Error(e) => e,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    // A sidecar pushing an event onto somebody else's meeting is an injection
    // attempt: the meeting exists (or not) - either way it is not this bot's.
    #[tokio::test]
    async fn sidecar_meeting_event_for_foreign_meeting_is_refused() {
        let (router, db) = policy_router();
        crate::db::repository::transcripts::get_or_create_session(&db, "mtg-other", None, None)
            .expect("other session");
        let response = dispatch_reverse_request(
            &router,
            meeting_event_request("mtg-other"),
            Some(&bot_caller()),
        )
        .await;
        let err = error_of(&response);
        assert!(matches!(err.error_type, ErrorType::Unauthorized));
        assert!(
            err.message.contains("does not belong to service"),
            "got: {}",
            err.message
        );
        assert_eq!(
            summary_count(&db, "mtg-other"),
            0,
            "the foreign meeting must stay untouched"
        );
    }

    #[tokio::test]
    async fn a_mesh_peer_cannot_write_into_a_meeting() {
        let (router, db) = policy_router();
        let response =
            dispatch_reverse_request(&router, meeting_event_request("mtg-from-peer"), None).await;
        assert!(matches!(
            error_of(&response).error_type,
            ErrorType::Unauthorized
        ));
        assert_eq!(summary_count(&db, "mtg-from-peer"), 0);
    }

    // =========================================================================
    // Persist MeetingEvent: testy logiki wydzielonej z dispatch_reverse_request.
    // Uzywamy in-memory SQLite, nie potrzeba Routera.
    // =========================================================================

    // =========================================================================
    // PromptFetch: testy handlera odczytu promptu z seedowanej DB.
    // Świeża DB po `db::init` ma już 5 wariantów `transcription_summarization`.
    // =========================================================================
}
