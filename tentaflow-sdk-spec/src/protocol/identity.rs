// =============================================================================
// File: protocol/identity.rs - user and OAuth host-function ABI payloads
// Purpose: CBOR outputs of `user_get_current` (who the call acts for) and
// `oauth_get_token` (the addon's access token for one provider).
// Example: `UserInfoOutput { id: Some("u-1".into()), username: "jan".into(), .. }`
// =============================================================================

use minicbor::{Decode, Encode};

/// Output of `user_get_current`. A system call (no user) reports `id = None`,
/// username `system` and the single group `system`. `groups` are group names.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct UserInfoOutput {
    #[n(0)]
    pub id: Option<String>,
    #[n(1)]
    pub username: String,
    #[n(2)]
    pub display_name: Option<String>,
    #[n(3)]
    pub email: Option<String>,
    #[n(4)]
    pub groups: Vec<String>,
}

/// Output of `oauth_get_token`. `token_type` is what the provider issued
/// (usually `Bearer`); `expires_at` is a Unix time in seconds.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct OAuthTokenOutput {
    #[n(0)]
    pub access_token: String,
    #[n(1)]
    pub token_type: String,
    #[n(2)]
    pub expires_at: Option<u64>,
    #[n(3)]
    pub scopes: Vec<String>,
}
