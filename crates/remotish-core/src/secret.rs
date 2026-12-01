//! Skydd av lösenord med Windows DPAPI (`CryptProtectData`), knutet till den inloggade användaren.
//! Samma mekanism som Windows egna RDP-klient använder för lokalt sparade lösenord.

use crate::{Error, Result};

const ENTROPY: &[u8] = b"Remotish|Credential|v1";
/// Egen entropi för lokala cachefiler (offlinekopior), så att en cachefil inte kan tolkas som ett lösenord.
const CACHE_ENTROPY: &[u8] = b"Remotish|OfflineCache|v1";

pub fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>> {
    let val = |c: u8| -> Result<u32> {
        Ok(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(Error::Invalid("ogiltig base64".into())),
        } as u32)
    };
    let bytes: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err(Error::Invalid("ogiltig base64-längd".into()));
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        let mut n = 0u32;
        for &c in &chunk[..4 - pad] {
            n = (n << 6) | val(c)?;
        }
        n <<= 6 * pad as u32;
        let decoded = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&decoded[..3 - pad]);
    }
    Ok(out)
}

#[cfg(windows)]
mod dpapi {
    use super::*;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: Windows allokerade `pbData` med `cbData` byte; vi kopierar och frigör.
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData as _);
            v
        }
    }

    pub fn protect(plain: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
        let input = blob(plain);
        let entropy = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: alla pekare är giltiga under anropet.
        let ok = unsafe {
            CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(Error::Source(format!("CryptProtectData misslyckades: {}", std::io::Error::last_os_error())));
        }
        Ok(take(out))
    }

    pub fn unprotect(cipher: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
        let input = blob(cipher);
        let entropy = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: alla pekare är giltiga under anropet.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(Error::Source(format!("CryptUnprotectData misslyckades: {}", std::io::Error::last_os_error())));
        }
        Ok(take(out))
    }
}

/// Skyddar ett lösenord och returnerar base64-text som kan lagras.
pub fn protect_password(password: &str) -> Result<String> {
    #[cfg(windows)]
    {
        Ok(b64_encode(&dpapi::protect(password.as_bytes(), ENTROPY)?))
    }
    #[cfg(not(windows))]
    {
        let _ = password;
        Err(Error::Source("lösenordsskydd kräver Windows".into()))
    }
}

/// Återställer ett lösenord som skyddats av [`protect_password`] för samma Windows-användare.
pub fn unprotect_password(protected: &str) -> Result<String> {
    #[cfg(windows)]
    {
        let plain = dpapi::unprotect(&b64_decode(protected)?, ENTROPY)?;
        String::from_utf8(plain).map_err(|_| Error::Invalid("lösenordet är inte UTF-8".into()))
    }
    #[cfg(not(windows))]
    {
        let _ = protected;
        Err(Error::Source("lösenordsskydd kräver Windows".into()))
    }
}

/// Skyddar godtyckliga data (t.ex. en offlinekopia av en miljö) med DPAPI för den inloggade
/// Windows-användaren. Bara samma användare på samma dator kan läsa dem igen.
pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        dpapi::protect(plain, CACHE_ENTROPY)
    }
    #[cfg(not(windows))]
    {
        let _ = plain;
        Err(Error::Source("skydd av lokala data kräver Windows".into()))
    }
}

/// Återställer data som skyddats av [`protect_bytes`].
pub fn unprotect_bytes(cipher: &[u8]) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        dpapi::unprotect(cipher, CACHE_ENTROPY)
    }
    #[cfg(not(windows))]
    {
        let _ = cipher;
        Err(Error::Source("skydd av lokala data kräver Windows".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for len in 0..20 {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(b64_decode(&b64_encode(&data)).unwrap(), data);
        }
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_encode(b"Ma"), "TWE=");
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_roundtrip_and_tamper() {
        let p = protect_password("Hemligt åäö 123").unwrap();
        assert!(!p.contains("Hemligt"));
        assert_eq!(unprotect_password(&p).unwrap(), "Hemligt åäö 123");
        let mut raw = b64_decode(&p).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        assert!(unprotect_password(&b64_encode(&raw)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_bytes_use_separate_entropy() {
        let data = b"{\"items\":[]} \x00\x01\xff".to_vec();
        let c = protect_bytes(&data).unwrap();
        assert_eq!(unprotect_bytes(&c).unwrap(), data);
        assert!(unprotect_password(&b64_encode(&c)).is_err(), "cachedata kan inte läsas som lösenord");
        let p = protect_password("x").unwrap();
        assert!(unprotect_bytes(&b64_decode(&p).unwrap()).is_err(), "lösenord kan inte läsas som cachedata");
    }
}
