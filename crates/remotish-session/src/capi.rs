//! Windows personliga certifikatarkiv (`CurrentUser\My`) för SSH-inloggning: ett
//! certifikat ur det personliga CAPI-arkivet som rå SSH2-nyckel
//! (`capi::rawkey::my`): certifikatens publika nyckel används som SSH-nyckel och signaturen görs av
//! Windows (CNG, `NCryptSignHash`) – den privata nyckeln lämnar aldrig arkivet. RSA
//! (`rsa-sha2-256/512`) och ECDSA P-256/P-384/P-521. Med en väljare används bara certifikatet med
//! det tumavtrycket (SHA-1, hex) eller ett ämnesnamn som innehåller texten.

use crate::pkcs11::{RawSigner, ecdsa_ssh_signature};
use russh::keys::HashAlg;
use russh::keys::ssh_key::public::{EcdsaPublicKey, KeyData, RsaPublicKey};
use russh::keys::ssh_key::{Mpint, PublicKey};

/// Ett certifikat med privat nyckel i arkivet.
pub struct CapiKey {
    pub public: PublicKey,
    pub subject: String,
    /// SHA-1-tumavtryck i hex (som Windows visar det).
    pub thumbprint: String,
    /// Certifikatet (DER), för X.509-inloggning.
    pub certificate: Vec<u8>,
    #[cfg(windows)]
    key: usize,
    #[cfg(windows)]
    free_key: bool,
    ecdsa: Option<(&'static str, &'static ring::digest::Algorithm)>,
}

/// Certifikaten med privat nyckel i `CurrentUser\My`.
pub struct CapiStore {
    pub keys: Vec<CapiKey>,
}

// SAFETY: nyckelhandtagen är CNG-handtag som får användas från vilken tråd som helst.
unsafe impl Send for CapiStore {}

/// Läser en DER-längd; returnerar (längd, antal längdbytes).
fn der_len(b: &[u8]) -> Option<(usize, usize)> {
    let first = *b.first()?;
    if first < 0x80 {
        return Some((first as usize, 1));
    }
    let n = (first & 0x7f) as usize;
    let mut len = 0usize;
    for i in 0..n {
        len = (len << 8) | *b.get(1 + i)? as usize;
    }
    Some((len, 1 + n))
}

/// RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER } → (n, e).
pub fn parse_rsa_public(der: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let read = |b: &[u8], tag: u8| -> Option<(Vec<u8>, usize)> {
        if *b.first()? != tag {
            return None;
        }
        let (len, l) = der_len(&b[1..])?;
        Some((b.get(1 + l..1 + l + len)?.to_vec(), 1 + l + len))
    };
    let (seq, _) = read(der, 0x30)?;
    let (n, used) = read(&seq, 0x02)?;
    let (e, _) = read(&seq[used..], 0x02)?;
    Some((n, e))
}

fn ecdsa_curve(oid_der: &[u8]) -> Option<(&'static str, &'static ring::digest::Algorithm)> {
    match oid_der {
        [0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07] => Some(("ecdsa-sha2-nistp256", &ring::digest::SHA256)),
        [0x06, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x22] => Some(("ecdsa-sha2-nistp384", &ring::digest::SHA384)),
        [0x06, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x23] => Some(("ecdsa-sha2-nistp521", &ring::digest::SHA512)),
        _ => None,
    }
}

fn matches(selector: Option<&str>, subject: &str, thumbprint: &str) -> bool {
    match selector.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(s) => s.replace([' ', ':'], "").eq_ignore_ascii_case(thumbprint) || subject.to_lowercase().contains(&s.to_lowercase()),
    }
}

#[cfg(windows)]
impl CapiStore {
    /// Öppnar arkivet och hämtar certifikaten som har en privat nyckel (utan dialoger).
    pub fn open(selector: Option<&str>) -> Result<Self, String> {
        use windows_sys::Win32::Security::Cryptography::*;
        let store_name: Vec<u16> = "MY\0".encode_utf16().collect();
        // SAFETY: anropen följer CryptoAPI:s regler; varje certifikatkontext som behålls dupliceras inte
        // (bara nyckeln behålls) och arkivet stängs innan funktionen returnerar.
        unsafe {
            let store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG, store_name.as_ptr().cast());
            if store.is_null() {
                return Err("Kunde inte öppna certifikatarkivet CurrentUser\\My".into());
            }
            let mut keys = Vec::new();
            let mut cert = CertEnumCertificatesInStore(store, std::ptr::null());
            while !cert.is_null() {
                let c = &*cert;
                let der = std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize);
                let thumbprint: String = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, der).as_ref().iter().map(|b| format!("{b:02X}")).collect();
                let mut name = vec![0u16; 512];
                let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), name.as_mut_ptr(), name.len() as u32);
                let subject = String::from_utf16_lossy(&name[..(n as usize).saturating_sub(1)]);
                let info = &*c.pCertInfo;
                let spki = &info.SubjectPublicKeyInfo;
                let oid = std::ffi::CStr::from_ptr(spki.Algorithm.pszObjId.cast()).to_string_lossy().into_owned();
                let bits = std::slice::from_raw_parts(spki.PublicKey.pbData, spki.PublicKey.cbData as usize);
                let params = std::slice::from_raw_parts(spki.Algorithm.Parameters.pbData, spki.Algorithm.Parameters.cbData as usize);
                let public = match oid.as_str() {
                    "1.2.840.113549.1.1.1" => parse_rsa_public(bits).and_then(|(n, e)| RsaPublicKey::new(Mpint::from_positive_bytes(&e), Mpint::from_positive_bytes(&n)).ok()).map(|k| (PublicKey::from(k), None)),
                    "1.2.840.10045.2.1" => ecdsa_curve(params).and_then(|curve| EcdsaPublicKey::from_sec1_bytes(bits).ok().map(|k| (PublicKey::from(KeyData::from(k)), Some(curve)))),
                    _ => None,
                };
                if let Some((public, ecdsa)) = public
                    && matches(selector, &subject, &thumbprint)
                {
                    let mut key: HCRYPTPROV_OR_NCRYPT_KEY_HANDLE = 0;
                    let mut spec: CERT_KEY_SPEC = 0;
                    let mut free = 0;
                    if CryptAcquireCertificatePrivateKey(cert, CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG | CRYPT_ACQUIRE_SILENT_FLAG, std::ptr::null(), &mut key, &mut spec, &mut free) != 0 {
                        keys.push(CapiKey { public, subject, thumbprint, certificate: der.to_vec(), key, free_key: free != 0, ecdsa });
                    }
                }
                cert = CertEnumCertificatesInStore(store, cert);
            }
            CertCloseStore(store, 0);
            if keys.is_empty() {
                return Err(match selector {
                    Some(s) if !s.trim().is_empty() => format!("Inget certifikat med privat nyckel i CurrentUser\\My matchar {s}"),
                    _ => "Inga certifikat med privat nyckel i CurrentUser\\My".into(),
                });
            }
            Ok(Self { keys })
        }
    }
}

