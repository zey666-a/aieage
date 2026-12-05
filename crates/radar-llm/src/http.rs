//! Shared HTTPS client configuration.
//!
//! `reqwest` is built with the `rustls-no-provider` feature, so the process
//! must install a crypto provider before any client is created. We use `ring`
//! (pure C/asm, builds reliably on Windows GNU and musl) and the Mozilla root
//! store; certificates are always verified.
//!
//! `ring` is marked deprecated in rustls only because it lacks post-quantum
//! key exchange; it remains a supported provider and is the one that builds
//! reliably on Windows GNU and static musl.
#![allow(deprecated)]

use std::sync::Arc;
use std::time::Duration;

/// Installs the process-default crypto provider. Idempotent; call once at
/// startup (tests call it in their initialisation).
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// TLS configuration with certificate verification against Mozilla roots.
pub fn tls_config() -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

/// A client builder that never follows redirects automatically (the caller
/// validates every hop) and applies the given total timeout.
pub fn client_builder(timeout: Duration) -> reqwest::ClientBuilder {
    // Idempotent; guarantees no client builder ever runs without a provider.
    install_crypto_provider();
    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout.min(Duration::from_secs(20)))
        .timeout(timeout)
}

/// Builds the shared TLS config with a specific root store (tests may inject
/// their own CA); production code uses [`tls_config`].
pub fn tls_config_with_roots(roots: rustls::RootCertStore) -> rustls::ClientConfig {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}
