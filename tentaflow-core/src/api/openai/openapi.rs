// =============================================================================
// Plik: api/openai/openapi.rs
// Opis: Publiczna, interaktywna dokumentacja REST API (OpenAPI 3.1 + Scalar UI).
//       Buduje pelna specyfikacje jako serde_json::Value oraz serwuje
//       samowystarczalna strone Scalar (zbundlowany JS) pod /docs.
// Przyklad: GET /openapi.json -> spec, GET /docs -> Scalar API reference.
// =============================================================================

use serde_json::{json, Value};

use super::openapi_bus;

/// Wersja API raportowana w `info.version` - bierzemy z Cargo, zeby nie
/// rozjezdzala sie z wydaniem binarki.
const API_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Zbundlowany standalone Scalar - wstrzykniety w binarke, zeby /docs dzialalo
/// offline bez zewnetrznego CDN (pelna samowystarczalnosc).
const SCALAR_JS: &str = include_str!("../../../www/js/vendor/scalar.standalone.js");

/// Zwraca tresc zbundlowanego Scalar JS (serwowane pod /docs/scalar.js).
pub fn scalar_js() -> &'static str {
    SCALAR_JS
}

/// Strona HTML osadzajaca Scalar. Auto-render: Scalar wyszukuje
/// `#api-reference[data-url]` i pobiera spec z /openapi.json. Relatywne URL-e
/// w spec (server "/") sprawiaja, ze "Try it out" trafia w ten sam host.
pub fn docs_html() -> String {
    r#"<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>TentaFlow REST API</title>
    <style>
      body { margin: 0; }
    </style>
  </head>
  <body>
    <script id="api-reference" data-url="/openapi.json"></script>
    <script src="/docs/scalar.js"></script>
  </body>
</html>"#
        .to_string()
}

/// Buduje pelna specyfikacje OpenAPI 3.1 dla zewnetrznego REST API TentaFlow.
///
/// Spec jest publiczna (serwowana bez auth), ale udokumentowane endpointy /v1/*
/// nadal wymagaja `Authorization: Bearer <key>` - globalny `bearerAuth` jest
/// nadpisywany pustym `security` tylko na publicznych/HMAC trasach.
pub fn build_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "TentaFlow REST API",
            "version": API_VERSION,
            "description": "Zewnętrzne, OpenAI-kompatybilne REST API TentaFlow dla aplikacji \
                korzystających z modeli hostowanych na węźle oraz z magistrali wiadomości TentaBus \
                (publikacja i odbiór rekordów, rejestr schematów; `/v1/bus`). Uwierzytelnianie kluczem API \
                (`Authorization: Bearer <key>`). Endpointy Service-to-Core oraz pobierania \
                plików używają HMAC / podpisanych URL-i, nie klucza API. To NIE jest interfejs \
                dashboardu - dashboard komunikuje się binarnym protokołem (WebTransport/WebSocket)."
        },
        "servers": [
            { "url": "/", "description": "Ten węzeł (relatywny URL - Try-it-out trafia w ten sam host)" }
        ],
        "security": [ { "bearerAuth": [] } ],
        "tags": [
            { "name": "Models", "description": "Lista modeli dostępnych dla klucza API." },
            { "name": "Chat", "description": "Chat completions (tekst i vision), blocking lub SSE streaming." },
            { "name": "Anthropic (Messages API)", "description": "Zgodne z Anthropic Messages API (`POST /v1/messages` + `count_tokens`). Auth `x-api-key` + `anthropic-version`. Warstwa tłumacząca ponad tą samą ścieżką chatu - te same modele/ACL." },
            { "name": "Flows", "description": "Przepływy wystawione jako usługi REST, każdy pod własnym adresem." },
            { "name": "FHIR", "description": "Schematy zasobów FHIR R4 w wersji 4.0.1, takie jak opublikował je HL7." },
            { "name": "Embeddings", "description": "Generowanie wektorów embeddingów." },
            { "name": "Reranking", "description": "Rerank dokumentów względem zapytania (kontrakty Cohere/Jina oraz NVIDIA NeMo)." },
            { "name": "Vision", "description": "Wizyjny inference NVIDIA NIM (OCR, detekcja, poza, emocje)." },
            { "name": "Images", "description": "Generowanie obrazów z promptu tekstowego." },
            { "name": "Audio", "description": "Transkrypcja (STT) oraz synteza mowy (TTS), w tym streaming." },
            { "name": "Health", "description": "Liveness/readiness - publiczne, bez auth." },
            { "name": "Service-to-Core / signed downloads", "description": "Endpointy HMAC / podpisanych URL-i (nie używają klucza API). Frame pickup w produkcji wymaga mTLS." },
            openapi_bus::bus_tag()
        ],
        "paths": build_paths(),
        "components": build_components()
    })
}

