//! Kända värdnycklar. Med en dialog (se `SessionHooks::prompter`) frågar sessionen om en
//! ny värdnyckel ("Accept once" / "Accept & save" / avbryt) och varnar för ändrade nycklar; utan
//! dialog gäller "acceptera nya" (som OpenSSH `StrictHostKeyChecking=accept-new`): en okänd värd
//! sparas första gången, en ändrad nyckel för en känd värd avvisas.
//!
//! Format, en rad per värd: `värd:port nyckeltyp base64`. Telnet/TLS-certifikat som användaren
//! sparat ligger i samma fil som `värd:port x509-sha256 fingeravtryck`.

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheck {
    /// Nyckeln matchar den sparade.
    Known,
    /// Värden var okänd; nyckeln har sparats.
    Added,
    /// Värden har en annan sparad nyckel. Möjlig mellanhandsattack.
    Mismatch { expected: String },
}

/// Resultatet av en uppslagning utan att något sparas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Known,
    Unknown,
    Mismatch { expected: String },
}

/// En rad i filen (värdnyckelhanteraren: värd, port, typ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    /// Nyckeln i base64 (eller certifikatets fingeravtryck för `x509-sha256`).
    pub key: String,
}

impl Entry {
    /// Fingeravtrycket som visas (SHA-256); för certifikat det sparade avtrycket.
    pub fn fingerprint(&self) -> String {
        if self.key_type.starts_with("x509-") {
            return self.key.clone();
        }
        russh::keys::PublicKey::from_openssh(&format!("{} {}", self.key_type, self.key))
            .map(|k| k.fingerprint(russh::keys::HashAlg::Sha256).to_string())
            .unwrap_or_else(|_| "(okänd nyckeltyp)".into())
    }
}

fn host_id(host: &str, port: u16) -> String {
    format!("{}:{port}", host.to_ascii_lowercase())
}

fn normalize(key: &str) -> String {
    key.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
}

fn read(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn write(path: &Path, lines: &[String]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    std::fs::write(path, text)
}

/// Slår upp `key` (OpenSSH-format `typ base64 [kommentar]`) för värden utan att spara något.
pub fn lookup(path: &Path, host: &str, port: u16, key: &str) -> std::io::Result<Lookup> {
    let id = host_id(host, port);
    let key = normalize(key);
    let key_type = key.split(' ').next().unwrap_or_default();
    for line in read(path)?.lines() {
        let Some((h, k)) = line.split_once(' ') else { continue };
        // Ett sparat certifikat och en SSH-nyckel för samma värd:port är olika saker.
        let same_kind = (k.starts_with("x509-") && key_type.starts_with("x509-")) || (!k.starts_with("x509-") && !key_type.starts_with("x509-"));
        if h == id && same_kind {
            return Ok(if k.trim() == key { Lookup::Known } else { Lookup::Mismatch { expected: k.trim().to_string() } });
        }
    }
    Ok(Lookup::Unknown)
}

/// Sparar nyckeln för värden och ersätter en tidigare nyckel av samma slag ("Accept & save").
pub fn save(path: &Path, host: &str, port: u16, key: &str) -> std::io::Result<()> {
    let id = host_id(host, port);
    let key = normalize(key);
    let x509 = key.starts_with("x509-");
    let mut lines: Vec<String> = read(path)?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| !matches!(l.split_once(' '), Some((h, k)) if h == id && k.starts_with("x509-") == x509))
        .map(str::to_string)
        .collect();
    lines.push(format!("{id} {key}"));
    write(path, &lines)
}

/// Alla sparade nycklar (värdnyckelhanteraren).
pub fn list(path: &Path) -> std::io::Result<Vec<Entry>> {
    Ok(read(path)?
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let (id, key_type, key) = (parts.next()?, parts.next()?, parts.next()?);
            let (host, port) = id.rsplit_once(':')?;
            Some(Entry { host: host.to_string(), port: port.parse().ok()?, key_type: key_type.to_string(), key: key.to_string() })
        })
        .collect())
}

