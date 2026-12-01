//! X.509-certifikat vid SSH-inloggning (när certifikatet inte används som rå SSH2-nyckel):
//! certifikatet på token eller i Windows certifikatarkiv skickas i stället för den råa nyckeln, som
//! RFC 6187 (`x509v3-rsa2048-sha256`, `x509v3-ecdsa-sha2-nistp256/384/521`, `x509v3-ssh-ed25519`:
//! `string algoritm, uint32 antal, string certifikat…, uint32 0` OCSP-svar) eller det äldre
//! `x509v3-sign-rsa` (bara certifikatets DER, signatur med SHA-1 och namnet `x509v3-sign-rsa`) som
//! PKIX-SSH och andra implementationer använder. Signaturen görs av samma signerare som för råa nycklar
//! (PKCS #11 eller CNG). Kräver den vendrade russh med `authenticate_raw_publickey_with`
//! (vendor/russh/REMOTISH-PATCH.md).

use russh::keys::{HashAlg, PublicKey};

/// En X.509-algoritm: namnet i publickey-begäran, signaturens namn och hashen till signeraren
/// (`None` = SHA-1 för RSA; ECDSA och Ed25519 bestämmer själva).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Algorithm {
    pub name: &'static str,
    pub signature: &'static str,
    pub hash: Option<HashAlg>,
    /// RFC 6187-format (med kedja) eller äldre `x509v3-sign-rsa` (bara certifikatet).
    pub chain: bool,
}

/// Algoritmerna att prova för nyckeltypen, i PKIX-SSH:s ordning.
pub fn algorithms(key: &PublicKey) -> Vec<Algorithm> {
    let a = |name, signature, hash, chain| Algorithm { name, signature, hash, chain };
    match key.algorithm().as_str() {
        "ssh-rsa" => vec![a("x509v3-rsa2048-sha256", "rsa2048-sha256", Some(HashAlg::Sha256), true), a("x509v3-sign-rsa", "x509v3-sign-rsa", None, false)],
        "ecdsa-sha2-nistp256" => vec![a("x509v3-ecdsa-sha2-nistp256", "ecdsa-sha2-nistp256", None, true)],
        "ecdsa-sha2-nistp384" => vec![a("x509v3-ecdsa-sha2-nistp384", "ecdsa-sha2-nistp384", None, true)],
        "ecdsa-sha2-nistp521" => vec![a("x509v3-ecdsa-sha2-nistp521", "ecdsa-sha2-nistp521", None, true)],
        "ssh-ed25519" => vec![a("x509v3-ssh-ed25519", "ssh-ed25519", None, true)],
        _ => Vec::new(),
    }
}

/// Nyckelbloben: RFC 6187 `string algoritm, uint32 antal, string certifikat[…], uint32 0`, eller för
/// `x509v3-sign-rsa` bara användarcertifikatets DER.
pub fn blob(alg: &Algorithm, chain: &[Vec<u8>]) -> Vec<u8> {
    if !alg.chain {
        return chain.first().cloned().unwrap_or_default();
    }
    let mut out = Vec::new();
    let put = |out: &mut Vec<u8>, b: &[u8]| {
        out.extend_from_slice(&(b.len() as u32).to_be_bytes());
        out.extend_from_slice(b);
    };
    put(&mut out, alg.name.as_bytes());
    out.extend_from_slice(&(chain.len() as u32).to_be_bytes());
    for c in chain {
        put(&mut out, c);
    }
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

/// Ämnesnamnet (DER) ur ett certifikat: TBSCertificate { [0] version, serienummer, algoritm,
/// utfärdare, giltighet, ämne, … }.
pub fn subject_der(cert: &[u8]) -> Option<Vec<u8>> {
    fn tlv(b: &[u8]) -> Option<(u8, &[u8], usize)> {
        let tag = *b.first()?;
        let first = *b.get(1)?;
        let (len, hl) = if first < 0x80 {
            (first as usize, 2)
        } else {
            let n = (first & 0x7f) as usize;
            let mut l = 0usize;
            for i in 0..n {
                l = (l << 8) | *b.get(2 + i)? as usize;
            }
            (l, 2 + n)
        };
        Some((tag, b.get(hl..hl + len)?, hl + len))
    }
    let (_, cert_body, _) = tlv(cert)?;
    let (_, tbs, _) = tlv(cert_body)?;
    let mut rest = tbs;
    let mut fields = Vec::new();
    while !rest.is_empty() && fields.len() < 7 {
        let (tag, _, used) = tlv(rest)?;
        fields.push((tag, &rest[..used]));
        rest = &rest[used..];
    }
    // Utan [0] version (v1) är ämnet femte fältet, annars sjätte.
    let idx = if fields.first()?.0 == 0xA0 { 5 } else { 4 };
    fields.get(idx).map(|(_, raw)| raw.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_formats() {
        let rsa = Algorithm { name: "x509v3-rsa2048-sha256", signature: "rsa2048-sha256", hash: Some(HashAlg::Sha256), chain: true };
        let b = blob(&rsa, &[vec![0x30, 1], vec![0x30, 2]]);
        let mut want = vec![0, 0, 0, 21];
        want.extend_from_slice(b"x509v3-rsa2048-sha256");
        want.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 2, 0x30, 1, 0, 0, 0, 2, 0x30, 2, 0, 0, 0, 0]);
        assert_eq!(b, want);
        let legacy = Algorithm { name: "x509v3-sign-rsa", signature: "x509v3-sign-rsa", hash: None, chain: false };
        assert_eq!(blob(&legacy, &[vec![0x30, 9]]), vec![0x30, 9]);
    }

    #[test]
    fn subject_from_minimal_certificate() {
        // Certificate { TBS { [0]{INT 2}, INT 1, SEQ{}, SEQ{issuer}, SEQ{}, SEQ{subject} } }
        let tbs: Vec<u8> = [&[0xA0, 3, 2, 1, 2][..], &[2, 1, 1], &[0x30, 0], &[0x30, 1, 0xAA], &[0x30, 0], &[0x30, 1, 0xBB]].concat();
        let mut t = vec![0x30, tbs.len() as u8];
        t.extend(tbs);
        let mut c = vec![0x30, t.len() as u8];
        c.extend(t);
        assert_eq!(subject_der(&c), Some(vec![0x30, 1, 0xBB]));
    }
}