/// Definicje wszystkich tras (paths) z opisami, schematami i przykladami.
fn build_paths() -> Value {
    let mut paths = json!({
        "/v1/models": {
            "get": {
                "tags": ["Models"],
                "summary": "Lista modeli",
                "description": "Zwraca modele widoczne dla uwierzytelnionego klucza API \
                    (filtrowane per-principal, fail-closed). Format zgodny z OpenAI `GET /v1/models`.",
                "operationId": "listModels",
                "responses": {
                    "200": {
                        "description": "Lista modeli",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/ModelList" },
                            "example": {
                                "object": "list",
                                "data": [
                                    { "id": "qwen3-27b", "object": "model", "owned_by": "tentaflow" },
                                    { "id": "whisper-large-v3", "object": "model", "owned_by": "tentaflow" }
                                ]
                            }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/chat/completions": {
            "post": {
                "tags": ["Chat"],
                "summary": "Chat completions (tekst i vision)",
                "description": "OpenAI-kompatybilny chat. `messages[].content` może być stringiem \
                    albo tablicą części: `{type:\"text\",text}` oraz `{type:\"image_url\",image_url:{url}}` \
                    (vision - `url` to data-URI base64 lub publiczny URL). Gdy `stream:true`, odpowiedź \
                    jest strumieniem Server-Sent Events (`text/event-stream`) z chunkami \
                    `chat.completion.chunk` zakończonymi `data: [DONE]`.",
                "operationId": "createChatCompletion",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/ChatCompletionRequest" },
                        "examples": {
                            "text": {
                                "summary": "Prosty czat tekstowy",
                                "value": {
                                    "model": "qwen3-27b",
                                    "messages": [
                                        { "role": "system", "content": "You are a helpful assistant." },
                                        { "role": "user", "content": "Say hello in Polish." }
                                    ],
                                    "max_tokens": 128,
                                    "temperature": 0.7
                                }
                            },
                            "vision": {
                                "summary": "Vision - obraz jako data-URI",
                                "value": {
                                    "model": "qwen3-vl",
                                    "messages": [
                                        { "role": "user", "content": [
                                            { "type": "text", "text": "What is in this image?" },
                                            { "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo..." } }
                                        ] }
                                    ]
                                }
                            }
                        }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Chat completion (JSON) lub strumień SSE gdy `stream:true`",
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/ChatCompletionResponse" },
                                "example": {
                                    "id": "chatcmpl-abc123",
                                    "object": "chat.completion",
                                    "created": 1700000000,
                                    "model": "qwen3-27b",
                                    "choices": [ {
                                        "index": 0,
                                        "message": { "role": "assistant", "content": "Cześć!" },
                                        "finish_reason": "stop"
                                    } ],
                                    "usage": { "prompt_tokens": 21, "completion_tokens": 3, "total_tokens": 24 }
                                }
                            },
                            "text/event-stream": {
                                "schema": { "type": "string" },
                                "example": "data: {\"id\":\"chatcmpl-abc\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Cześć\"}}]}\n\ndata: [DONE]\n\n"
                            }
                        }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/embeddings": {
            "post": {
                "tags": ["Embeddings"],
                "summary": "Generowanie embeddingów",
                "description": "Zwraca wektory embeddingów dla pojedynczego stringa lub tablicy stringów. \
                    Format zgodny z OpenAI `POST /v1/embeddings`.",
                "operationId": "createEmbeddings",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/EmbeddingsRequest" },
                        "example": { "model": "bge-m3", "input": ["Pierwszy tekst", "Drugi tekst"] }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Lista embeddingów",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/EmbeddingsResponse" },
                            "example": {
                                "object": "list",
                                "model": "bge-m3",
                                "data": [
                                    { "object": "embedding", "index": 0, "embedding": [0.0123, -0.045, 0.98] },
                                    { "object": "embedding", "index": 1, "embedding": [0.21, 0.0, -0.33] }
                                ],
                                "usage": { "prompt_tokens": 6, "total_tokens": 6 }
                            }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/rerank": {
            "post": {
                "tags": ["Reranking"],
                "summary": "Rerank dokumentów (Cohere/Jina)",
                "description": "Ocenia trafność każdego dokumentu względem zapytania i zwraca \
                    posortowane wyniki. Kontrakt zgodny z Cohere/Jina `POST /v1/rerank`. \
                    `top_n` ogranicza liczbę zwracanych wyników, `return_documents` dołącza treść dokumentu.",
                "operationId": "rerank",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/RerankRequest" },
                        "example": {
                            "model": "nemotron-rerank",
                            "query": "Jaka jest stolica Polski?",
                            "documents": ["Warszawa to stolica Polski.", "Kraków to dawna stolica.", "Wisła to rzeka."],
                            "top_n": 2,
                            "return_documents": true
                        }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Posortowane wyniki rerankingu",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/RerankResponse" },
                            "example": {
                                "model": "nemotron-rerank",
                                "results": [
                                    { "index": 0, "relevance_score": 0.991, "document": "Warszawa to stolica Polski." },
                                    { "index": 1, "relevance_score": 0.412, "document": "Kraków to dawna stolica." }
                                ]
                            }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/ranking": {
            "post": {
                "tags": ["Reranking"],
                "summary": "Ranking pasaży (NVIDIA NeMo Retriever)",
                "description": "Kontrakt NVIDIA NeMo Retriever: `query` (string lub `{text}`) + `passages` \
                    (`[{text}]`). Zwraca surowe `logit` per pasaż. Core tłumaczy ten kontrakt na \
                    wewnętrzny `/v1/rerank` serwisów vLLM. `truncate` steruje obcinaniem długich wejść.",
                "operationId": "ranking",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/RankingRequest" },
                        "example": {
                            "model": "nemotron-rerank",
                            "query": { "text": "What is the capital of Poland?" },
                            "passages": [ { "text": "Warsaw is the capital of Poland." }, { "text": "The Vistula is a river." } ],
                            "truncate": "END"
                        }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Rankingi (surowe logit per pasaż)",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/RankingResponse" },
                            "example": { "rankings": [ { "index": 0, "logit": 8.42 }, { "index": 1, "logit": -3.11 } ] }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/infer": {
            "post": {
                "tags": ["Vision"],
                "summary": "Wizyjny inference (NVIDIA NIM)",
                "description": "Reverse-proxy do serwisów wizyjnych (OCR, detekcja obiektów, estymacja pozy, \
                    rozpoznawanie emocji). Request: `{model,input:[{type:\"image_url\",url:\"data:image/...;base64,...\"}]}`. \
                    Kształt odpowiedzi ZALEŻY od typu modelu (oneOf poniżej). Współrzędne są znormalizowane do 0..1.",
                "operationId": "visionInfer",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/InferRequest" },
                        "example": {
                            "model": "nemotron-ocr-v1",
                            "input": [ { "type": "image_url", "url": "data:image/png;base64,iVBORw0KGgo..." } ]
                        }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Wynik wizyjny - kształt zależy od typu modelu",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/InferResponse" },
                            "examples": {
                                "ocr": {
                                    "summary": "OCR - wykryty tekst z bounding-boxami",
                                    "value": {
                                        "data": [ { "index": 0, "text_detections": [
                                            { "text_prediction": { "text": "Faktura", "confidence": 0.987 },
                                              "bounding_box": { "points": [ { "x": 0.1, "y": 0.1 }, { "x": 0.4, "y": 0.1 }, { "x": 0.4, "y": 0.15 }, { "x": 0.1, "y": 0.15 } ] } }
                                        ] } ],
                                        "usage": { "images_size_mb": 0.42 }
                                    }
                                },
                                "detection": {
                                    "summary": "Detekcja obiektów",
                                    "value": { "data": [ { "index": 0, "bounding_boxes": {
                                        "person": [ { "x_min": 0.12, "y_min": 0.20, "x_max": 0.48, "y_max": 0.91, "confidence": 0.95 } ]
                                    } } ] }
                                },
                                "pose": {
                                    "summary": "Estymacja pozy",
                                    "value": { "data": [ { "index": 0, "poses": [ {
                                        "bbox": [0.1, 0.1, 0.5, 0.9],
                                        "keypoints": [ { "name": "nose", "x": 0.3, "y": 0.2, "confidence": 0.9 } ]
                                    } ] } ] }
                                },
                                "emotion": {
                                    "summary": "Rozpoznawanie emocji",
                                    "value": { "data": [ { "index": 0, "emotion": {
                                        "label": "happy",
                                        "probabilities": { "happy": 0.82, "neutral": 0.12, "sad": 0.06 },
                                        "valence": 0.7, "arousal": 0.4
                                    } } ] }
                                }
                            }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/images/generations": {
            "post": {
                "tags": ["Images"],
                "summary": "Generowanie obrazów",
                "description": "Generuje obraz(y) z promptu tekstowego. `size` w formacie `WxH` (np. `1024x1024`). \
                    Odpowiedź zawiera obrazy zakodowane base64 (`b64_json`).",
                "operationId": "createImage",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/ImageRequest" },
                        "example": { "model": "flux", "prompt": "A red fox in a snowy forest", "size": "1024x1024", "n": 1 }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Wygenerowane obrazy (base64)",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/ImageResponse" },
                            "example": { "created": 1700000000, "data": [ { "b64_json": "iVBORw0KGgo..." } ] }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/audio/transcriptions": {
            "post": {
                "tags": ["Audio"],
                "summary": "Transkrypcja audio (STT)",
                "description": "Transkrypcja mowy do tekstu (Whisper). Body jako `multipart/form-data`: \
                    pole `file` (plik audio) + pole `model`.",
                "operationId": "createTranscription",
                "requestBody": {
                    "required": true,
                    "content": { "multipart/form-data": {
                        "schema": { "$ref": "#/components/schemas/TranscriptionRequest" }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Rozpoznany tekst",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/TranscriptionResponse" },
                            "example": { "text": "Dzień dobry, jak mogę pomóc?" }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/audio/speech": {
            "post": {
                "tags": ["Audio"],
                "summary": "Synteza mowy (TTS)",
                "description": "Generuje mowę z tekstu. Odpowiedź to binarne audio (np. `audio/mpeg`, `audio/wav`) \
                    zgodnie z `response_format`.",
                "operationId": "createSpeech",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/SpeechRequest" },
                        "example": { "model": "kokoro", "input": "Dzień dobry!", "voice": "af_heart", "response_format": "mp3" }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Binarne audio",
                        "content": { "audio/*": { "schema": { "type": "string", "format": "binary" } } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/audio/speech/stream": {
            "post": {
                "tags": ["Audio"],
                "summary": "Streaming TTS (rozszerzenie TentaFlow)",
                "description": "Rozszerzenie TentaFlow (NIE OpenAI). Zwraca audio jako chunked transfer - \
                    kolejne fragmenty audio w miarę syntezy. Body jak `/v1/audio/speech`.",
                "operationId": "createSpeechStream",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/SpeechRequest" },
                        "example": { "model": "kokoro", "input": "Długi tekst do streamowania...", "voice": "af_heart" }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Strumień audio (chunked)",
                        "content": { "audio/*": { "schema": { "type": "string", "format": "binary" } } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/audio/speech/flow-stream": {
            "post": {
                "tags": ["Audio"],
                "summary": "Flow streaming TTS (rozszerzenie TentaFlow)",
                "description": "Rozszerzenie TentaFlow (NIE OpenAI). Request leci przez flow engine w trybie \
                    streaming - audio chunki per zdanie (flow z `tts_stream_bridge`) lub jednym chunkiem \
                    (flow blocking). Body jak `/v1/audio/speech`.",
                "operationId": "createSpeechFlowStream",
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/SpeechRequest" },
                        "example": { "model": "kokoro", "input": "Tekst przez flow engine...", "voice": "af_heart" }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Strumień audio (chunked, per zdanie)",
                        "content": { "audio/*": { "schema": { "type": "string", "format": "binary" } } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/health": {
            "get": {
                "tags": ["Health"],
                "summary": "Liveness",
                "description": "Sprawdzenie żywotności serwera. Publiczne - bez auth.",
                "operationId": "health",
                "security": [],
                "responses": {
                    "200": { "description": "Serwer żyje", "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/HealthStatus" },
                        "example": { "status": "ok" }
                    } } }
                }
            }
        },
        "/v1/health": {
            "get": {
                "tags": ["Health"],
                "summary": "Liveness (alias /v1)",
                "description": "Alias `/health` pod prefiksem `/v1`. Publiczne - bez auth.",
                "operationId": "healthV1",
                "security": [],
                "responses": {
                    "200": { "description": "Serwer żyje", "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/HealthStatus" },
                        "example": { "status": "ok" }
                    } } }
                }
            }
        },
        "/ready": {
            "get": {
                "tags": ["Health"],
                "summary": "Readiness",
                "description": "Zwraca 200 gdy co najmniej jeden backend jest zdrowy, w przeciwnym razie 503. \
                    Publiczne - bez auth.",
                "operationId": "ready",
                "security": [],
                "responses": {
                    "200": { "description": "Gotowy", "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/HealthStatus" }
                    } } },
                    "503": { "description": "Brak zdrowych backendów" }
                }
            }
        },
        "/v1/ready": {
            "get": {
                "tags": ["Health"],
                "summary": "Readiness (alias /v1)",
                "description": "Alias `/ready` pod prefiksem `/v1`. Publiczne - bez auth.",
                "operationId": "readyV1",
                "security": [],
                "responses": {
                    "200": { "description": "Gotowy" },
                    "503": { "description": "Brak zdrowych backendów" }
                }
            }
        },
        "/core/frame/pickup": {
            "post": {
                "tags": ["Service-to-Core / signed downloads"],
                "summary": "Frame pickup (Service-to-Core, HMAC)",
                "description": "Ścieżka Service-to-Core dla inference (yolo/whisper). Uwierzytelnianie NIE kluczem \
                    API, lecz jednorazowym tokenem HMAC w nagłówku `X-Pickup-Token` (TTL 30 s). W produkcji \
                    WYMAGANE jest pinowanie certyfikatu klienta mTLS. Body forwardowane verbatim do serwisu.",
                "operationId": "framePickup",
                "security": [ { "pickupToken": [] } ],
                "parameters": [
                    { "name": "X-Pickup-Token", "in": "header", "required": true,
                      "description": "Jednorazowy HMAC SHA-256 token (TTL 30 s).",
                      "schema": { "type": "string" } }
                ],
                "responses": {
                    "200": { "description": "Bajty klatki / wynik inference" },
                    "401": { "description": "Niepoprawny lub wygasły token / brak mTLS" }
                }
            }
        },
        "/frames/{ref}": {
            "get": {
                "tags": ["Service-to-Core / signed downloads"],
                "summary": "Pobranie klatki (podpisany URL)",
                "description": "Pobranie pojedynczej klatki przez podpisany URL. Uwierzytelnianie tokenem HMAC \
                    w query (`?token=...`), ograniczonym czasowo (TTL). NIE używa klucza API. \
                    Uwaga: nie włączaj `RUST_LOG=hyper=debug` w produkcji bez scrubbera - token z URL-a \
                    może wyciec do logów.",
                "operationId": "getFrame",
                "security": [],
                "parameters": [
                    { "name": "ref", "in": "path", "required": true,
                      "description": "Referencja klatki.", "schema": { "type": "string" } },
                    { "name": "token", "in": "query", "required": true,
                      "description": "Podpisany token HMAC z TTL.", "schema": { "type": "string" } }
                ],
                "responses": {
                    "200": { "description": "Bajty klatki (obraz)",
                        "content": { "image/*": { "schema": { "type": "string", "format": "binary" } } } },
                    "403": { "description": "Niepoprawny lub wygasły token" }
                }
            }
        },
        "/recordings/{ref}": {
            "get": {
                "tags": ["Service-to-Core / signed downloads"],
                "summary": "Pobranie nagrania (podpisany URL)",
                "description": "Pobranie nagrania przez podpisany URL. Uwierzytelnianie tokenem HMAC w query \
                    (`?token=...`), ograniczonym czasowo (TTL). NIE używa klucza API.",
                "operationId": "getRecording",
                "security": [],
                "parameters": [
                    { "name": "ref", "in": "path", "required": true,
                      "description": "Referencja nagrania.", "schema": { "type": "string" } },
                    { "name": "token", "in": "query", "required": true,
                      "description": "Podpisany token HMAC z TTL.", "schema": { "type": "string" } }
                ],
                "responses": {
                    "200": { "description": "Bajty nagrania",
                        "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } } },
                    "403": { "description": "Niepoprawny lub wygasły token" }
                }
            }
        }
    });
    // Anthropic Messages API - osobne wywolanie `json!`, zeby nie przekroczyc
    // recursion_limit makra w jednym wyrazeniu (jak `build_infer_response_schema`).
    if let Value::Object(map) = &mut paths {
        if let Value::Object(anthropic) = build_anthropic_paths() {
            map.extend(anthropic);
        }
        if let Value::Object(flows) = build_flow_service_paths() {
            map.extend(flows);
        }
        if let Value::Object(jobs) = build_flow_job_paths() {
            map.extend(jobs);
        }
        if let Value::Object(fhir) = build_fhir_paths() {
            map.extend(fhir);
        }
        if let Value::Object(bus) = openapi_bus::bus_paths() {
            map.extend(bus);
        }
    }
    paths
}

/// Adresy przeplywow-uslug (`api/flow_service.rs`). Dokladny opis danych jednej
/// uslugi podaje ona sama, bo zna go tylko klucz z prawem do niej.
fn build_flow_service_paths() -> Value {
    let name = json!({
        "name": "name", "in": "path", "required": true, "schema": { "type": "string" },
        "description": "Nazwa, pod którą przepływ jest udostępniony w API."
    });
    let refused = json!({
        "description": "Nie ma takiej usługi albo klucz nie ma do niej prawa",
        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
    });
    json!({
        "/v1/flows/{name}": { "post": {
            "tags": ["Flows"],
            "summary": "Uruchom przepływ",
            "description": "Daje przepływowi dokument JSON i zwraca jego wynik: dokument JSON bez zmian, \
                tekst jako `{\"text\": \"...\"}`, plik jako jego bajty, a `204`, gdy wyniku nie ma. \
                Dane niezgodne z opisem usługi dostają `400` i przepływ się nie uruchamia.",
            "operationId": "runFlowService",
            "parameters": [name.clone()],
            "requestBody": { "content": { "application/json": { "schema": {} } } },
            "responses": {
                "200": { "description": "Wynik przepływu", "content": { "application/json": { "schema": {} } } },
                "204": { "description": "Przepływ zakończył się bez wyniku" },
                "400": { "description": "Treść nie jest JSON-em albo nie pasuje do opisu danych",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                "401": { "$ref": "#/components/responses/Unauthorized" },
                "404": refused.clone()
            }
        } },
        "/v1/flows/{name}/openapi.json": { "get": {
            "tags": ["Flows"],
            "summary": "Opis OpenAPI jednej usługi",
            "operationId": "describeFlowService",
            "parameters": [name],
            "responses": {
                "200": { "description": "Dokument OpenAPI 3.1 z opisem danych tej usługi",
                    "content": { "application/json": { "schema": { "type": "object" } } } },
                "401": { "$ref": "#/components/responses/Unauthorized" },
                "404": refused
            }
        } }
    })
}

/// Zlecenia w tle dla przeplywow-uslug (`api/flow_jobs.rs`).
fn build_flow_job_paths() -> Value {
    let name = json!({
        "name": "name", "in": "path", "required": true, "schema": { "type": "string" },
        "description": "Nazwa, pod którą przepływ jest udostępniony w API."
    });
    let id = json!({
        "name": "id", "in": "path", "required": true, "schema": { "type": "string" },
        "description": "Numer zadania z odpowiedzi na jego przyjęcie."
    });
    let refused = |text: &str| {
        json!({
            "description": text,
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
        })
    };
    let job = |text: &str| {
        json!({
            "description": text,
            "content": { "application/json": { "schema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "state": {
                        "type": "string",
                        "enum": ["waiting", "running", "done", "failed", "cancelled"]
                    },
                    "created_at": { "type": "string", "format": "date-time" },
                    "started_at": { "type": ["string", "null"], "format": "date-time" },
                    "ended_at": { "type": ["string", "null"], "format": "date-time" },
                    "error": { "type": ["object", "null"], "properties": {
                        "code": { "type": "string" },
                        "message": { "type": "string" }
                    } },
                    "status_url": { "type": "string" },
                    "result_url": { "type": "string" }
                }
            } } }
        })
    };
    let no_service = refused("Nie ma takiej usługi albo klucz nie ma do niej prawa");
    let no_job = refused("Nie ma takiego zadania albo wysłano je innym kluczem");
    json!({
        "/v1/flows/{name}/jobs": { "post": {
            "tags": ["Flows"],
            "summary": "Zleć przepływowi pracę w tle",
            "description": "Przyjmuje te same dane co usługa i od razu zwraca numer zadania. \
                Stan i wynik pobiera się osobno, tym samym kluczem.",
            "operationId": "sendFlowJob",
            "parameters": [name.clone()],
            "requestBody": { "content": { "application/json": { "schema": {} } } },
            "responses": {
                "202": job("Zadanie przyjęte; jego adres jest w nagłówku Location"),
                "400": refused("Treść nie jest JSON-em albo nie pasuje do opisu danych"),
                "401": { "$ref": "#/components/responses/Unauthorized" },
                "404": no_service,
                "503": refused("Za dużo zadań czeka; ponów po czasie z nagłówka Retry-After")
            }
        } },
        "/v1/flows/{name}/jobs/{id}": {
            "get": {
                "tags": ["Flows"],
                "summary": "Stan zadania",
                "operationId": "getFlowJob",
                "parameters": [name.clone(), id.clone()],
                "responses": {
                    "200": job("Zadanie"),
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "404": no_job.clone()
                }
            },
            "delete": {
                "tags": ["Flows"],
                "summary": "Zatrzymaj zadanie albo usuń zakończone",
                "operationId": "stopFlowJob",
                "parameters": [name.clone(), id.clone()],
                "responses": {
                    "204": { "description": "Zadanie zatrzymane albo usunięte" },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "404": no_job.clone()
                }
            }
        },
        "/v1/flows/{name}/jobs/{id}/result": { "get": {
            "tags": ["Flows"],
            "summary": "Wynik zadania",
            "description": "Wynik w tej samej postaci co z usługi. Serwer trzyma go 7 dni.",
            "operationId": "getFlowJobResult",
            "parameters": [name, id],
            "responses": {
                "200": { "description": "Wynik przepływu", "content": { "application/json": { "schema": {} } } },
                "204": { "description": "Przepływ zakończył się bez wyniku" },
                "401": { "$ref": "#/components/responses/Unauthorized" },
                "404": no_job,
                "409": refused("Zadanie jeszcze trwa, nie powiodło się albo zostało zatrzymane")
            }
        } }
    })
}

