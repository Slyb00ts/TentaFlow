// =============================================================================
// File: bus/instance.rs - BusInstanceId, the addon instance id of one
//       TentaBus instance (plan-app-platform §1.1). Fleet-identical
//       (`AddonManager::reconcile_synced_addon` mints the same
//       `{package_id}-{8hex}` on every node): a newtype, not a bare `String`,
//       because `org_id`, `topic` and `instance_id` are all strings and every
//       repository/gate signature below carries two or three of them -
//       swapping two positional `String` arguments compiles silently, a
//       `BusInstanceId` mismatch does not.
// =============================================================================

use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use regex::Regex;

use super::BusServiceError;

/// The addon instance id of one TentaBus instance (`tentabus-<8hex>`).
///
/// `BusInstanceId::parse` WILL BE the trust boundary for every externally
/// supplied instance id (WS envelope, REST path, flow node config, SDK
/// input) - from W7, once `BusEnvelope.instance_id` is threaded through the
/// dispatcher and every call site parses through this type instead of a bare
/// `String`. Today (W2) the type validates its own construction, including
/// deserialization (`#[serde(try_from = "String")]` below - a plain derived
/// `Deserialize` would build the newtype straight from the wire string and
/// skip `parse` entirely), but nothing on the request path constructs one
/// yet. Validation here is SHAPE-only regardless of when it runs; existence,
/// enabled state and package membership are the app gate's job
/// (`dispatch::app_gate::require_instance_permission`), not this type's.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(try_from = "String")]
pub struct BusInstanceId(String);

impl BusInstanceId {
    /// `[addon].id` in `bus/app-manifest.toml` - the package every instance
    /// of this shape belongs to.
    pub const PACKAGE_ID: &'static str = "tentabus";

    /// Accepts only `tentabus-<8 lowercase hex>`, the real
    /// `unique_instance_id` shape (`addon/lifecycle.rs:478-487`). No
    /// test-only alternation: a production regex must not carry a fixture
    /// shape it does not need - tests mint real hex suffixes via
    /// `app_gate::test_support::install_app_instance`.
    pub fn parse(raw: &str) -> Result<Self, BusServiceError> {
        if !instance_id_regex().is_match(raw) {
            return Err(BusServiceError::InvalidArgument(format!(
                "invalid bus instance id '{raw}': expected 'tentabus-<8 lowercase hex>'"
            )));
        }
        Ok(Self(raw.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn instance_id_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"^tentabus-[0-9a-f]{8}$").expect("bus instance id regex stays valid")
    })
}

impl fmt::Display for BusInstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BusInstanceId {
    type Err = BusServiceError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl AsRef<str> for BusInstanceId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BusInstanceId {
    type Error = BusServiceError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::parse(&raw)
    }
}

impl From<BusInstanceId> for String {
    fn from(id: BusInstanceId) -> Self {
        id.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The trust boundary claim only holds if deserialization actually runs
    /// `parse`. Without `#[serde(try_from = "String")]` serde would build the
    /// newtype straight from the wire string and this would deserialize fine.
    #[test]
    fn deserialize_rejects_a_malformed_id_instead_of_bypassing_parse() {
        assert!(
            serde_json::from_str::<BusInstanceId>("\"../../etc\"").is_err(),
            "deserialize must reject a shape parse() would reject"
        );
        assert!(
            serde_json::from_str::<BusInstanceId>("\"tentabus-testinst\"").is_err(),
            "deserialize must reject the retired test-fixture shape too"
        );
    }
}
