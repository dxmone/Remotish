//! TOFU-hantering av servercertifikat, i stil med SSH:s known_hosts.
//!
//! Filformat: en rad per server, `värd:port sha256-hex-av-certifikatets-DER`.
//! Tomma rader och rader som börjar med `#` ignoreras.

use std::fs;
use std::io::Write as _;
use std::path::Path;

/// Resultat av en lyckad kontroll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// Certifikatet fanns redan och matchade.
    Known,
    /// Servern var okänd; certifikatet har sparats.
    Added,
}

/// SHA-256 av certifikatets DER, som gemen hex.
pub fn fingerprint(cert_der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, cert_der);
    let mut out = String::with_capacity(64);
    for b in digest.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Nyckeln för en server i filen.
pub fn host_key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.trim().to_ascii_lowercase())
}

/// Letar upp sparat fingeravtryck för `key` i filinnehållet.
fn lookup<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    content.lines().find_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let mut parts = line.split_whitespace();
        let k = parts.next()?;
        let fp = parts.next()?;
        if k.eq_ignore_ascii_case(key) { Some(fp) } else { None }
    })
}

/// Kontrollerar certifikatets fingeravtryck mot filen och lägger till okända servrar.
pub fn check_and_store(path: &Path, host: &str, port: u16, fp: &str) -> Result<Check, String> {
    let key = host_key(host, port);
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Kunde inte läsa certifikatfilen {}: {e}", path.display())),
    };

    if let Some(saved) = lookup(&content, &key) {
        if saved.eq_ignore_ascii_case(fp) {
            return Ok(Check::Known);
        }
        return Err(format!(
            "VARNING: Servercertifikatet för {key} har ändrats! Sparat fingeravtryck i {} är {saved}, \
             men servern visade {fp}. Detta kan vara en mellanhandsattack. Om certifikatet har bytts \
             avsiktligt, ta bort raden för {key} i {} och anslut igen.",
            path.display(),
            path.display()
        ));
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Kunde inte skapa katalogen för certifikatfilen {}: {e}", path.display()))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("Kunde inte öppna certifikatfilen {}: {e}", path.display()))?;
    let mut line = String::new();
    if !content.is_empty() && !content.ends_with('\n') {
        line.push('\n');
    }
    line.push_str(&format!("{key} {fp}\n"));
    file.write_all(line.as_bytes())
        .map_err(|e| format!("Kunde inte skriva certifikatfilen {}: {e}", path.display()))?;
    Ok(Check::Added)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("remotish-rdp-kh-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("sub").join("rdp_known_hosts")
    }

    #[test]
    fn fingerprint_is_sha256_hex() {
        assert_eq!(
            fingerprint(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn tofu_flow() {
        let path = temp_file("flow");
        let fp1 = fingerprint(b"cert1");
        let fp2 = fingerprint(b"cert2");

        assert_eq!(check_and_store(&path, "Server", 3389, &fp1), Ok(Check::Added));
        assert_eq!(check_and_store(&path, "server", 3389, &fp1), Ok(Check::Known));
        // Annan port är en annan nyckel.
        assert_eq!(check_and_store(&path, "server", 3390, &fp2), Ok(Check::Added));

        let err = check_and_store(&path, "server", 3389, &fp2).expect_err("ska vägras");
        assert!(err.contains("har ändrats"));
        assert!(err.contains(&path.display().to_string()));

        let content = fs::read_to_string(&path).expect("läs");
        assert_eq!(content, format!("server:3389 {fp1}\nserver:3390 {fp2}\n"));
        let _ = fs::remove_dir_all(path.parent().and_then(Path::parent).expect("katalog"));
    }

    #[test]
    fn comments_and_missing_newline() {
        let path = temp_file("comments");
        fs::create_dir_all(path.parent().expect("katalog")).expect("mkdir");
        fs::write(&path, "# kommentar\n\nother:1 abc").expect("skriv");
        assert_eq!(check_and_store(&path, "other", 1, "ABC"), Ok(Check::Known));
        assert_eq!(check_and_store(&path, "new", 2, "def"), Ok(Check::Added));
        let content = fs::read_to_string(&path).expect("läs");
        assert_eq!(content, "# kommentar\n\nother:1 abc\nnew:2 def\n");
        let _ = fs::remove_dir_all(path.parent().and_then(Path::parent).expect("katalog"));
    }
}