/// Schematy FHIR R4 (`api/fhir_schemas.rs`).
fn build_fhir_paths() -> Value {
    json!({
        "/v1/fhir/r4/schemas": { "get": {
            "tags": ["FHIR"],
            "summary": "Lista schematów FHIR R4",
            "description": "Nazwa, rodzaj (`xml-schema`, `schematron`, `json-schema`), rozmiar i adres każdego pliku.",
            "operationId": "listFhirSchemas",
            "responses": {
                "200": { "description": "Lista plików", "content": { "application/json": { "schema": { "type": "object" } } } },
                "401": { "$ref": "#/components/responses/Unauthorized" }
            }
        } },
        "/v1/fhir/r4/schemas.zip": { "get": {
            "tags": ["FHIR"],
            "summary": "Wszystkie schematy FHIR R4 w jednym pliku ZIP",
            "description": "Pliki XSD odwołują się do siebie nazwami, więc do sprawdzania dokumentów XML potrzebny jest cały komplet.",
            "operationId": "downloadFhirSchemas",
            "responses": {
                "200": { "description": "Plik ZIP", "content": { "application/zip": {} } },
                "401": { "$ref": "#/components/responses/Unauthorized" }
            }
        } },
        "/v1/fhir/r4/schemas/{name}": { "get": {
            "tags": ["FHIR"],
            "summary": "Jeden schemat FHIR R4",
            "operationId": "getFhirSchema",
            "parameters": [{
                "name": "name", "in": "path", "required": true, "schema": { "type": "string" },
                "description": "Nazwa pliku z listy, np. `patient.xsd`, `patient.sch` albo `fhir.schema.json`."
            }],
            "responses": {
                "200": { "description": "Treść pliku", "content": { "application/xml": {}, "application/schema+json": {} } },
                "401": { "$ref": "#/components/responses/Unauthorized" },
                "404": { "description": "Nie ma takiego schematu",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
            }
        } }
    })
}

/// Sciezki Anthropic Messages API (`/v1/messages` + `count_tokens`).
fn build_anthropic_paths() -> Value {
    json!({
        "/v1/messages": {
            "post": {
                "tags": ["Anthropic (Messages API)"],
                "summary": "Anthropic Messages (tekst, vision, tool calling)",
                "description": "Zgodne z Anthropic Messages API. Auth nagłówkiem `x-api-key` \
                    (+ `anthropic-version`). `messages[].content` to string albo lista bloków: \
                    `{type:\"text\",text}`, `{type:\"image\",source:{type:\"base64\",media_type,data}}`, \
                    `{type:\"tool_use\",id,name,input}` oraz `{type:\"tool_result\",tool_use_id,content}`. \
                    `system` jest top-level (string albo lista bloków text). `max_tokens` jest wymagane. \
                    `tools[].input_schema` mapuje się na OpenAI `function.parameters`, a `tool_choice` \
                    `auto`/`any`/`none`/`tool` na `auto`/`required`/`none`/nazwaną funkcję. \
                    Gdy model wywoła narzędzie, odpowiedź zawiera bloki `tool_use` i \
                    `stop_reason: \"tool_use\"`. Gdy `stream:true`, odpowiedź to strumień SSE: \
                    `message_start` -> (`content_block_start` -> `content_block_delta`* -> \
                    `content_block_stop`)* -> `message_delta` -> `message_stop`; bloki tekstowe \
                    niosą `text_delta`, bloki `tool_use` - `input_json_delta`.",
                "operationId": "createAnthropicMessage",
                "security": [ { "apiKeyAuth": [] } ],
                "parameters": [
                    { "name": "anthropic-version", "in": "header", "required": false,
                      "description": "Wersja Anthropic API (np. `2023-06-01`).",
                      "schema": { "type": "string" } }
                ],
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/AnthropicMessagesRequest" },
                        "example": {
                            "model": "qwen3-27b",
                            "max_tokens": 128,
                            "system": "You are a helpful assistant.",
                            "messages": [
                                { "role": "user", "content": "Say hello in Polish." }
                            ]
                        }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Anthropic message (JSON) lub strumień SSE gdy `stream:true`",
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/AnthropicMessagesResponse" },
                                "example": {
                                    "id": "msg_0123456789abcdef",
                                    "type": "message",
                                    "role": "assistant",
                                    "content": [ { "type": "text", "text": "Cześć!" } ],
                                    "model": "qwen3-27b",
                                    "stop_reason": "end_turn",
                                    "stop_sequence": null,
                                    "usage": { "input_tokens": 21, "output_tokens": 3 }
                                }
                            },
                            "text/event-stream": {
                                "schema": { "type": "string" },
                                "example": "event: message_start\ndata: {\"type\":\"message_start\",...}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Cześć\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                            }
                        }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        },
        "/v1/messages/count_tokens": {
            "post": {
                "tags": ["Anthropic (Messages API)"],
                "summary": "Anthropic count_tokens",
                "description": "Zwraca estymację liczby tokenów wejściowych dla podanych \
                    `messages` (+ opcjonalnego `system` i `tools`). Bloki text, `tool_use` i \
                    `tool_result` są liczone, bloki image pomijane.",
                "operationId": "countAnthropicTokens",
                "security": [ { "apiKeyAuth": [] } ],
                "requestBody": {
                    "required": true,
                    "content": { "application/json": {
                        "schema": { "$ref": "#/components/schemas/AnthropicCountTokensRequest" },
                        "example": {
                            "model": "qwen3-27b",
                            "messages": [ { "role": "user", "content": "hello" } ]
                        }
                    } }
                },
                "responses": {
                    "200": {
                        "description": "Estymowana liczba tokenów wejściowych",
                        "content": { "application/json": {
                            "schema": { "$ref": "#/components/schemas/AnthropicCountTokensResponse" },
                            "example": { "input_tokens": 8 }
                        } }
                    },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }
    })
}

/// Komponenty: security schemes, wspoldzielone odpowiedzi i schematy danych.
fn build_components() -> Value {
    json!({
        "securitySchemes": {
            "bearerAuth": {
                "type": "http",
                "scheme": "bearer",
                "description": "Klucz API w nagłówku `Authorization: Bearer <key>` (alternatywnie `x-api-key`). \
                    Wymagany dla wszystkich endpointów `/v1/*`."
            },
            "pickupToken": {
                "type": "apiKey",
                "in": "header",
                "name": "X-Pickup-Token",
                "description": "Jednorazowy HMAC SHA-256 token dla `/core/frame/pickup` (TTL 30 s, w produkcji + mTLS)."
            },
            "apiKeyAuth": {
                "type": "apiKey",
                "in": "header",
                "name": "x-api-key",
                "description": "Klucz API w nagłówku `x-api-key` (kontrakt Anthropic SDK). \
                    Wymagany dla `/v1/messages` oraz `/v1/messages/count_tokens` \
                    (obok nagłówka `anthropic-version`)."
            }
        },
        "responses": {
            "Unauthorized": {
                "description": "Brak lub niepoprawny klucz API",
                "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/Error" },
                    "example": { "error": { "type": "authentication_error", "message": "Niepoprawny API key", "code": "invalid_api_key" } }
                } }
            }
        },
        "parameters": openapi_bus::bus_parameters(),
        "schemas": build_schemas()
    })
}

