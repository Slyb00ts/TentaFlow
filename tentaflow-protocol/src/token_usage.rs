// =============================================================================
// Plik: token_usage.rs
// Opis: Binarny protokół CBOR dla administracji metryk tokenów, limitów (quota)
//       i statusu koordynatora dzierżaw (lease).
// Przykład: MessageBody::TokenUsageBody(TokenUsagePayload::ListQuotasRequest)
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TokenUsageSummaryWire {
    pub key: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub request_count: i64,
    pub audio_ms: i64,
    pub images: i64,
    pub embedding_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TokenQuotaWire {
    pub id: String,
    pub org_id: String,
    pub scope_type: String,
    pub subject_id: Option<String>,
    pub model_id: Option<String>,
    pub period: String,
    pub max_total_tokens: i64,
    pub is_active: bool,
    /// Subject name (user/group per `scope_type`); `None` for org/model.
    #[serde(default)]
    pub subject_display_name: Option<String>,
    /// user → email|username; others → `None`.
    #[serde(default)]
    pub subject_subtitle: Option<String>,
    /// Group member count (`scope_type=group`).
    #[serde(default)]
    pub subject_member_count: Option<i64>,
    #[serde(default)]
    pub model_display_name: Option<String>,
    /// Current period key of the quota (UTC): `YYYY-MM-DD` / `YYYY-MM`.
    #[serde(default)]
    pub period_key: String,
    /// Tokens consumed in the current period within the quota scope, computed
    /// from `model_metrics_rollup` (the dashboard's source of truth).
    #[serde(default)]
    pub used_tokens: i64,
}

/// Parametry zapisu limitu. `id = None` tworzy nowy wiersz, `Some` aktualizuje.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TokenQuotaUpsertWire {
    pub id: Option<String>,
    pub scope_type: String,
    pub subject_id: Option<String>,
    pub model_id: Option<String>,
    pub period: String,
    pub max_total_tokens: i64,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TokenLeaseWire {
    pub id: String,
    pub quota_id: String,
    pub node_id: String,
    pub period_key: String,
    pub base_used: i64,
    pub granted_tokens: i64,
    pub coordinator_node_id: String,
    pub expires_at: String,
    #[serde(default)]
    pub node_display_name: Option<String>,
    #[serde(default)]
    pub node_last_seen_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum TokenUsagePayload {
    UsageSummaryRequest {
        period: String,
        period_key: String,
        group_by: String,
    },
    UsageSummaryResponse {
        rows: Vec<TokenUsageSummaryWire>,
    },
    ListQuotasRequest,
    ListQuotasResponse {
        quotas: Vec<TokenQuotaWire>,
    },
    UpsertQuotaRequest {
        quota: TokenQuotaUpsertWire,
    },
    UpsertQuotaResponse {
        id: String,
    },
    DeleteQuotaRequest {
        id: String,
    },
    DeleteQuotaResponse,
    CoordinatorStatusRequest,
    CoordinatorStatusResponse {
        coordinator_node_id: Option<String>,
        leases: Vec<TokenLeaseWire>,
        #[serde(default)]
        coordinator_display_name: Option<String>,
    },
}
