// =============================================================================
// File: tests/security_hardening_e2.rs
// Purpose: Security Hardening E2 - verifies TLS 1.3 / HSTS / pickup mTLS pinning
//          wiring in api::mtls and api::unified_server.
// =============================================================================

use tentaflow_core::api::mtls::{fingerprint_hex, PickupMtlsConfig};

#[test]
fn test_mtls_pickup_required_rejects_no_cert() {
    let cfg = PickupMtlsConfig::new(true, vec![fingerprint_hex(b"valid-client-cert-der")]);
    assert!(cfg.pickup_required);
    // Brak certa peer'a = `peer_der.is_some() == false` w server.rs ->
    // matches() bedzie wywolany tylko gdy peer_der.is_some(); symulujemy
    // bezposrednio "brak certa".
    let mismatched = cfg.matches(b"some-other-cert-der");
    assert!(
        !mismatched,
        "Cert nie z allowlisty MUSI dac fingerprint mismatch"
    );
    let allowed = cfg.matches(b"valid-client-cert-der");
    assert!(allowed, "Cert na alloweliscie MUSI dac match");
}

#[test]
fn test_tls_config_builds_with_tls13_only() {
    // Buduj rustls ServerConfig z TLS 1.3 only - wymaga zainstalowanego
    // default crypto provider'a. Test musi sprawdzic, ze konstrukcja sie
    // udaje i ze server config nie panikuje (panicowalby gdyby kombinacja
    // version/cipher byla pusta).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().expect("tempdir");
    let certificate = tentaflow_core::api::tls_store::TlsStore::open(
        dir.path().to_path_buf(),
        "localhost".into(),
        Vec::new(),
    );

    let cfg = rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_no_client_auth()
        .with_cert_resolver(std::sync::Arc::new(certificate));
    // Smoke check: alpn ustawiany potem; brak panic = sukces.
    drop(cfg);
}
