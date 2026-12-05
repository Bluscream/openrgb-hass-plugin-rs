//! TLS for `wss://`: normal certificate checks, or none for servers with self-signed certificates.

use rustls::DigitallySignedStruct;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::sync::Arc;
use tokio_tungstenite::Connector;

/// Accepts any server certificate. Handshake signatures are still checked, so the connection
/// stays encrypted to whoever holds the certificate's key; only the server's identity is not.
#[derive(Debug)]
struct AcceptAnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The connector for a connection: `None` = tokio-tungstenite's default (webpki roots).
pub fn connector(verify: bool) -> Option<Connector> {
    if verify {
        return None;
    }
    let provider = CryptoProvider::get_default().cloned()?;
    let config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate(provider)))
        .with_no_client_auth();
    Some(Connector::Rustls(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifying_uses_the_default_connector() {
        assert!(connector(true).is_none());
    }

    #[test]
    fn not_verifying_builds_a_rustls_connector() {
        #[allow(deprecated, reason = "same provider as the plugin, see client.rs")]
        let _ = rustls::crypto::ring::default_provider().install_default();
        assert!(matches!(connector(false), Some(Connector::Rustls(_))));
    }

    /// Needs internet: `cargo test -- --ignored`. badssl.com serves a self-signed certificate
    /// (and no WebSocket), so verification must fail at TLS and the unverified attempt must
    /// get past TLS to the HTTP upgrade.
    #[test]
    #[ignore = "network"]
    fn self_signed_server() {
        #[allow(deprecated, reason = "same provider as the plugin, see client.rs")]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let attempt = |verify| {
            rt.block_on(tokio_tungstenite::connect_async_tls_with_config(
                "wss://self-signed.badssl.com/",
                None,
                false,
                connector(verify),
            ))
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
        };
        let verified = attempt(true);
        assert!(
            verified.to_lowercase().contains("certificate"),
            "{verified}"
        );
        let unverified = attempt(false);
        assert!(
            !unverified.to_lowercase().contains("certificate"),
            "{unverified}"
        );
        assert!(unverified.contains("HTTP"), "{unverified}");
    }
}