/// Schematy danych. Wydzielone z `build_components`, bo glebokie zagniezdzenie
/// `json!` w jednym wywolaniu przekracza domyslny `recursion_limit` makra.
fn build_schemas() -> Value {
    let mut schemas = json!({
            "Error": {
                "type": "object",
                "properties": { "error": { "type": "object", "properties": {
                    "type": { "type": "string" },
                    "message": { "type": "string" },
                    "param": { "type": ["string", "null"] },
                    "code": { "type": ["string", "null"] }
                } } }
            },
            "HealthStatus": {
                "type": "object",
                "properties": { "status": { "type": "string", "example": "ok" } }
            },
            "Model": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "object": { "type": "string", "example": "model" },
                    "owned_by": { "type": "string", "example": "tentaflow" }
                },
                "required": ["id", "object", "owned_by"]
            },
            "ModelList": {
                "type": "object",
                "properties": {
                    "object": { "type": "string", "example": "list" },
                    "data": { "type": "array", "items": { "$ref": "#/components/schemas/Model" } }
                },
                "required": ["object", "data"]
            },
            "ChatMessageContentPart": {
                "oneOf": [
                    { "type": "object", "properties": {
                        "type": { "type": "string", "enum": ["text"] },
                        "text": { "type": "string" }
                    }, "required": ["type", "text"] },
                    { "type": "object", "properties": {
                        "type": { "type": "string", "enum": ["image_url"] },
                        "image_url": { "type": "object", "properties": {
                            "url": { "type": "string", "description": "data-URI base64 lub publiczny URL" }
                        }, "required": ["url"] }
                    }, "required": ["type", "image_url"] }
                ]
            },
            "ChatMessage": {
                "type": "object",
                "properties": {
                    "role": { "type": "string", "enum": ["system", "user", "assistant"] },
                    "content": {
                        "description": "String albo tablica części (vision).",
                        "oneOf": [
                            { "type": "string" },
                            { "type": "array", "items": { "$ref": "#/components/schemas/ChatMessageContentPart" } }
                        ]
                    }
                },
                "required": ["role", "content"]
            },
            "ChatCompletionRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "messages": { "type": "array", "items": { "$ref": "#/components/schemas/ChatMessage" } },
                    "max_tokens": { "type": "integer" },
                    "temperature": { "type": "number" },
                    "top_p": { "type": "number" },
                    "stream": { "type": "boolean", "description": "Gdy true - odpowiedź jako SSE." },
                    "stop": { "oneOf": [ { "type": "string" }, { "type": "array", "items": { "type": "string" } } ] }
                },
                "required": ["model", "messages"]
            },
            "ChatChoice": {
                "type": "object",
                "properties": {
                    "index": { "type": "integer" },
                    "message": { "type": "object", "properties": {
                        "role": { "type": "string" },
                        "content": { "type": "string" }
                    } },
                    "finish_reason": { "type": ["string", "null"] }
                }
            },
            "Usage": {
                "type": "object",
                "properties": {
                    "prompt_tokens": { "type": "integer" },
                    "completion_tokens": { "type": "integer" },
                    "total_tokens": { "type": "integer" }
                }
            },
            "ChatCompletionResponse": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "object": { "type": "string", "example": "chat.completion" },
                    "created": { "type": "integer" },
                    "model": { "type": "string" },
                    "choices": { "type": "array", "items": { "$ref": "#/components/schemas/ChatChoice" } },
                    "usage": { "$ref": "#/components/schemas/Usage" }
                }
            },
            "EmbeddingsRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "input": { "oneOf": [ { "type": "string" }, { "type": "array", "items": { "type": "string" } } ] }
                },
                "required": ["model", "input"]
            },
            "EmbeddingsResponse": {
                "type": "object",
                "properties": {
                    "object": { "type": "string", "example": "list" },
                    "model": { "type": "string" },
                    "data": { "type": "array", "items": { "type": "object", "properties": {
                        "object": { "type": "string", "example": "embedding" },
                        "index": { "type": "integer" },
                        "embedding": { "type": "array", "items": { "type": "number" } }
                    } } },
                    "usage": { "$ref": "#/components/schemas/Usage" }
                }
            },
            "RerankRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "query": { "type": "string" },
                    "documents": { "type": "array", "items": { "type": "string" } },
                    "top_n": { "type": "integer" },
                    "return_documents": { "type": "boolean" }
                },
                "required": ["model", "query", "documents"]
            },
            "RerankResponse": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "results": { "type": "array", "items": { "type": "object", "properties": {
                        "index": { "type": "integer" },
                        "relevance_score": { "type": "number" },
                        "document": { "type": ["string", "null"] }
                    } } }
                }
            },
            "RankingRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "query": {
                        "description": "String albo obiekt `{text}`.",
                        "oneOf": [ { "type": "string" }, { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] } ]
                    },
                    "passages": { "type": "array", "items": { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] } },
                    "truncate": { "type": "string", "enum": ["NONE", "END"] }
                },
                "required": ["model", "query", "passages"]
            },
            "RankingResponse": {
                "type": "object",
                "properties": {
                    "rankings": { "type": "array", "items": { "type": "object", "properties": {
                        "index": { "type": "integer" },
                        "logit": { "type": "number" }
                    } } }
                }
            },
            "InferRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "input": { "type": "array", "items": { "type": "object", "properties": {
                        "type": { "type": "string", "enum": ["image_url"] },
                        "url": { "type": "string", "description": "data-URI base64, np. data:image/png;base64,..." }
                    }, "required": ["type", "url"] } }
                },
                "required": ["model", "input"]
            },
            "ImageRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "prompt": { "type": "string" },
                    "size": { "type": "string", "description": "Format WxH, np. 1024x1024." },
                    "n": { "type": "integer" },
                    "response_format": { "type": "string" }
                },
                "required": ["model", "prompt"]
            },
            "ImageResponse": {
                "type": "object",
                "properties": {
                    "created": { "type": "integer" },
                    "data": { "type": "array", "items": { "type": "object", "properties": { "b64_json": { "type": "string" } } } }
                }
            },
            "TranscriptionRequest": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "format": "binary", "description": "Plik audio." },
                    "model": { "type": "string" }
                },
                "required": ["file", "model"]
            },
            "TranscriptionResponse": {
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            },
            "SpeechRequest": {
                "type": "object",
                "properties": {
                    "model": { "type": "string" },
                    "input": { "type": "string" },
                    "voice": { "type": "string" },
                    "response_format": { "type": "string", "description": "np. mp3, wav, opus" }
                },
                "required": ["model", "input"]
            }
    });
    // Gleboko zagniezdzony schemat wizyjny - osobne wywolanie `json!`, zeby nie
    // przekroczyc recursion_limit makra w jednym wyrazeniu.
    if let Value::Object(map) = &mut schemas {
        map.insert("InferResponse".to_string(), build_infer_response_schema());
        if let Value::Object(anthropic) = build_anthropic_schemas() {
            map.extend(anthropic);
        }
        if let Value::Object(bus) = openapi_bus::bus_schemas() {
            map.extend(bus);
        }
    }
    schemas
}

