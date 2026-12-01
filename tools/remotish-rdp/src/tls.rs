//! TLS-uppgradering med rustls (blockerande `StreamOwned`).
//!
//! Certifikatkedjan valideras inte mot någon CA (RDP-servrar har nästan alltid självsignerade
//! certifikat); istället görs TOFU mot known_hosts efter handskakningen, innan några
//! inloggningsuppgifter skickas. Handskakningssignaturen verifieras däremot på riktigt, så att
//! motparten måste inneha certifikatets privata nyckel.

use std::io::{self, Read, Write};
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};

#[derive(Debug)]
struct TofuVerifier {
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for TofuVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // Identiteten kontrolleras via fingeravtryck (TOFU) efter handskakningen.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

pub struct Upgraded<S: Read + Write> {
    pub stream: StreamOwned<ClientConnection, S>,
    /// Serverns certifikat (DER).
    pub cert_der: Vec<u8>,
    /// Serverns publika nyckel (behövs av CredSSP).
    pub public_key: Vec<u8>,
}

/// Utför TLS-handskakningen över `stream`.
pub fn upgrade<S: Read + Write>(stream: S, server_name: &str) -> io::Result<Upgraded<S>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(TofuVerifier {
        algorithms: provider.signature_verification_algorithms,
    });
    let mut config = ClientConfig::builder_with_provider(Arc::clone(&provider) as Arc<CryptoProvider>)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    // CredSSP stöder inte TLS-återupptagning (MS-CSSP).
    config.resumption = rustls::client::Resumption::disabled();

    // IP-adresser och namn hanteras båda av ServerName; SNI skickas bara för DNS-namn.
    let name = ServerName::try_from(server_name.to_owned())
        .map_err(|e| io::Error::other(format!("ogiltigt servernamn för TLS: {e}")))?;
    let conn = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    let mut stream = StreamOwned::new(conn, stream);

    // Driv handskakningen till slut.
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    stream.flush()?;

    let cert_der = stream
        .conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .map(|c| c.as_ref().to_vec())
        .ok_or_else(|| io::Error::other("servern skickade inget certifikat"))?;

    let public_key = extract_public_key(&cert_der)?;

    Ok(Upgraded {
        stream,
        cert_der,
        public_key,
    })
}

fn extract_public_key(cert_der: &[u8]) -> io::Result<Vec<u8>> {
    use x509_cert::der::Decode as _;

    let cert = x509_cert::Certificate::from_der(cert_der)
        .map_err(|e| io::Error::other(format!("kunde inte tolka servercertifikatet: {e}")))?;
    cert.tbs_certificate()
        .subject_public_key_info()
        .subject_public_key
        .as_bytes()
        .map(<[u8]>::to_vec)
        .ok_or_else(|| io::Error::other("certifikatets publika nyckel är inte byte-justerad"))
}
