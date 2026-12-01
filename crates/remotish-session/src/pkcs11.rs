//! PKCS #11 (smartkort, USB-token, HSM) för SSH-inloggning med publik nyckel, där
//! certifikatet från en PKCS #11-leverantörs-DLL används som rå SSH2-nyckel: leverantörens DLL laddas, användaren loggar in på token med sin
//! PIN och nycklarna på token provas (alla, eller den som valts med etikett eller CKA_ID). Den privata
//! nyckeln lämnar aldrig token; servern får signaturen från `C_Sign`:
//! RSA (`CKM_SHA256_RSA_PKCS`/`CKM_SHA512_RSA_PKCS` för `rsa-sha2-256/512`), ECDSA P-256/P-384/P-521
//! (`CKM_ECDSA` över SHA-256/384/512, `ecdsa-sha2-nistp*`) och Ed25519 (`CKM_EDDSA`, `ssh-ed25519`).

use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::mechanism::Mechanism;
use cryptoki::mechanism::eddsa::{EddsaParams, EddsaSignatureScheme};
use cryptoki::object::{Attribute, AttributeType, KeyType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;
use russh::keys::HashAlg;
use russh::keys::ssh_key::public::{EcdsaPublicKey, Ed25519PublicKey, KeyData, RsaPublicKey};
use russh::keys::ssh_key::{Mpint, PublicKey};

/// Något som signerar med en nyckel som inte finns i en fil (token eller Windows certifikatarkiv).
pub trait RawSigner {
    /// Signaturtyp och signatur (SSH-kodad för ECDSA) för `data`.
    fn sign(&self, key: &PublicKey, hash: Option<HashAlg>, data: &[u8]) -> Result<(String, Vec<u8>), String>;
}

/// Nyckeltyp på token.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Rsa,
    Ecdsa(&'static str, &'static ring::digest::Algorithm),
    Ed25519,
}

/// En nyckel på token: SSH-nyckeln och objektet som signerar.
pub struct TokenKey {
    pub public: PublicKey,
    pub label: String,
    /// CKA_ID i hex.
    pub id: String,
    /// Certifikatet (DER) med samma CKA_ID på token, för X.509-inloggning.
    pub certificate: Option<Vec<u8>>,
    handle: ObjectHandle,
    kind: Kind,
}

/// En inloggad session mot token.
pub struct Token {
    // Fältordningen: sessionen stängs före biblioteket.
    session: Session,
    _ctx: Pkcs11,
    pub label: String,
    pub keys: Vec<TokenKey>,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("PKCS #11: {e}")
}

/// `C_Initialize`; ett bibliotek som redan initierats i processen (t.ex. av en annan del av appen)
/// går också bra.
fn init(ctx: &Pkcs11) -> Result<(), String> {
    match ctx.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK)) {
        Ok(()) => Ok(()),
        Err(cryptoki::error::Error::Pkcs11(cryptoki::error::RvError::CryptokiAlreadyInitialized, _)) => Ok(()),
        Err(e) => Err(err(e)),
    }
}

/// Token-etiketten för den första platsen med en token (för PIN-frågan).
pub fn token_label(provider: &str) -> Result<String, String> {
    let ctx = Pkcs11::new(provider).map_err(|e| format!("Kunde inte läsa PKCS #11-biblioteket {provider}: {e}"))?;
    init(&ctx)?;
    let slot = *ctx.get_slots_with_token().map_err(err)?.first().ok_or("PKCS #11: ingen token hittades")?;
    let label = ctx.get_token_info(slot).map_err(err)?.label().trim().to_string();
    Ok(label)
}

/// Kurvan ur CKA_EC_PARAMS (DER-kodad OID eller, för Edwards, en tryckbar sträng).
fn curve(params: &[u8]) -> Option<Kind> {
    const P256: &[u8] = &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
    const P384: &[u8] = &[0x06, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x22];
    const P521: &[u8] = &[0x06, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x23];
    const ED25519: &[u8] = &[0x06, 0x03, 0x2B, 0x65, 0x70];
    match params {
        P256 => Some(Kind::Ecdsa("ecdsa-sha2-nistp256", &ring::digest::SHA256)),
        P384 => Some(Kind::Ecdsa("ecdsa-sha2-nistp384", &ring::digest::SHA384)),
        P521 => Some(Kind::Ecdsa("ecdsa-sha2-nistp521", &ring::digest::SHA512)),
        ED25519 => Some(Kind::Ed25519),
        p if p.ends_with(b"edwards25519") => Some(Kind::Ed25519),
        _ => None,
    }
}

/// CKA_EC_POINT är en DER OCTET STRING runt punkten (vissa bibliotek lämnar den rå).
fn unwrap_point(p: &[u8]) -> &[u8] {
    match p {
        [0x04, n, rest @ ..] if usize::from(*n) == rest.len() && *n < 0x80 => rest,
        [0x04, 0x81, n, rest @ ..] if usize::from(*n) == rest.len() => rest,
        _ => p,
    }
}