/// Tar bort nyckeln av typen `key_type` för värden (knappen "Ta bort"). Returnerar om något togs bort.
pub fn remove(path: &Path, host: &str, port: u16, key_type: &str) -> std::io::Result<bool> {
    let id = host_id(host, port);
    let before: Vec<String> = read(path)?.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
    let after: Vec<String> = before
        .iter()
        .filter(|l| {
            let mut p = l.split_whitespace();
            !(p.next() == Some(id.as_str()) && p.next() == Some(key_type))
        })
        .cloned()
        .collect();
    if after.len() == before.len() {
        return Ok(false);
    }
    write(path, &after)?;
    Ok(true)
}

/// Kontrollerar `key` (OpenSSH-format `typ base64 [kommentar]`) och sparar den om värden är ny.
pub fn check_and_learn(path: &Path, host: &str, port: u16, key: &str) -> std::io::Result<HostKeyCheck> {
    Ok(match lookup(path, host, port, key)? {
        Lookup::Known => HostKeyCheck::Known,
        Lookup::Mismatch { expected } => HostKeyCheck::Mismatch { expected },
        Lookup::Unknown => {
            save(path, host, port, key)?;
            HostKeyCheck::Added
        }
    })
}

// ---------- import och export av värdnycklar ----------

/// En nyckel som nyckelfil ("SSH2 public key", RFC 4716), samma format som SecureCRT:s värdnyckel-
/// databas använder (för import och utbyte).
pub fn export_rfc4716(e: &Entry) -> String {
    let mut out = String::from("---- BEGIN SSH2 PUBLIC KEY ----\n");
    out.push_str(&format!("Comment: \"{}:{} {}\"\n", e.host, e.port, e.key_type));
    for chunk in e.key.as_bytes().chunks(70) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str("---- END SSH2 PUBLIC KEY ----\n");
    out
}

/// Filnamnet i SecureCRT:s värdnyckeldatabas (importformat): `värd[ip]port.pub`.
pub fn securecrt_file_name(e: &Entry) -> String {
    format!("{}[{}]{}.pub", e.host, e.host, e.port)
}

/// Rader i OpenSSH:s `known_hosts`-format (`värd typ nyckel`, `[värd]:port typ nyckel` för andra portar).
pub fn export_openssh(entries: &[Entry]) -> String {
    entries
        .iter()
        .filter(|e| !e.key_type.starts_with("x509-"))
        .map(|e| if e.port == 22 { format!("{} {} {}\n", e.host, e.key_type, e.key) } else { format!("[{}]:{} {} {}\n", e.host, e.port, e.key_type, e.key) })
        .collect()
}

/// Värd och port ur filnamnet `värd[ip]port.pub` (SecureCRT:s värdnyckeldatabas, importformat).
pub fn host_from_file_name(name: &str) -> Option<(String, u16)> {
    let stem = name.rsplit(['/', '\\']).next()?.trim_end_matches(".pub");
    let (host, rest) = stem.split_once('[')?;
    let (_, port) = rest.rsplit_once(']')?;
    Some((host.to_string(), port.parse().ok()?))
}

fn entry_from_base64(host: &str, port: u16, b64: &str) -> Result<Entry, String> {
    let key = russh::keys::parse_public_key_base64(b64.trim()).map_err(|e| format!("Ogiltig nyckel: {e}"))?;
    let text = key.to_openssh().map_err(|e| e.to_string())?;
    let mut p = text.split_whitespace();
    Ok(Entry { host: host.to_ascii_lowercase(), port, key_type: p.next().unwrap_or_default().to_string(), key: p.next().unwrap_or_default().to_string() })
}

/// Resultatet av en import: nycklarna och raderna som hoppades över (hashade värdnamn, okända rader).
#[derive(Debug, Default, PartialEq)]
pub struct Imported {
    pub entries: Vec<Entry>,
    pub skipped: Vec<String>,
}

