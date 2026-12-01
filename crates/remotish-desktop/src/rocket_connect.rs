//! Anslutningsfält ur Rockets dataformat som tillämpas när en anslutning startas:
//!
//! * PuTTY-session (`SSH_Connection`/`Telnet_Connection.PuTTYSession`): standardvärden ur registret,
//!   anslutningens egna värden går före (`-load` följt av anslutningens argument).
//! * OpenSSH: `AdditionalArguments` (flaggor och kommando efter målet) och `DefaultUsername`.
//! * Nyckelfiler (`KeyFileId`, `KeyFileProperties`) för OpenSSH och SFTP: den privata nyckeln skrivs
//!   till en fil i användarens datakatalog (`rocket-keys`),
//!   lösenfrasen hålls i minnet.
//! * `CredAssignment.SSO` för RDP: den inloggade Windows-användaren och dess domän, före den
//!   kopplade inloggningsuppgiften.

use crate::controller::{Controller, data_dir};
use remotish_core::{ConnectionSettings, Protocol};
use std::path::PathBuf;

/// Skriver en nyckelfils privata nyckel till användarens datakatalog och returnerar sökvägen.
pub fn write_key_file(dir: &std::path::Path, key_id: uuid::Uuid, private_key: &str) -> std::io::Result<PathBuf> {
    let dir = dir.join("rocket-keys");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.key", key_id.simple()));
    let mut text = private_key.replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Fälten som inte behöver miljön: PuTTY-session och OpenSSH-argument. Returnerar statusrader.
pub fn apply_protocol_fields(s: &mut ConnectionSettings, load_session: impl Fn(&str) -> Option<remotish_session::putty::PuttySession>) -> Vec<String> {
    let mut notes = Vec::new();
    match s.protocol {
        Protocol::Ssh | Protocol::Ssh1 | Protocol::Telnet | Protocol::TelnetTls => {
            if let Some(name) = s.ssh.putty_session.clone().filter(|n| !n.trim().is_empty()) {
                match load_session(&name) {
                    Some(p) => remotish_session::putty::apply(s, &p),
                    // Standardvärdet är "Default Settings", som ofta saknas i registret: inget att lägga till.
                    None if name == "Default Settings" => {}
                    None => notes.push(format!("PuTTY-sessionen ”{name}” finns inte i registret")),
                }
            }
        }
        Protocol::OpenSsh => {
            if let Some(args) = s.ssh.additional_args.clone().filter(|a| !a.trim().is_empty()) {
                let ignored = remotish_core::rocket_native::apply_openssh_arguments(s, &args);
                if !ignored.is_empty() {
                    notes.push(format!("OpenSSH-argument som inte används: {}", ignored.join(" ")));
                }
            }
        }
        _ => {}
    }
    notes
}

impl Controller {
    /// Tillämpar anslutningsfälten före anslutningen. `password` kan få nyckelns lösenfras.
    pub fn apply_rocket_connect(&mut self, s: &mut ConnectionSettings, password: &mut Option<String>) {
        for note in apply_protocol_fields(s, remotish_session::putty::load) {
            self.set_status(note);
        }
        let user = self.user_id();
        if s.protocol == Protocol::OpenSsh && s.username.as_deref().is_none_or(str::is_empty) {
            s.username = s.ssh.default_username.clone();
        }
        if let Some((key_id, kf)) = self.snapshot.key_file_for(s, user) {
            if s.identity_file.as_deref().is_none_or(str::is_empty) {
                s.identity_file = match &kf.private_key {
                    Some(text) => match write_key_file(&data_dir(), key_id, text) {
                        Ok(p) => Some(p.to_string_lossy().into_owned()),
                        Err(e) => {
                            self.set_status(format!("Kunde inte skriva nyckelfilen: {e}"));
                            None
                        }
                    },
                    None => kf.filename.clone().filter(|f| std::path::Path::new(f).is_file()),
                };
            }
            if s.username.as_deref().is_none_or(str::is_empty) {
                s.username = kf.username.clone();
            }
            if let (Some(path), Some(phrase)) = (&s.identity_file, kf.passphrase) {
                self.key_passphrases.insert(path.clone(), phrase);
            }
        }
        if s.sso && matches!(s.protocol, Protocol::Rdp | Protocol::FreeRdp) {
            // Windows-inloggning: användarnamn och domän för den inloggade, inget sparat lösenord.
            s.username = std::env::var("USERNAME").ok().filter(|u| !u.is_empty());
            s.domain = std::env::var("USERDOMAIN").ok().filter(|d| !d.is_empty());
            *password = None;
        }
    }

    /// Lösenfrasen för en nyckelfil som Remotish skrivit ur miljön (se [`Controller::apply_rocket_connect`]).
    pub fn passphrase_for(&self, s: &ConnectionSettings) -> Option<String> {
        s.identity_file.as_ref().and_then(|p| self.key_passphrases.get(p).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_session::putty::PuttySession;

    #[test]
    fn putty_session_and_openssh_arguments() {
        let mut s = ConnectionSettings { protocol: Protocol::Ssh, host: "h".into(), ..Default::default() };
        s.ssh.putty_session = Some("jobb".into());
        let sess = PuttySession { username: Some("putty".into()), compression: true, ..Default::default() };
        assert!(apply_protocol_fields(&mut s, |n| (n == "jobb").then(|| sess.clone())).is_empty());
        assert_eq!((s.username.as_deref(), s.ssh.compression), (Some("putty"), true));
        s.ssh.putty_session = Some("saknas".into());
        assert_eq!(apply_protocol_fields(&mut s, |_| None).len(), 1);
        s.ssh.putty_session = Some("Default Settings".into());
        assert!(apply_protocol_fields(&mut s, |_| None).is_empty());

        let mut o = ConnectionSettings { protocol: Protocol::OpenSsh, ..Default::default() };
        o.ssh.additional_args = Some("-C -X hostname".into());
        let notes = apply_protocol_fields(&mut o, |_| None);
        assert_eq!((o.ssh.compression, o.ssh.remote_command.as_deref()), (true, Some("hostname")));
        assert!(notes[0].contains("-X"));
    }

    #[test]
    fn key_file_is_written_to_the_data_dir() {
        let dir = std::env::temp_dir().join(format!("remotish-keys-{}", uuid::Uuid::new_v4().simple()));
        let id = uuid::Uuid::new_v4();
        let p = write_key_file(&dir, id, "-----BEGIN OPENSSH PRIVATE KEY-----\r\nabc\r\n-----END OPENSSH PRIVATE KEY-----").unwrap();
        assert!(p.starts_with(dir.join("rocket-keys")));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n");
        let _ = std::fs::remove_dir_all(dir);
    }
}
