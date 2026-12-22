// =============================================================================
// Plik: flow_engine/dispatchers/mod.rs
// Opis: Capability dispatcher traits - narrow surface area dla NodeAdapter,
//       zastępuje god-object ServiceManager w nowym executor pipeline (plan v4.1).
//       Stage 1: tylko traity + DTO, implementacje wrapperów dochodzą razem
//       z adapter rewrite (gdy ExecutionContext zacznie istnieć).
// =============================================================================

pub mod audit;
pub mod clock;
pub mod conversation;
pub mod documents;
pub mod embeddings;
pub mod llm;
pub mod memory;
pub mod metrics;
pub mod pii_rules;
pub mod progress;
pub mod prompts;
pub mod rerank;
pub mod stt;
pub mod tts;
pub mod tts_cleaning;
pub mod vision;

pub use audit::{AuditEvent, AuditSink};
pub use clock::Clock;
pub use conversation::{ConversationHistoryStore, StoredMessage};
pub use documents::DocumentsDispatcher;
pub use embeddings::{EmbeddingsDispatcher, EmbeddingsRequest, EmbeddingsResponse};
pub use llm::{AudioOut, LlmAudioOut, LlmDispatcher, LlmRequest, LlmResponse, LlmToolSpec};
pub use memory::{
    MemoryHit, MemoryQuery, MemoryRecall, MemoryRecord, MemoryStore, MemoryStoreReceipt,
};
pub use metrics::{MetricsSink, NoopMetrics};
pub use pii_rules::{PiiRule, PiiRulesStore};
pub use progress::{NoopProgress, ParentRun, ProgressEvent, ProgressSink, SafeFailure};
pub use prompts::PromptStore;
pub use rerank::{RerankDispatcher, RerankRequest, RerankResponse, RerankResult};
pub use stt::{Recognition, SttDispatcher, SttRequest, SttResponse};
pub use tts::{TtsDispatcher, TtsRequest, TtsResponse, TtsStreamChunk};
pub use tts_cleaning::TtsCleaningStore;
pub use vision::{VisionClassifyRequest, VisionDispatcher, VisionOcrRequest};