#[cfg(not(windows))]
impl CapiStore {
    pub fn open(_selector: Option<&str>) -> Result<Self, String> {
        Err("Windows certifikatarkiv finns bara i Windows".into())
    }
}

#[cfg(windows)]
impl Drop for CapiStore {
    fn drop(&mut self) {
        for k in &self.keys {
            if k.free_key {
                // SAFETY: handtaget kom från CryptAcquireCertificatePrivateKey med "anroparen frigör".
                unsafe { windows_sys::Win32::Security::Cryptography::NCryptFreeObject(k.key) };
            }
        }
    }
}

impl RawSigner for CapiStore {
    #[cfg(windows)]
    fn sign(&self, key: &PublicKey, hash: Option<HashAlg>, data: &[u8]) -> Result<(String, Vec<u8>), String> {
        use windows_sys::Win32::Security::Cryptography::*;
        let k = self.keys.iter().find(|k| k.public.key_data() == key.key_data()).ok_or("Certifikatet finns inte i arkivet")?;
        let sign = |digest: &[u8], padding: *const core::ffi::c_void, flags: u32| -> Result<Vec<u8>, String> {
            let mut len = 0u32;
            // SAFETY: storleken frågas först, sedan skrivs signaturen i en buffert av den storleken.
            unsafe {
                let hr = NCryptSignHash(k.key, padding, digest.as_ptr(), digest.len() as u32, std::ptr::null_mut(), 0, &mut len, flags | NCRYPT_SILENT_FLAG);
                if hr != 0 {
                    return Err(format!("Windows kunde inte signera med {} (0x{hr:08X})", k.subject));
                }
                let mut sig = vec![0u8; len as usize];
                let hr = NCryptSignHash(k.key, padding, digest.as_ptr(), digest.len() as u32, sig.as_mut_ptr(), len, &mut len, flags | NCRYPT_SILENT_FLAG);
                if hr != 0 {
                    return Err(format!("Windows kunde inte signera med {} (0x{hr:08X})", k.subject));
                }
                sig.truncate(len as usize);
                Ok(sig)
            }
        };
        match k.ecdsa {
            Some((name, alg)) => {
                let h = ring::digest::digest(alg, data);
                Ok((name.to_string(), ecdsa_ssh_signature(&sign(h.as_ref(), std::ptr::null(), 0)?)))
            }
            None => {
                let (alg, wname, name): (_, &str, &str) = match hash {
                    Some(HashAlg::Sha512) => (&ring::digest::SHA512, "SHA512\0", "rsa-sha2-512"),
                    Some(_) => (&ring::digest::SHA256, "SHA256\0", "rsa-sha2-256"),
                    None => (&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, "SHA1\0", "ssh-rsa"),
                };
                let h = ring::digest::digest(alg, data);
                let wide: Vec<u16> = wname.encode_utf16().collect();
                let info = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: wide.as_ptr() };
                Ok((name.to_string(), sign(h.as_ref(), (&info as *const BCRYPT_PKCS1_PADDING_INFO).cast(), BCRYPT_PAD_PKCS1)?))
            }
        }
    }

    #[cfg(not(windows))]
    fn sign(&self, _key: &PublicKey, _hash: Option<HashAlg>, _data: &[u8]) -> Result<(String, Vec<u8>), String> {
        Err("Windows certifikatarkiv finns bara i Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsa_der_and_selector() {
        // SEQUENCE { INTEGER 0x00C5, INTEGER 0x010001 }
        let der = [0x30, 0x09, 0x02, 0x02, 0x00, 0xC5, 0x02, 0x03, 0x01, 0x00, 0x01];
        assert_eq!(parse_rsa_public(&der), Some((vec![0x00, 0xC5], vec![1, 0, 1])));
        assert!(parse_rsa_public(&[0x31, 0x00]).is_none());
        assert!(matches(None, "CN=x", "AB"));
        assert!(matches(Some("ab"), "CN=x", "AB"));
        assert!(matches(Some("remotish"), "Remotish test", "AB"));
        assert!(!matches(Some("annan"), "Remotish test", "AB"));
    }
}