/// Schematy Anthropic Messages API - osobne wywolanie `json!` (recursion_limit).
fn build_anthropic_schemas() -> Value {
    json!({
        "AnthropicContentBlock": {
            "oneOf": [
                { "type": "object", "properties": {
                    "type": { "type": "string", "enum": ["text"] },
                    "text": { "type": "string" }
                }, "required": ["type", "text"] },
                { "type": "object", "properties": {
                    "type": { "type": "string", "enum": ["image"] },
                    "source": { "type": "object", "properties": {
                        "type": { "type": "string", "enum": ["base64"] },
                        "media_type": { "type": "string", "example": "image/png" },
                        "data": { "type": "string", "description": "Obraz zakodowany base64." }
                    }, "required": ["type", "media_type", "data"] }
                }, "required": ["type", "source"] },
                { "type": "object", "description": "Wywołanie narzędzia w turze asystenta.", "properties": {
                    "type": { "type": "string", "enum": ["tool_use"] },
                    "id": { "type": "string", "example": "toolu_0123" },
                    "name": { "type": "string" },
                    "input": { "type": "object" }
                }, "required": ["type", "id", "name"] },
                { "type": "object", "description": "Wynik narzędzia w turze użytkownika.", "properties": {
                    "type": { "type": "string", "enum": ["tool_result"] },
                    "tool_use_id": { "type": "string" },
                    "content": { "oneOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "$ref": "#/components/schemas/AnthropicContentBlock" } }
                    ] }
                }, "required": ["type", "tool_use_id"] },
                { "type": "object", "description": "Blok rozumowania odsyłany w historii - pomijany przy tłumaczeniu.", "properties": {
                    "type": { "type": "string", "enum": ["thinking", "redacted_thinking"] },
                    "thinking": { "type": "string" }
                }, "required": ["type"] }
            ]
        },
        "AnthropicTool": {
            "type": "object",
            "description": "Deklaracja narzędzia. `input_schema` odpowiada OpenAI \
                `function.parameters`. Narzędzia serwerowe Anthropic (bez `input_schema`) \
                są pomijane - nie mają odpowiednika w OpenAI function calling.",
            "properties": {
                "name": { "type": "string" },
                "description": { "type": "string" },
                "input_schema": { "type": "object", "description": "JSON Schema argumentów." }
            },
            "required": ["name"]
        },
        "AnthropicToolChoice": {
            "type": "object",
            "description": "`any` odpowiada OpenAI `required`; `tool` wymaga pola `name`.",
            "properties": {
                "type": { "type": "string", "enum": ["auto", "any", "tool", "none"] },
                "name": { "type": "string" }
            },
            "required": ["type"]
        },
        "AnthropicMessage": {
            "type": "object",
            "properties": {
                "role": { "type": "string", "enum": ["user", "assistant"] },
                "content": { "oneOf": [
                    { "type": "string" },
                    { "type": "array", "items": { "$ref": "#/components/schemas/AnthropicContentBlock" } }
                ] }
            },
            "required": ["role", "content"]
        },
        "AnthropicMessagesRequest": {
            "type": "object",
            "properties": {
                "model": { "type": "string" },
                "max_tokens": { "type": "integer", "description": "Wymagane - limit tokenów odpowiedzi." },
                "messages": { "type": "array", "items": { "$ref": "#/components/schemas/AnthropicMessage" } },
                "system": { "oneOf": [
                    { "type": "string" },
                    { "type": "array", "items": { "type": "object", "properties": { "type": { "type": "string", "enum": ["text"] }, "text": { "type": "string" } } } }
                ], "description": "Systemowy prompt (top-level)." },
                "temperature": { "type": "number" },
                "top_p": { "type": "number" },
                "top_k": { "type": "integer", "description": "Brak odpowiednika w ścieżce chatu - pomijane." },
                "stop_sequences": { "type": "array", "items": { "type": "string" } },
                "tools": { "type": "array", "items": { "$ref": "#/components/schemas/AnthropicTool" } },
                "tool_choice": { "$ref": "#/components/schemas/AnthropicToolChoice" },
                "stream": { "type": "boolean" }
            },
            "required": ["model", "max_tokens", "messages"]
        },
        "AnthropicMessagesResponse": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "example": "msg_0123456789abcdef" },
                "type": { "type": "string", "example": "message" },
                "role": { "type": "string", "example": "assistant" },
                "content": { "type": "array", "items": { "oneOf": [
                    { "type": "object", "properties": {
                        "type": { "type": "string", "enum": ["text"] },
                        "text": { "type": "string" }
                    }, "required": ["type", "text"] },
                    { "type": "object", "properties": {
                        "type": { "type": "string", "enum": ["tool_use"] },
                        "id": { "type": "string" },
                        "name": { "type": "string" },
                        "input": { "type": "object" }
                    }, "required": ["type", "id", "name", "input"] }
                ] } },
                "model": { "type": "string" },
                "stop_reason": { "type": ["string", "null"],
                    "description": "`end_turn`, `max_tokens`, `stop_sequence` albo `tool_use`." },
                "stop_sequence": { "type": ["string", "null"] },
                "usage": { "type": "object", "properties": {
                    "input_tokens": { "type": "integer" },
                    "output_tokens": { "type": "integer" }
                } }
            },
            "required": ["id", "type", "role", "content", "model", "usage"]
        },
        "AnthropicCountTokensRequest": {
            "type": "object",
            "properties": {
                "model": { "type": "string" },
                "messages": { "type": "array", "items": { "$ref": "#/components/schemas/AnthropicMessage" } },
                "system": { "oneOf": [
                    { "type": "string" },
                    { "type": "array", "items": { "type": "object", "properties": { "type": { "type": "string", "enum": ["text"] }, "text": { "type": "string" } } } }
                ] },
                "tools": { "type": "array", "items": { "$ref": "#/components/schemas/AnthropicTool" } }
            },
            "required": ["model", "messages"]
        },
        "AnthropicCountTokensResponse": {
            "type": "object",
            "properties": { "input_tokens": { "type": "integer" } },
            "required": ["input_tokens"]
        }
    })
}

