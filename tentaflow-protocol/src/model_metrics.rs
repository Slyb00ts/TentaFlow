// =============================================================================
// Plik: model_metrics.rs
// Opis: Binarny protokół CBOR dla odczytu metryk modeli (rollup histogramowy)
//       oraz cennika per-model. Agregacja mesh-wide liczona jest po stronie Core.
// Przykład: MessageBody::ModelMetricsBody(ModelMetricsPayload::SummaryRequest { .. })
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// Opcjonalny filtr wymiarów dla agregacji summary. Puste pole = brak
/// ograniczenia. `service` filtruje po stabilnym `service_key`.
#[derive(Debug, Clone, PartialEq, Default, SerdeSerialize, SerdeDeserialize)]
pub struct ModelMetricsFilterWire {
    pub model: Option<String>,
    pub node: Option<String>,
    pub service: Option<String>,
    pub backend: Option<String>,
    pub modality: Option<String>,
    /// Only rows of this `user_id`.
    #[serde(default)]
    pub user: Option<String>,
    /// Only rows of users who are members of this group (`user_groups.id`).
    #[serde(default)]
    pub group: Option<String>,
    /// Only rows of this provider account (`provider_accounts.account_id`). The
    /// `group_by=account` bucket for traffic without an account is keyed by the
    /// sentinel `(no account)`; Core translates it to the empty id.
    #[serde(default)]
    pub account: Option<String>,
}

/// One aggregated summary row. `key` depends on `group_by` (user/group/
/// model/node/service/day/hour). Percentiles are computed from the SUMMED
/// histograms of all rows in the group; `None` = no samples in that histogram.
/// `display_name`/`subtitle`/`member_count`/`last_seen_at` are entity names
/// resolved Core-side (D3) - `None` when the dimension has none.
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelMetricsRowWire {
    pub key: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub embedding_tokens: i64,
    pub audio_ms: i64,
    pub images: i64,
    pub request_count: i64,
    pub success_count: i64,
    pub error_count: i64,
    pub cost: f64,
    /// `true` gdy w grupie sa tokeny modeli BEZ wpisu w cenniku - pozwala UI
    /// odroznic "0 zl bo darmowy" od "brak cennika".
    pub missing_pricing: bool,
    pub error_rate: f64,
    pub ttft_p50: Option<f64>,
    pub ttft_p90: Option<f64>,
    pub ttft_p99: Option<f64>,
    pub decode_p50: Option<f64>,
    pub decode_p90: Option<f64>,
    pub decode_p99: Option<f64>,
    pub e2e_p50: Option<f64>,
    pub e2e_p90: Option<f64>,
    pub e2e_p99: Option<f64>,
    /// user → display_name|username|email; group → name; node →
    /// `sync_nodes.display_name` (local node → hostname); model → catalog name.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Second line: user → email|username; other dimensions → `None`.
    #[serde(default)]
    pub subtitle: Option<String>,
    /// Group member count (only `group_by=group`).
    #[serde(default)]
    pub member_count: Option<i64>,
    /// Node last seen (RFC3339, only `group_by=node`); the local node always
    /// reports the current time.
    #[serde(default)]
    pub last_seen_at: Option<String>,
    /// Successful requests whose backend returned no `usage`: their tokens are
    /// unknown, so `cost` is a lower bound whenever this is non-zero.
    #[serde(default)]
    pub usage_missing_count: u64,
}

/// Wiersz przekroju węzeł×serwis: produkcja modelu na konkretnym node w danym
/// serwisie (backend + stabilny `service_key`), z percentylami wydajności.
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelNodeServiceRowWire {
    pub node_id: String,
    pub service_key: String,
    pub backend: String,
    pub model_id: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub request_count: i64,
    pub success_count: i64,
    pub error_count: i64,
    pub error_rate: f64,
    pub ttft_p50: Option<f64>,
    pub ttft_p90: Option<f64>,
    pub ttft_p99: Option<f64>,
    pub decode_p50: Option<f64>,
    pub decode_p90: Option<f64>,
    pub decode_p99: Option<f64>,
    #[serde(default)]
    pub node_display_name: Option<String>,
    #[serde(default)]
    pub node_last_seen_at: Option<String>,
    #[serde(default)]
    pub model_display_name: Option<String>,
}

/// Wiersz cennika per-model (odczyt).
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelPricingWire {
    pub model_id: String,
    pub prompt_per_1k: f64,
    pub completion_per_1k: f64,
    pub audio_per_min: f64,
    pub image_each: f64,
    pub updated_at: String,
    #[serde(default)]
    pub embedding_per_1k: f64,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub enum ModelMetricsPayload {
    /// `period` ∈ {daily, monthly, hourly} sets the `period_key` granularity
    /// (YYYY-MM-DD / YYYY-MM / YYYY-MM-DDTHH), `group_by` ∈ {user, group, model,
    /// node, service, day, hour, account} the aggregation dimension. `group` rows
    /// are keyed by group id (`user_groups.id`), `account` by
    /// `provider_accounts.account_id` (`(no account)` for traffic without one),
    /// `hour` by the full `hour_bucket`.
    SummaryRequest {
        period: String,
        period_key: String,
        group_by: String,
        filter: ModelMetricsFilterWire,
    },
    SummaryResponse {
        rows: Vec<ModelMetricsRowWire>,
        /// Unikalna suma (kazdy user policzony RAZ) dla `group_by=group`, gdzie
        /// wiersze grup moga sie nakladac (user w wielu grupach). `None` dla
        /// pozostalych wymiarow, gdzie suma wierszy jest juz rozlaczna.
        grand_total: Option<ModelMetricsRowWire>,
    },
    NodeServiceRequest {
        period: String,
        period_key: String,
    },
    NodeServiceResponse {
        rows: Vec<ModelNodeServiceRowWire>,
    },
    PricingGet,
    PricingList {
        rows: Vec<ModelPricingWire>,
    },
    PricingSet {
        model_id: String,
        prompt_per_1k: f64,
        completion_per_1k: f64,
        audio_per_min: f64,
        image_each: f64,
        #[serde(default)]
        embedding_per_1k: f64,
    },
    PricingSetResult {
        ok: bool,
        /// Komunikat bledu walidacji cennika (NaN/Inf/ujemna wartosc) gdy
        /// `ok=false`; `None` przy sukcesie.
        error: Option<String>,
    },
}
