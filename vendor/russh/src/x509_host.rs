//! Remotish-tillägg (REMOTISH-PATCH.md): X.509-värdnycklar för klienten, RFC 6187
//! (`x509v3-rsa2048-sha256`, `x509v3-ssh-rsa`, `x509v3-ecdsa-sha2-nistp256/384/521`) och det äldre
//! `x509v3-sign-rsa`. Här tolkas bara bloben (certifikatkedjan) och signaturen; kedjan kontrolleras av
//! [`Handler::check_server_x509`](crate::client::Handler::check_server_x509).

use ssh_encoding::Decode;
use ssh_key::public::{EcdsaPublicKey, KeyData, RsaPublicKey};
use ssh_key::{Algorithm, EcdsaCurve, HashAlg, Mpint, PublicKey, Signature};

use crate::Error;

/// Algoritmen som certifikatets nyckel signerar med för ett X.509-värdnyckelnamn.
pub(crate) fn plain_algorithm(name: &str) -> Option<Algorithm> {
    Some(match name {
        "x509v3-rsa2048-sha256" => Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
        "x509v3-ssh-rsa" | "x509v3-sign-rsa" => Algorithm::Rsa { hash: None },
        "x509v3-ecdsa-sha2-nistp256" => Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
        "x509v3-ecdsa-sha2-nistp384" => Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
        "x509v3-ecdsa-sha2-nistp521" => Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
        _ => return None,
    })
}

fn tlv(b: &[u8]) -> Option<(u8, &[u8], usize)> {
    let tag = *b.first()?;
    let first = *b.get(1)?;
    let (len, hl) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7f) as usize;
        if n > 4 {
            return None;
        }
        let mut l = 0usize;
        for i in 0..n {
            l = (l << 8) | *b.get(2 + i)? as usize;
        }
        (l, 2 + n)
    };
    Some((tag, b.get(hl..hl.checked_add(len)?)?, hl + len))
}

fn seq_items(mut b: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let (tag, body, used) = tlv(b)?;
        out.push((tag, body));
        b = b.get(used..)?;
    }
    Some(out)
}

/// Certifikatets publika nyckel (SubjectPublicKeyInfo: RSA eller EC P-256/384/521).
pub(crate) fn certificate_key(cert: &[u8]) -> Option<PublicKey> {
    let (_, cert_body, _) = tlv(cert)?;
    let (_, tbs, _) = tlv(cert_body)?;
    let fields = seq_items(tbs)?;
    let idx = if fields.first()?.0 == 0xA0 { 6 } else { 5 };
    let spki = seq_items(fields.get(idx)?.1)?;
    let alg = seq_items(spki.first()?.1)?;
    let bits = spki.get(1)?.1.get(1..)?; // första byten: oanvända bitar
    let oid = alg.first()?.1;
    const RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
    const EC: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
    if oid == RSA {
        let (_, rsa, _) = tlv(bits)?;
        let items = seq_items(rsa)?;
        let (n, e) = (items.first()?.1, items.get(1)?.1);
        let key = RsaPublicKey::new(Mpint::from_positive_bytes(e), Mpint::from_positive_bytes(n)).ok()?;
        Some(PublicKey::from(key))
    } else if oid == EC {
        Some(PublicKey::from(KeyData::from(EcdsaPublicKey::from_sec1_bytes(bits).ok()?)))
    } else {
        None
    }
}

/// Värdnyckelbloben: certifikatkedjan (användarcertifikatet först) och dess publika nyckel.
pub(crate) fn parse_blob(name: &str, blob: &[u8]) -> Result<(Vec<Vec<u8>>, PublicKey), Error> {
    let chain = if name == "x509v3-sign-rsa" {
        vec![blob.to_vec()]
    } else {
        let mut r = blob;
        let alg = String::decode(&mut r)?;
        if alg != name {
            return Err(Error::KexInit);
        }
        let n = u32::decode(&mut r)? as usize;
        if n == 0 || n > 16 {
            return Err(Error::KexInit);
        }
        let mut chain = Vec::with_capacity(n);
        for _ in 0..n {
            chain.push(Vec::<u8>::decode(&mut r)?);
        }
        chain
    };
    let key = chain.first().and_then(|c| certificate_key(c)).ok_or(Error::KexInit)?;
    match (plain_algorithm(name), key.algorithm()) {
        (Some(Algorithm::Rsa { .. }), Algorithm::Rsa { .. }) => {}
        (Some(a), b) if a == b => {}
        _ => return Err(Error::KexInit),
    }
    Ok((chain, key))
}

/// Signaturen över utbytets hash: `string namn, string data`, där RSA-namnen är
/// `rsa2048-sha256`, `ssh-rsa`, `x509v3-sign-rsa` (SHA-1) eller `rsa-sha2-*`, och ECDSA som RFC 5656.
pub(crate) fn signature(name: &str, blob: &[u8]) -> Result<Signature, Error> {
    let mut r = blob;
    let sig_name = String::decode(&mut r)?;
    let data = Vec::<u8>::decode(&mut r)?;
    let algorithm = match plain_algorithm(name).ok_or(Error::KexInit)? {
        Algorithm::Rsa { .. } => Algorithm::Rsa {
            hash: match sig_name.as_str() {
                "rsa2048-sha256" | "rsa-sha2-256" => Some(HashAlg::Sha256),
                "rsa-sha2-512" => Some(HashAlg::Sha512),
                "ssh-rsa" | "x509v3-sign-rsa" | "x509v3-ssh-rsa" => None,
                _ => return Err(Error::WrongServerSig),
            },
        },
        other => other,
    };
    Signature::new(algorithm, data).map_err(|_| Error::WrongServerSig)
}