/// SSH-signaturen för ECDSA: `mpint r, mpint s` (RFC 5656) ur PKCS #11:s `r || s`.
pub fn ecdsa_ssh_signature(raw: &[u8]) -> Vec<u8> {
    let (r, s) = raw.split_at(raw.len() / 2);
    let mpint = |x: &[u8]| {
        let x = &x[x.iter().take_while(|b| **b == 0).count()..];
        let mut v = Vec::with_capacity(x.len() + 5);
        let pad = x.first().is_some_and(|b| b & 0x80 != 0);
        v.extend_from_slice(&((x.len() + usize::from(pad)) as u32).to_be_bytes());
        if pad {
            v.push(0);
        }
        v.extend_from_slice(x);
        v
    };
    [mpint(r), mpint(s)].concat()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Passar nyckeln valet (ett visst certifikat valt)? Etikett (utan skiftläge),
/// CKA_ID i hex eller SHA-256-fingeravtrycket.
fn selected(selector: Option<&str>, label: &str, id: &str, public: &PublicKey) -> bool {
    let Some(sel) = selector.map(str::trim).filter(|s| !s.is_empty()) else { return true };
    sel.eq_ignore_ascii_case(label) || sel.eq_ignore_ascii_case(id) || sel == public.fingerprint(HashAlg::Sha256).to_string()
}

impl Token {
    /// Öppnar den första token hos leverantören, loggar in med `pin` och läser nycklarna (RSA, ECDSA,
    /// Ed25519); med `selector` bara den valda.
    pub fn open(provider: &str, pin: &str, selector: Option<&str>) -> Result<Self, String> {
        let ctx = Pkcs11::new(provider).map_err(|e| format!("Kunde inte läsa PKCS #11-biblioteket {provider}: {e}"))?;
        init(&ctx)?;
        let slot = *ctx.get_slots_with_token().map_err(err)?.first().ok_or("PKCS #11: ingen token hittades")?;
        let label = ctx.get_token_info(slot).map_err(err)?.label().trim().to_string();
        let session = ctx.open_ro_session(slot).map_err(err)?;
        session.login(UserType::User, Some(&AuthPin::from(pin.to_string()))).map_err(|e| format!("PKCS #11: inloggningen på token {label} misslyckades ({e})"))?;
        let handles = session.find_objects(&[Attribute::Class(ObjectClass::PRIVATE_KEY), Attribute::Sign(true)]).map_err(err)?;
        let mut keys = Vec::new();
        for handle in handles {
            let attrs = session.get_attributes(handle, &[AttributeType::KeyType, AttributeType::Label, AttributeType::Id]).map_err(err)?;
            let (mut kt, mut name, mut id) = (None, String::new(), Vec::new());
            for a in attrs {
                match a {
                    Attribute::KeyType(k) => kt = Some(k),
                    Attribute::Label(v) => name = String::from_utf8_lossy(&v).into_owned(),
                    Attribute::Id(v) => id = v,
                    _ => {}
                }
            }
            let Some((public, kind)) = Self::public_key(&session, handle, kt, &id)? else { continue };
            if selected(selector, &name, &hex(&id), &public) {
                let certificate = session
                    .find_objects(&[Attribute::Class(ObjectClass::CERTIFICATE), Attribute::Id(id.clone())])
                    .map_err(err)?
                    .first()
                    .and_then(|h| session.get_attributes(*h, &[AttributeType::Value]).ok())
                    .and_then(|a| a.into_iter().find_map(|a| if let Attribute::Value(v) = a { Some(v) } else { None }));
                keys.push(TokenKey { public, label: name, id: hex(&id), certificate, handle, kind });
            }
        }
        if keys.is_empty() && selector.is_some_and(|s| !s.trim().is_empty()) {
            return Err(format!("PKCS #11: ingen nyckel på token {label} matchar {}", selector.unwrap_or_default()));
        }
        Ok(Self { session, _ctx: ctx, label, keys })
    }

    /// Den publika nyckeln: RSA ur den privata nyckelns modulus/exponent, EC ur den publika nyckeln
    /// med samma CKA_ID (CKA_EC_POINT finns bara där).
    fn public_key(session: &Session, handle: ObjectHandle, kt: Option<KeyType>, id: &[u8]) -> Result<Option<(PublicKey, Kind)>, String> {
        let get = |h: ObjectHandle, t: AttributeType| -> Result<Option<Vec<u8>>, String> {
            Ok(session.get_attributes(h, &[t]).map_err(err)?.into_iter().find_map(|a| match a {
                Attribute::Modulus(v) | Attribute::PublicExponent(v) | Attribute::EcParams(v) | Attribute::EcPoint(v) => Some(v),
                _ => None,
            }))
        };
        match kt {
            Some(KeyType::RSA) => {
                let (Some(n), Some(e)) = (get(handle, AttributeType::Modulus)?, get(handle, AttributeType::PublicExponent)?) else { return Ok(None) };
                let rsa = RsaPublicKey::new(Mpint::from_positive_bytes(&e), Mpint::from_positive_bytes(&n)).map_err(err)?;
                Ok(Some((PublicKey::from(rsa), Kind::Rsa)))
            }
            Some(KeyType::EC) | Some(KeyType::EC_EDWARDS) => {
                let Some(params) = get(handle, AttributeType::EcParams)? else { return Ok(None) };
                let Some(kind) = curve(&params) else { return Ok(None) };
                let publics = session.find_objects(&[Attribute::Class(ObjectClass::PUBLIC_KEY), Attribute::Id(id.to_vec())]).map_err(err)?;
                let Some(point) = publics.first().map(|h| get(*h, AttributeType::EcPoint)).transpose()?.flatten() else { return Ok(None) };
                let point = unwrap_point(&point);
                let data = match kind {
                    Kind::Ed25519 => KeyData::from(Ed25519PublicKey(point.try_into().map_err(|_| err("Ed25519-nyckeln har fel längd"))?)),
                    _ => KeyData::from(EcdsaPublicKey::from_sec1_bytes(point).map_err(err)?),
                };
                Ok(Some((PublicKey::from(data), kind)))
            }
            _ => Ok(None),
        }
    }
}

impl RawSigner for Token {
    fn sign(&self, key: &PublicKey, hash: Option<HashAlg>, data: &[u8]) -> Result<(String, Vec<u8>), String> {
        let k = self.keys.iter().find(|k| k.public.key_data() == key.key_data()).ok_or("PKCS #11: nyckeln finns inte på token")?;
        match k.kind {
            Kind::Rsa => {
                let (mechanism, name) = match hash {
                    Some(HashAlg::Sha512) => (Mechanism::Sha512RsaPkcs, "rsa-sha2-512"),
                    Some(_) => (Mechanism::Sha256RsaPkcs, "rsa-sha2-256"),
                    None => (Mechanism::Sha1RsaPkcs, "ssh-rsa"),
                };
                Ok((name.to_string(), self.session.sign(&mechanism, k.handle, data).map_err(err)?))
            }
            Kind::Ecdsa(name, digest) => {
                let h = ring::digest::digest(digest, data);
                let raw = self.session.sign(&Mechanism::Ecdsa, k.handle, h.as_ref()).map_err(err)?;
                Ok((name.to_string(), ecdsa_ssh_signature(&raw)))
            }
            Kind::Ed25519 => {
                let sig = self.session.sign(&Mechanism::Eddsa(EddsaParams::new(EddsaSignatureScheme::Pure)), k.handle, data).map_err(err)?;
                Ok(("ssh-ed25519".to_string(), sig))
            }
        }
    }
}

/// russh:s signerare: lägger till signaturen (`string typ, string signatur`) efter datat, som
/// agentens signerare.
/// Med `signature` sätts signaturens namn (X.509: `x509v3-sign-rsa`, `rsa2048-sha256` …).
pub struct TokenSigner<T: RawSigner> {
    pub signer: T,
    pub signature: Option<String>,
}

impl<T: RawSigner> TokenSigner<T> {
    pub fn new(signer: T) -> Self {
        Self { signer, signature: None }
    }
}

#[derive(Debug)]
pub struct SignError(pub String);

impl From<russh::SendError> for SignError {
    fn from(e: russh::SendError) -> Self {
        Self(format!("{e:?}"))
    }
}

impl std::fmt::Display for SignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Kodar `string typ, string signatur` som SSH-signaturblobben (med längd först).
pub fn signature_blob(kind: &str, sig: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(kind.len() + sig.len() + 12);
    out.extend_from_slice(&((kind.len() + sig.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(&(kind.len() as u32).to_be_bytes());
    out.extend_from_slice(kind.as_bytes());
    out.extend_from_slice(&(sig.len() as u32).to_be_bytes());
    out.extend_from_slice(sig);
    out
}

impl<T: RawSigner + Send> russh::Signer for TokenSigner<T> {
    type Error = SignError;

    #[allow(clippy::manual_async_fn)]
    fn auth_sign(&mut self, key: &russh::keys::agent::AgentIdentity, hash_alg: Option<HashAlg>, to_sign: Vec<u8>) -> impl std::future::Future<Output = Result<Vec<u8>, Self::Error>> + Send {
        let result = match key {
            russh::keys::agent::AgentIdentity::PublicKey { key, .. } => self.signer.sign(key, hash_alg, &to_sign),
            _ => Err("PKCS #11: certifikat stöds inte".to_string()),
        };
        let name = self.signature.clone();
        async move {
            let (kind, sig) = result.map_err(SignError)?;
            let kind = name.unwrap_or(kind);
            let mut data = to_sign;
            data.extend_from_slice(&signature_blob(&kind, &sig));
            Ok(data)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_layout() {
        let b = signature_blob("rsa-sha2-256", &[1, 2, 3]);
        assert_eq!(&b[..4], &(12u32 + 3 + 8).to_be_bytes());
        assert_eq!(&b[4..8], &12u32.to_be_bytes());
        assert_eq!(&b[8..20], b"rsa-sha2-256");
        assert_eq!(&b[20..], &[0, 0, 0, 3, 1, 2, 3]);
    }
}
