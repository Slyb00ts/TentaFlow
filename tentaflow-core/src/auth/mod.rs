// =============================================================================
// Plik: auth/mod.rs
// Opis: Modul autentykacji i autoryzacji - ACL, SSO/OIDC, rate limiting.
// =============================================================================

pub mod acl;
pub mod actor;
pub mod rate_limit;
pub mod ready_roles;
pub mod second_factor;
pub mod sessions;
pub mod sso;

pub use acl::UserContext;