/// Läser en nyckelfil: RFC 4716-format (värd och port ur filnamnet `värd[ip]port.pub`
/// eller `host`), OpenSSH `known_hosts`-rader eller en ensam OpenSSH-nyckel (`typ base64`, kräver `host`).
pub fn parse_import(text: &str, file_name: &str, host: Option<(String, u16)>) -> Result<Imported, String> {
    let mut out = Imported::default();
    let target = host.or_else(|| host_from_file_name(file_name));
    if text.contains("---- BEGIN SSH2 PUBLIC KEY ----") {
        let (h, port) = target.ok_or("Ange värd och port (filnamnet säger inte vilken värd nyckeln hör till)")?;
        let mut body = String::new();
        let mut inside = false;
        let mut continued = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with("---- BEGIN SSH2 PUBLIC KEY") {
                inside = true;
                body.clear();
            } else if line.starts_with("---- END SSH2 PUBLIC KEY") {
                out.entries.push(entry_from_base64(&h, port, &body)?);
                inside = false;
            } else if inside {
                // Rubrikrader (`Comment: …`) kan fortsätta på nästa rad med `\`.
                if continued || line.contains(':') {
                    continued = line.ends_with('\\');
                } else {
                    body.push_str(line);
                }
            }
        }
        return Ok(out);
    }
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        // En ensam nyckel: `typ base64 [kommentar]`.
        if parts.len() >= 2 && russh::keys::parse_public_key_base64(parts[1]).is_ok() && !parts[0].contains(['.', ':', '[', ',']) && parts[0].contains('-') {
            let (h, port) = target.clone().ok_or("Ange värd och port för nyckeln")?;
            out.entries.push(entry_from_base64(&h, port, parts[1])?);
            continue;
        }
        // known_hosts: `värd[,värd] typ base64`. Hashade värdnamn och @cert-authority/@revoked kan
        // inte bli värdnycklar och hoppas över.
        if parts.len() < 3 || parts[0].starts_with('|') || parts[0].starts_with('@') {
            out.skipped.push(line.to_string());
            continue;
        }
        for h in parts[0].split(',') {
            let (host, port) = match h.strip_prefix('[').and_then(|r| r.split_once("]:")) {
                Some((host, port)) => (host.to_string(), port.parse().map_err(|_| format!("Ogiltig port i {h}"))?),
                None => (h.to_string(), 22),
            };
            match entry_from_base64(&host, port, parts[2]) {
                Ok(e) => out.entries.push(e),
                Err(_) => out.skipped.push(line.to_string()),
            }
        }
    }
    Ok(out)
}

