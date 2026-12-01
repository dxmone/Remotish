// Remotish-tillägg: GSSAPI-nyckelutbyte (RFC 4462 avsnitt 2, RFC 8732) och inloggningen
// `gssapi-keyex` (RFC 4462 avsnitt 4) för klienten. Själva GSS-API-kontexten (Kerberos i Windows
// SSPI eller annan) ligger hos programmet och nås genom `GssKexContext`.

use std::fmt;
use std::sync::{Arc, Mutex};

use crate::kex;

/// GSS-API-kontexten som nyckelutbytet och `gssapi-keyex` använder. Anropen görs synkront från
/// nyckelutbytet; första token bör därför vara framtagen i förväg om den kräver nätverk (KDC).
pub trait GssKexContext: Send {
    /// Första token till `SSH_MSG_KEXGSS_INIT` (GSS_Init_sec_context utan indata).
    fn init(&mut self) -> Result<Vec<u8>, String>;
    /// Nästa steg med serverns token. Returnerar (token att skicka, kontexten är upprättad).
    fn step(&mut self, token: &[u8]) -> Result<(Option<Vec<u8>>, bool), String>;
    /// GSS_VerifyMIC av serverns MIC över utbytets hash H.
    fn verify_mic(&mut self, data: &[u8], mic: &[u8]) -> Result<(), String>;
    /// GSS_GetMIC för `gssapi-keyex`.
    fn get_mic(&mut self, data: &[u8]) -> Result<Vec<u8>, String>;
}

/// Delad GSS-kontext för `client::Config::gss_kex` och `Handle::authenticate_gssapi_keyex`.
#[derive(Clone)]
pub struct GssKex(pub Arc<Mutex<dyn GssKexContext>>);

impl GssKex {
    pub fn new(ctx: impl GssKexContext + 'static) -> Self {
        GssKex(Arc::new(Mutex::new(ctx)))
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut dyn GssKexContext) -> Result<T, String>) -> Result<T, crate::Error> {
        let mut ctx = self.0.lock().map_err(|_| crate::Error::GssKex("GSS-kontexten är förgiftad".into()))?;
        f(&mut *ctx).map_err(crate::Error::GssKex)
    }
}

impl fmt::Debug for GssKex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GssKex")
    }
}

/// GSS-nyckelutbytena med Kerberos V5 (suffixet är base64(MD5(DER-OID 1.2.840.113554.1.2.2))).
pub const GSS_KRB5_KEXES: &[kex::Name] = &[kex::GSS_CURVE25519_SHA256_KRB5, kex::GSS_NISTP256_SHA256_KRB5, kex::GSS_GROUP16_SHA512_KRB5, kex::GSS_GROUP14_SHA256_KRB5];

/// Är namnet ett GSS-nyckelutbyte (`gss-*`)?
pub fn is_gss_kex(name: &kex::Name) -> bool {
    name.as_ref().starts_with("gss-")
}
