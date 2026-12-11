//! Delad miljö: en databas som Remotish öppnar första gången någon startar programmet på datorn.
//!
//! Installationsprogrammet frågar (valfritt) efter server och databas och sparar dem i
//! `shared-environment.ini` (se installer/hooks.nsh): i `%ProgramData%\Remotish` vid en installation
//! för hela datorn (t.ex. en RDS-värd), annars i användarens datakatalog. Användarens egen fil går
//! före datorns.
//!
//! ```ini
//! [SharedEnvironment]
//! Server=sql01\INST
//! Database=RocketDb
//! TrustServerCertificate=0
//! ```
//!
//! Vid start, när användaren inte har någon senast öppnad miljö, ansluter Remotish med
//! Windows-inloggningen. Servern får svara inom [`CONNECT_TIMEOUT`]; databasen läses sedan in som
//! vanligt, vilket också prövar behörigheten. Lyckas det blir databasen användarens miljö (och
//! senast öppnade miljö), annars fortsätter Remotish tyst med den lokala miljön och statusraden
//! säger varför. Nästa start försöker igen.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::envs::SqlForm;

pub const FILE_NAME: &str = "shared-environment.ini";
/// Längsta tid att vänta på att servern svarar.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedEnvironment {
    pub server: String,
    pub database: String,
    pub trust_cert: bool,
}

impl SharedEnvironment {
    /// Databasen med Windows-inloggning (`server` kan vara `värd`, `värd\instans` eller `värd,port`).
    pub fn form(&self) -> SqlForm {
        let cs = format!(
            "Server={};Database={};Integrated Security=true;TrustServerCertificate={}",
            self.server, self.database, self.trust_cert
        );
        SqlForm::from_connection_string(&cs)
    }

    pub fn name(&self) -> String {
        format!("{} / {}", self.server, self.database)
    }
}

/// Läser filen (INI, avsnittet `[SharedEnvironment]`). `None` utan server eller databas.
pub fn parse(text: &str) -> Option<SharedEnvironment> {
    let mut section = String::new();
    let (mut server, mut database, mut trust) = (String::new(), String::new(), false);
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.trim().to_ascii_lowercase();
            continue;
        }
        if section != "sharedenvironment" {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().trim_matches('"').to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "server" => server = v,
            "database" => database = v,
            "trustservercertificate" => trust = v == "1" || v.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    (!server.is_empty() && !database.is_empty()).then_some(SharedEnvironment { server, database, trust_cert: trust })
}

/// Datorns katalog (`%ProgramData%\Remotish`; `REMOTISH_MACHINE_DIR` i testerna).
pub fn machine_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("REMOTISH_MACHINE_DIR") {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join("Remotish"))
}

/// Den delade miljön: användarens fil först, sedan datorns.
pub fn find(user_dir: &Path) -> Option<SharedEnvironment> {
    [Some(user_dir.to_path_buf()), machine_dir()]
        .into_iter()
        .flatten()
        .find_map(|d| std::fs::read(d.join(FILE_NAME)).ok().and_then(|b| parse(&decode(&b))))
}

/// Har frågan ställts vid en installation? Filen finns (hos användaren eller för datorn), också när
/// den saknar server och databas (frågan besvarades utan databas).
pub fn asked(user_dir: &Path) -> bool {
    [Some(user_dir.to_path_buf()), machine_dir()].into_iter().flatten().any(|d| d.join(FILE_NAME).is_file())
}

/// Filen kan vara UTF-8, UTF-16 (med BOM) eller ANSI (WriteINIStr skapar den i systemets
/// teckentabell; åäö tolkas då som Latin-1/Windows-1252).
fn decode(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xff, 0xfe]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_installer_file() {
        let e = parse("\u{feff}[SharedEnvironment]\r\nServer=sql01\\INST\r\nDatabase=RocketDb\r\nTrustServerCertificate=1\r\n").unwrap();
        assert_eq!(e, SharedEnvironment { server: "sql01\\INST".into(), database: "RocketDb".into(), trust_cert: true });
        let f = e.form();
        assert_eq!((f.server.as_str(), f.instance.as_str(), f.database.as_str(), f.auth, f.trust_cert), ("sql01", "INST", "RocketDb", 0, true));
        let p = parse("[SharedEnvironment]\nServer=sql02,1444\nDatabase=Db\n").unwrap().form();
        assert_eq!((p.server.as_str(), p.port.as_str(), p.trust_cert), ("sql02", "1444", false));
        assert!(parse("[SharedEnvironment]\nServer=sql01\n").is_none(), "databas saknas");
        assert!(parse("[Annat]\nServer=a\nDatabase=b\n").is_none());
    }

    #[test]
    fn the_users_file_wins_over_the_machines() {
        let root = std::env::temp_dir().join(format!("remotish-shared-{}", uuid::Uuid::new_v4()));
        let user = root.join("user");
        std::fs::create_dir_all(&user).unwrap();
        // Datorns katalog via REMOTISH_MACHINE_DIR påverkar andra tester; här prövas bara användarens.
        std::fs::write(user.join(FILE_NAME), "[SharedEnvironment]\nServer=u\nDatabase=d\n").unwrap();
        assert_eq!(find(&user).unwrap().server, "u");
        assert!(asked(&user));
        // Frågan besvarad utan databas: ingen delad miljö, men frågan räknas som ställd.
        std::fs::write(user.join(FILE_NAME), "[SharedEnvironment]
Server=
Database=
").unwrap();
        assert_ne!(find(&user).map(|e| e.server), Some("u".to_string()));
        assert!(asked(&user));
        let _ = std::fs::remove_dir_all(&root);
    }
}
