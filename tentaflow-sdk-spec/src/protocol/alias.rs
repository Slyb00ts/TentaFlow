// =============================================================================
// File: protocol/alias.rs - model alias inspection host-function ABI payloads
// Purpose: CBOR outputs of `alias_get_v1`, `alias_list_owned_v1` (aliases an
// addon created) and `alias_list_available_v1` (aliases an addon may consume
// through its `[[uses_alias]]` grants). Routing strategy, owner kind, grant
// status and visibility are closed vocabularies, so they are numbers.
// Example: `AliasListOutput { aliases: vec![info] }`
// =============================================================================

use minicbor::{Decode, Encode};

wire_enum! {
    /// How an alias picks among its target and fallbacks.
    pub enum AliasStrategy {
        FirstAvailable = 0 => "first_available",
        RoundRobin = 1 => "round_robin",
    }
}

wire_enum! {
    /// Who manages an alias.
    pub enum AliasOwnerKind {
        Addon = 0 => "addon",
        Manual = 1 => "manual",
    }
}

wire_enum! {
    /// State of an addon's grant to consume an alias.
    pub enum AliasGrantStatus {
        Pending = 0 => "pending",
        Granted = 1 => "granted",
        AutoGranted = 2 => "auto_granted",
        Denied = 3 => "denied",
    }
}

impl AliasGrantStatus {
    /// Whether the grant lets the addon call the alias.
    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Granted | Self::AutoGranted)
    }
}

wire_enum! {
    /// Which consumer addons may resolve an alias, as its owner set it.
    pub enum AliasVisibility {
        Private = 0 => "private",
        Restricted = 1 => "restricted",
        Public = 2 => "public",
    }
}

/// One alias as `alias_get_v1` and `alias_list_owned_v1` report it.
/// `owner_addon_id` is set only for an addon-owned alias; both owner fields
/// are absent for an alias without an owner row. Usage stats are zero / absent
/// unless the caller owns the alias or it is a manual one.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AliasInfo {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub owner_kind: Option<AliasOwnerKind>,
    #[n(2)]
    pub owner_addon_id: Option<String>,
    #[n(3)]
    pub current_target: String,
    #[n(4)]
    pub fallback_targets: Vec<String>,
    #[n(5)]
    pub strategy: AliasStrategy,
    #[n(6)]
    pub is_active: bool,
    #[n(7)]
    pub last_used_target: Option<String>,
    #[n(8)]
    pub last_used_at: Option<i64>,
    #[n(9)]
    pub calls_24h: u64,
    #[n(10)]
    pub fallback_calls_24h: u64,
}

/// Output of `alias_list_owned_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AliasListOutput {
    #[n(0)]
    pub aliases: Vec<AliasInfo>,
}

/// One `[[uses_alias]]` declaration of the calling addon with its resolved
/// alias. `target_model`, `strategy` and `visibility` are absent while the
/// alias does not exist (its owner is not installed). `methods` are the
/// capabilities the owner declared (`chat`, `embed`, `detect`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AvailableAlias {
    #[n(0)]
    pub alias_id: String,
    #[n(1)]
    pub target_model: Option<String>,
    #[n(2)]
    pub methods: Vec<String>,
    #[n(3)]
    pub strategy: Option<AliasStrategy>,
    #[n(4)]
    pub grant_status: AliasGrantStatus,
    #[n(5)]
    pub visibility: Option<AliasVisibility>,
    #[n(6)]
    pub active: bool,
    #[n(7)]
    pub required: bool,
}

/// Output of `alias_list_available_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AvailableAliasListOutput {
    #[n(0)]
    pub aliases: Vec<AvailableAlias>,
}