/// Importerar nycklarna (ersätter tidigare nycklar för samma värd och typ). Returnerar antalet.
pub fn import(path: &Path, imported: &Imported) -> std::io::Result<usize> {
    for e in &imported.entries {
        save(path, &e.host, e.port, &format!("{} {}", e.key_type, e.key))?;
    }
    Ok(imported.entries.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

    /// Export i RFC 4716-format och OpenSSH known_hosts, och import tillbaka (även filnamnet
    /// `värd[ip]port.pub`, flera värdar per rad, `[värd]:port`, hashade rader som hoppas över).
    #[test]
    fn import_export_rfc4716_and_openssh() {
        let e = Entry { host: "srv.example".into(), port: 2222, key_type: "ssh-ed25519".into(), key: ED.into() };
        let pubfile = export_rfc4716(&e);
        assert!(pubfile.starts_with("---- BEGIN SSH2 PUBLIC KEY ----\nComment: \"srv.example:2222 ssh-ed25519\"\n"));
        assert_eq!(securecrt_file_name(&e), "srv.example[srv.example]2222.pub");
        let back = parse_import(&pubfile, "C:\\x\\srv.example[10.0.0.5]2222.pub", None).unwrap();
        assert_eq!(back.entries, vec![e.clone()]);
        assert!(parse_import(&pubfile, "nyckel.pub", None).is_err(), "värden måste anges");
        assert_eq!(parse_import(&pubfile, "nyckel.pub", Some(("a".into(), 22))).unwrap().entries[0].host, "a");

        let e22 = Entry { port: 22, host: "b".into(), ..e.clone() };
        let kh = export_openssh(&[e.clone(), e22.clone()]);
        assert_eq!(kh, format!("[srv.example]:2222 ssh-ed25519 {ED}\nb ssh-ed25519 {ED}\n"));
        let text = format!("{kh}c,d ssh-ed25519 {ED} kommentar\n|1|abc=|def= ssh-ed25519 {ED}\n@cert-authority *.x ssh-ed25519 {ED}\n");
        let imp = parse_import(&text, "known_hosts", None).unwrap();
        assert_eq!(imp.entries.iter().map(|e| format!("{}:{}", e.host, e.port)).collect::<Vec<_>>(), vec!["srv.example:2222", "b:22", "c:22", "d:22"]);
        assert_eq!(imp.skipped.len(), 2, "hashat värdnamn och @cert-authority");
        let single = parse_import(&format!("ssh-ed25519 {ED} user@pc\n"), "id.pub", Some(("e".into(), 22))).unwrap();
        assert_eq!(single.entries[0].host, "e");

        let p = std::env::temp_dir().join(format!("remotish-kh-imp-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert_eq!(import(&p, &back).unwrap(), 1);
        assert_eq!(lookup(&p, "srv.example", 2222, &format!("ssh-ed25519 {ED}")).unwrap(), Lookup::Known);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn accept_new_then_detect_change() {
        let p = std::env::temp_dir().join(format!("remotish-kh-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert_eq!(check_and_learn(&p, "Srv", 22, "ssh-ed25519 AAAA1 kommentar").unwrap(), HostKeyCheck::Added);
        assert_eq!(check_and_learn(&p, "srv", 22, "ssh-ed25519 AAAA1").unwrap(), HostKeyCheck::Known);
        assert_eq!(check_and_learn(&p, "srv", 2222, "ssh-ed25519 AAAA2").unwrap(), HostKeyCheck::Added);
        assert!(matches!(check_and_learn(&p, "srv", 22, "ssh-ed25519 AAAA9").unwrap(), HostKeyCheck::Mismatch { .. }));
        std::fs::remove_file(&p).unwrap();
    }

    /// Värdnyckelhanteraren: lista, ersätta ("Accept & save" efter ändrad nyckel) och ta bort.
    /// Ett sparat TLS-certifikat för samma värd:port påverkar inte SSH-nyckeln.
    #[test]
    fn list_replace_and_remove() {
        let p = std::env::temp_dir().join(format!("remotish-kh-mgr-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert_eq!(lookup(&p, "a", 22, "ssh-ed25519 K1").unwrap(), Lookup::Unknown);
        save(&p, "a", 22, "ssh-ed25519 K1").unwrap();
        save(&p, "b", 2222, "ssh-rsa R1").unwrap();
        save(&p, "a", 22, "x509-sha256 ab:cd").unwrap();
        assert_eq!(lookup(&p, "A", 22, "ssh-ed25519 K1").unwrap(), Lookup::Known);
        assert_eq!(lookup(&p, "a", 22, "x509-sha256 ab:cd").unwrap(), Lookup::Known);
        save(&p, "a", 22, "ssh-ed25519 K2").unwrap();
        assert_eq!(lookup(&p, "a", 22, "ssh-ed25519 K2").unwrap(), Lookup::Known);
        let l = list(&p).unwrap();
        assert_eq!(l.len(), 3, "{l:?}");
        assert!(l.contains(&Entry { host: "b".into(), port: 2222, key_type: "ssh-rsa".into(), key: "R1".into() }));
        assert!(remove(&p, "b", 2222, "ssh-rsa").unwrap());
        assert!(!remove(&p, "b", 2222, "ssh-rsa").unwrap());
        assert_eq!(lookup(&p, "b", 2222, "ssh-rsa R1").unwrap(), Lookup::Unknown);
        assert_eq!(list(&p).unwrap().len(), 2);
        std::fs::remove_file(&p).unwrap();
    }
}
