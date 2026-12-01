//! TLS för Telnet/TLS (protokollet "Telnet/TLS", tidigare "Telnet/SSL", port 992): hela
//! Telnet-strömmen går i en TLS-tunnel. Certifikatkontrollen ("Certificate
//! validation"): `Standard` (Windows betrodda rotcertifikat och värdnamnet), `Manual` (ett
//! certifikat som inte godkänns visas för användaren, som kan godta det en gång eller spara det)
//! och `Disabled` (ingen kontroll).

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncWrite};

/// Certifikatkontrollen ("Certificate validation").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validation {
    Standard,
    Manual,
    Disabled,
}

impl Validation {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("standard") => Ok(Self::Standard),
            Some("manual") | Some("manuell") => Ok(Self::Manual),
            Some("disabled") | Some("none") | Some("av") => Ok(Self::Disabled),
            Some(other) => Err(format!("Okänd certifikatkontroll: {other} (standard, manual eller disabled)")),
        }
    }
}

/// Vad handskakningen gav: certifikatets fingeravtryck (SHA-256), varför standardkontrollen inte
/// godkände det (om den inte gjorde det), TLS-version och chiffersvit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TlsInfo {
    pub fingerprint: String,
    pub problem: Option<String>,
    pub version: String,
    pub cipher: String,
}

/// SHA-256-fingeravtryck som `AB:CD:…`.
pub fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der).as_ref().iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// Läsbar beskrivning av varför certifikatet inte godkändes.
fn describe(e: &rustls::Error, host: &str) -> String {
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            CertificateError::UnknownIssuer => "utfärdaren är inte betrodd (t.ex. ett självsignerat certifikat)".into(),
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => format!("certifikatet gäller inte för {host}"),
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => "certifikatet har gått ut".into(),
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => "certifikatet gäller inte ännu".into(),
            CertificateError::Revoked => "certifikatet är återkallat".into(),
            other => format!("ogiltigt certifikat ({other:?})"),
        },
        other => other.to_string(),
    }
}

#[derive(Debug)]
struct Verifier {
    standard: Option<Arc<rustls::client::WebPkiServerVerifier>>,
    standard_error: Option<String>,
    mode: Validation,
    host: String,
    seen: Arc<Mutex<(String, Option<String>)>>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, intermediates: &[CertificateDer<'_>], server_name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        let result = match &self.standard {
            Some(v) => v.verify_server_cert(end_entity, intermediates, server_name, ocsp, now).map_err(|e| describe(&e, &self.host)),
            None => Err(self.standard_error.clone().unwrap_or_else(|| "inga betrodda rotcertifikat".into())),
        };
        let problem = result.as_ref().err().cloned();
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = (fp, problem.clone());
        match (result, self.mode) {
            (Ok(v), _) => Ok(v),
            (Err(_), Validation::Manual | Validation::Disabled) => Ok(ServerCertVerified::assertion()),
            (Err(e), Validation::Standard) => Err(rustls::Error::General(format!("Certifikatet godkändes inte: {e}"))),
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Windows betrodda rotcertifikat (läses en gång).
fn roots() -> Result<Arc<rustls::RootCertStore>, String> {
    static ROOTS: std::sync::OnceLock<Result<Arc<rustls::RootCertStore>, String>> = std::sync::OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut store = rustls::RootCertStore::empty();
            let loaded = rustls_native_certs::load_native_certs();
            for c in loaded.certs {
                let _ = store.add(c);
            }
            if store.is_empty() { Err("inga betrodda rotcertifikat hittades i Windows certifikatarkiv".into()) } else { Ok(Arc::new(store)) }
        })
        .clone()
}

/// Gör TLS-handskakningen över `stream` mot `host`. Med `Standard` avbryts den om certifikatet
/// inte godkänns; med `Manual`/`Disabled` går den igenom och `TlsInfo::problem` säger varför
/// certifikatet inte godkändes (anroparen frågar användaren eller varnar).
pub async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(stream: S, host: &str, mode: Validation) -> Result<(tokio_rustls::client::TlsStream<S>, TlsInfo), String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let (standard, standard_error) = match roots() {
        Ok(r) => match rustls::client::WebPkiServerVerifier::builder_with_provider(r, provider.clone()).build() {
            Ok(v) => (Some(v), None),
            Err(e) => (None, Some(e.to_string())),
        },
        Err(e) => (None, Some(e)),
    };
    let seen = Arc::new(Mutex::new((String::new(), None)));
    let verifier = Arc::new(Verifier { standard, standard_error, mode, host: host.to_string(), seen: seen.clone(), algorithms: provider.signature_verification_algorithms });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_string()).map_err(|_| format!("Ogiltigt värdnamn för TLS: {host}"))?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, stream).await.map_err(|e| {
        let text = e.to_string();
        match text.find("Certifikatet godkändes inte") {
            Some(i) => text[i..].to_string(),
            None => format!("TLS-handskakningen misslyckades: {text}"),
        }
    })?;
    let (fingerprint, problem) = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (_, conn) = tls.get_ref();
    let version = conn.protocol_version().map(|v| format!("{v:?}").replace('_', ".").replace("TLSv1.", "TLS 1.")).unwrap_or_default();
    let cipher = conn.negotiated_cipher_suite().map(|c| format!("{:?}", c.suite())).unwrap_or_default();
    Ok((tls, TlsInfo { fingerprint, problem, version, cipher }))
}

/// Kontrollerar en X.509-värdcertifikatkedja (SSH, RFC 6187) mot CA-certifikaten i `ca_pem`: kedjan,
/// giltighetstiden, användningen (serverAuth) och att certifikatet gäller för `host`.
pub fn verify_chain_with_ca(ca_pem: &std::path::Path, chain: &[Vec<u8>], host: &str) -> Result<(), String> {
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_file_iter(ca_pem).map_err(|e| format!("Kunde inte läsa CA-filen {}: {e}", ca_pem.display()))? {
        roots.add(c.map_err(|e| format!("CA-filen {}: {e}", ca_pem.display()))?).map_err(|e| format!("CA-filen {}: {e}", ca_pem.display()))?;
    }
    if roots.is_empty() {
        return Err(format!("Inga certifikat i CA-filen {}", ca_pem.display()));
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build().map_err(|e| e.to_string())?;
    let leaf = CertificateDer::from(chain.first().ok_or("tom certifikatkedja")?.clone());
    let rest: Vec<CertificateDer<'_>> = chain.iter().skip(1).map(|c| CertificateDer::from(c.clone())).collect();
    let name = ServerName::try_from(host.to_string()).map_err(|_| format!("Ogiltigt värdnamn: {host}"))?;
    verifier.verify_server_cert(&leaf, &rest, &name, &[], UnixTime::now()).map(|_| ()).map_err(|e| describe(&e, host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_names() {
        assert_eq!(Validation::parse(None).unwrap(), Validation::Standard);
        assert_eq!(Validation::parse(Some("Manual")).unwrap(), Validation::Manual);
        assert_eq!(Validation::parse(Some("disabled")).unwrap(), Validation::Disabled);
        assert!(Validation::parse(Some("kanske")).is_err());
        assert_eq!(fingerprint(b"abc").len(), 32 * 3 - 1);
    }
}
