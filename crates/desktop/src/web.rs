// ABOUTME: How the app makes web requests of its own: with macOS's certificates and a time limit.
// ABOUTME: Used for the AI services and for implementation guides; exports are made by fhir-pipes.

use std::time::Duration;

/// Gives every answer, whatever its status is.
pub fn agent(timeout: Duration, redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .max_redirects(redirects)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}
