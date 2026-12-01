//! Remotish-tillägg: delegering av inloggningsuppgifter (RFC 4121 4.1.1.1): en vidarebefordrad TGT
//! i ett KRB-CRED-meddelande (RFC 4120 5.8) i autentiserarens checksumma.

use picky_krb::crypto::CipherSuite;
use picky_krb::messages::{EncTgsRepPart, TgsRep};

use crate::{Error, ErrorKind, Result, Secret};

/// Nyckelanvändning för KRB-CRED:s krypterade del (RFC 4120 7.5.1).
const KRB_CRED_ENC_PART: i32 = 14;

/// DER-längd.
fn der_len(n: usize, out: &mut Vec<u8>) {
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = n.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    der_len(content.len(), &mut out);
    out.extend_from_slice(content);
    out
}

/// `[n] EXPLICIT` runt ett redan DER-kodat värde.
fn ctx(n: u8, der: &[u8]) -> Vec<u8> {
    tlv(0xA0 + n, der)
}

fn der<T: serde::Serialize>(value: &T) -> Result<Vec<u8>> {
    picky_asn1_der::to_vec(value).map_err(|e| Error::new(ErrorKind::EncryptFailure, format!("KRB-CRED: {e:?}")))
}

/// KRB-CRED med den vidarebefordrade TGT:n ur `tgs_rep` (TGS-REP för `krbtgt/REALM` med FORWARDED).
/// `tgt_session_key` dekrypterar TGS-REP; den krypterade delen krypteras med tjänstebiljettens
/// sessionsnyckel `service_key` (som MIT, Heimdal och Windows).
pub(crate) fn krb_cred(tgs_rep: &TgsRep, tgt_session_key: &Secret<Vec<u8>>, cipher: &CipherSuite, service_key: &Secret<Vec<u8>>) -> Result<Vec<u8>> {
    let rep = &tgs_rep.0;
    let rep_cipher = CipherSuite::try_from(rep.enc_part.0.etype.0.0.as_slice())?;
    let plain = rep_cipher
        .cipher()
        .decrypt(tgt_session_key.as_ref(), picky_krb::constants::key_usages::TGS_REP_ENC_SESSION_KEY, &rep.enc_part.0.cipher.0.0)
        .map_err(|e| Error::new(ErrorKind::DecryptFailure, format!("{e:?}")))?;
    let part: EncTgsRepPart = picky_asn1_der::from_bytes(&plain)?;
    let p = &part.0;

    // KrbCredInfo ::= SEQUENCE { key[0], prealm[1], pname[2], flags[3], authtime[4], starttime[5],
    //                            endtime[6], renew-till[7], srealm[8], sname[9] }
    let mut info = Vec::new();
    info.extend(ctx(0, &der(&p.key.0)?));
    info.extend(ctx(1, &der(&rep.crealm.0)?));
    info.extend(ctx(2, &der(&rep.cname.0)?));
    info.extend(ctx(3, &der(&p.flags.0)?));
    info.extend(ctx(4, &der(&p.auth_time.0)?));
    if let Some(t) = p.start_time.0.as_ref() {
        info.extend(ctx(5, &der(&t.0)?));
    }
    info.extend(ctx(6, &der(&p.end_time.0)?));
    if let Some(t) = p.renew_till.0.as_ref() {
        info.extend(ctx(7, &der(&t.0)?));
    }
    info.extend(ctx(8, &der(&p.srealm.0)?));
    info.extend(ctx(9, &der(&p.sname.0)?));
    let info = tlv(0x30, &info);

    // EncKrbCredPart ::= [APPLICATION 29] SEQUENCE { ticket-info[0] SEQUENCE OF KrbCredInfo }
    let enc_part = tlv(0x7D, &tlv(0x30, &ctx(0, &tlv(0x30, &info))));
    let encrypted = cipher
        .cipher()
        .encrypt(service_key.as_ref(), KRB_CRED_ENC_PART, &enc_part)
        .map_err(|e| Error::new(ErrorKind::EncryptFailure, format!("{e:?}")))?;
    let etype = usize::from(cipher.clone());

    // EncryptedData ::= SEQUENCE { etype[0] Int32, cipher[2] OCTET STRING }
    let mut ed = ctx(0, &tlv(0x02, &[etype as u8]));
    ed.extend(ctx(2, &tlv(0x04, &encrypted)));
    let ed = tlv(0x30, &ed);

    // KRB-CRED ::= [APPLICATION 22] SEQUENCE { pvno[0] 5, msg-type[1] 22, tickets[2], enc-part[3] }
    let mut cred = ctx(0, &tlv(0x02, &[5]));
    cred.extend(ctx(1, &tlv(0x02, &[22])));
    cred.extend(ctx(2, &tlv(0x30, &der(&rep.ticket.0)?)));
    cred.extend(ctx(3, &ed));
    Ok(tlv(0x76, &tlv(0x30, &cred)))
}