/// Schemat odpowiedzi wizyjnej `/v1/infer` (oneOf: OCR / detekcja / poza / emocje).
fn build_infer_response_schema() -> Value {
    json!({
        "description": "Kształt zależy od typu modelu (OCR / detekcja / poza / emocje). Współrzędne 0..1.",
        "oneOf": [
            { "title": "OCR", "type": "object", "properties": {
                "data": { "type": "array", "items": { "type": "object", "properties": {
                    "index": { "type": "integer" },
                    "text_detections": { "type": "array", "items": { "type": "object", "properties": {
                        "text_prediction": { "type": "object", "properties": { "text": { "type": "string" }, "confidence": { "type": "number" } } },
                        "bounding_box": { "type": "object", "properties": { "points": { "type": "array", "items": { "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" } } } } } }
                    } } }
                } } },
                "usage": { "type": "object", "properties": { "images_size_mb": { "type": "number" } } }
            } },
            { "title": "Detection", "type": "object", "properties": {
                "data": { "type": "array", "items": { "type": "object", "properties": {
                    "index": { "type": "integer" },
                    "bounding_boxes": { "type": "object", "additionalProperties": { "type": "array", "items": { "type": "object", "properties": {
                        "x_min": { "type": "number" }, "y_min": { "type": "number" }, "x_max": { "type": "number" }, "y_max": { "type": "number" }, "confidence": { "type": "number" }
                    } } } }
                } } }
            } },
            { "title": "Pose", "type": "object", "properties": {
                "data": { "type": "array", "items": { "type": "object", "properties": {
                    "index": { "type": "integer" },
                    "poses": { "type": "array", "items": { "type": "object", "properties": {
                        "bbox": { "type": "array", "items": { "type": "number" } },
                        "keypoints": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "x": { "type": "number" }, "y": { "type": "number" }, "confidence": { "type": "number" } } } }
                    } } }
                } } }
            } },
            { "title": "Emotion", "type": "object", "properties": {
                "data": { "type": "array", "items": { "type": "object", "properties": {
                    "index": { "type": "integer" },
                    "emotion": { "type": "object", "properties": {
                        "label": { "type": "string" },
                        "probabilities": { "type": "object", "additionalProperties": { "type": "number" } },
                        "valence": { "type": "number" }, "arousal": { "type": "number" }
                    } }
                } } }
            } }
        ]
    })
}
