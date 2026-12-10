//! FTP och FTPS för filöverföringen: samma operationer som [`crate::sftp::SftpClient`] (lista,
//! ladda upp/ned med förlopp, skapa mapp, byta namn, ta bort).
//!
//! * FTP: okrypterat.
//! * FTPS explicit: `AUTH TLS` på den vanliga porten (21), sedan `PBSZ 0`/`PROT P` så att även
//!   dataanslutningarna krypteras.
//! * FTPS implicit: TLS direkt från början (port 990).
//!
//! TLS sköts av Windows (SChannel), så serverns certifikat kontrolleras mot Windows
//! certifikatlager; ett självsignerat certifikat kan godtas med `accept_invalid_certs`.
//! Passivt läge används, med en spärr mot servrar som anger en intern adress för dataanslutningen
//! (adressen i svaret ersätts med serverns).
//!
//! Biblioteket är synkront: anropen körs i tokios blockerande trådar, ett i taget per anslutning
//! (FTP har bara en styrkanal).

use crate::sftp::RemoteEntry;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use suppaftp::list::{File as ListFile, ListParser};
use suppaftp::native_tls::TlsConnector;
use suppaftp::types::FileType;
use suppaftp::{NativeTlsConnector, NativeTlsFtpStream};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FtpSecurity {
    /// Okrypterat FTP.
    None,
    /// FTPS med `AUTH TLS` (explicit).
    Explicit,
    /// FTPS med TLS från början (implicit, port 990).
    Implicit,
}

impl FtpSecurity {
    pub fn default_port(self) -> u16 {
        if self == FtpSecurity::Implicit { 990 } else { 21 }
    }
}

#[derive(Debug, Clone)]
pub struct FtpParams {
    pub host: String,
    pub port: Option<u16>,
    /// Tomt: anonym inloggning.
    pub username: String,
    pub password: String,
    pub security: FtpSecurity,
    /// Godta ett certifikat som Windows inte litar på (t.ex. självsignerat).
    pub accept_invalid_certs: bool,
}

pub struct FtpClient {
    stream: Arc<Mutex<NativeTlsFtpStream>>,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("FTP: {e}")
}

const TIMEOUT: Duration = Duration::from_secs(30);

fn connect_blocking(p: &FtpParams) -> Result<NativeTlsFtpStream, String> {
    let port = p.port.unwrap_or_else(|| p.security.default_port());
    let host = p.host.trim().trim_start_matches('[').trim_end_matches(']').to_string();
    let addr = (host.as_str(), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.next().ok_or_else(|| format!("{host}: adressen hittades inte"))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(15)).map_err(|e| format!("{host}:{port}: {e}"))?;
    tcp.set_read_timeout(Some(TIMEOUT)).ok();
    tcp.set_write_timeout(Some(TIMEOUT)).ok();
    let tls = || -> Result<NativeTlsConnector, String> {
        let c = TlsConnector::builder().danger_accept_invalid_certs(p.accept_invalid_certs).danger_accept_invalid_hostnames(p.accept_invalid_certs).build().map_err(err)?;
        Ok(NativeTlsConnector::from(c))
    };
    let mut ftp = match p.security {
        FtpSecurity::None => NativeTlsFtpStream::connect_with_stream(tcp).map_err(err)?,
        FtpSecurity::Explicit => NativeTlsFtpStream::connect_with_stream(tcp).map_err(err)?.into_secure(tls()?, &host).map_err(tls_err)?,
        FtpSecurity::Implicit => NativeTlsFtpStream::connect_secure_implicit_with_stream(tcp, tls()?, &host).map_err(tls_err)?,
    };
    ftp.set_passive_nat_workaround(true);
    let (user, pass) = if p.username.trim().is_empty() { ("anonymous", "anonymous@") } else { (p.username.trim(), p.password.as_str()) };
    ftp.login(user, pass).map_err(|e| format!("Inloggningen misslyckades: {e}"))?;
    ftp.transfer_type(FileType::Binary).map_err(err)?;
    Ok(ftp)
}

fn tls_err(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    if s.contains("certificate") || s.contains("certifikat") || s.contains("0x800B") || s.contains("trust") {
        format!("FTPS: serverns certifikat godtogs inte ({s}). Välj \"Godta serverns certifikat\" om servern har ett självsignerat certifikat.")
    } else {
        format!("FTPS: {s}")
    }
}

/// Raderna från `MLSD` eller `LIST` som poster (utan `.` och `..`), mappar först.
fn parse_listing(lines: &[String], mlsd: bool) -> Vec<RemoteEntry> {
    let mut out: Vec<RemoteEntry> = lines
        .iter()
        .filter_map(|l| if mlsd { ListParser::parse_mlsd(l).ok() } else { ListFile::try_from(l.as_str()).ok() })
        .filter(|f| f.name() != "." && f.name() != "..")
        .map(|f| RemoteEntry {
            name: f.name().to_string(),
            is_dir: f.is_directory(),
            size: if f.is_directory() { 0 } else { f.size() as u64 },
            modified: f.modified().duration_since(UNIX_EPOCH).ok().and_then(|d| u32::try_from(d.as_secs()).ok()).filter(|s| *s > 0),
        })
        .collect();
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

impl FtpClient {
    pub async fn connect(params: FtpParams) -> Result<Self, String> {
        let ftp = tokio::task::spawn_blocking(move || connect_blocking(&params)).await.map_err(err)??;
        Ok(Self { stream: Arc::new(Mutex::new(ftp)) })
    }

    /// Kör ett anrop mot servern i en blockerande tråd (ett i taget).
    async fn run<T: Send + 'static>(&self, f: impl FnOnce(&mut NativeTlsFtpStream) -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let s = self.stream.clone();
        tokio::task::spawn_blocking(move || {
            let mut g = s.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut g)
        })
        .await
        .map_err(err)?
    }

    /// Startkatalogen (`PWD`).
    pub async fn home(&self) -> Result<String, String> {
        self.run(|f| f.pwd().map_err(err)).await
    }

    /// Mappar först, sedan filer. `MLSD` när servern klarar det, annars `LIST`.
    pub async fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>, String> {
        let dir = dir.to_string();
        self.run(move |f| match f.mlsd(Some(&dir)) {
            Ok(lines) => Ok(parse_listing(&lines, true)),
            Err(_) => f.list(Some(&dir)).map(|l| parse_listing(&l, false)).map_err(err),
        })
        .await
    }

    pub async fn mkdir(&self, path: &str) -> Result<(), String> {
        let p = path.to_string();
        self.run(move |f| f.mkdir(&p).map_err(err)).await
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let (a, b) = (from.to_string(), to.to_string());
        self.run(move |f| f.rename(&a, &b).map_err(err)).await
    }

    /// Tar bort en fil eller en tom mapp.
    pub async fn remove(&self, path: &str, is_dir: bool) -> Result<(), String> {
        let p = path.to_string();
        self.run(move |f| if is_dir { f.rmdir(&p) } else { f.rm(&p) }.map_err(err)).await
    }

    /// Laddar upp en lokal fil och rapporterar förlopp (överfört, totalt).
    pub async fn upload_with_progress(&self, local: &Path, remote: &str, mut progress: impl FnMut(u64, Option<u64>) + Send + 'static) -> Result<u64, String> {
        let (local, remote): (PathBuf, String) = (local.to_path_buf(), remote.to_string());
        self.run(move |f| {
            let mut src = std::fs::File::open(&local).map_err(|e| format!("{}: {e}", local.display()))?;
            let size = src.metadata().ok().map(|m| m.len());
            let mut dst = f.put_with_stream(&remote).map_err(err)?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut total = 0u64;
            progress(0, size);
            loop {
                let n = src.read(&mut buf).map_err(err)?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n]).map_err(err)?;
                total += n as u64;
                progress(total, size);
            }
            dst.finish().map_err(err)?;
            Ok(total)
        })
        .await
    }

    /// Laddar ned en fjärrfil och rapporterar förlopp (överfört, totalt).
    pub async fn download_with_progress(&self, remote: &str, local: &Path, mut progress: impl FnMut(u64, Option<u64>) + Send + 'static) -> Result<u64, String> {
        let (local, remote): (PathBuf, String) = (local.to_path_buf(), remote.to_string());
        self.run(move |f| {
            let size = f.size(&remote).ok().map(|n| n as u64);
            let mut src = f.retr_as_stream(&remote).map_err(err)?;
            let mut dst = std::fs::File::create(&local).map_err(|e| format!("{}: {e}", local.display()))?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut total = 0u64;
            progress(0, size);
            loop {
                let n = src.read(&mut buf).map_err(err)?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n]).map_err(err)?;
                total += n as u64;
                progress(total, size);
            }
            src.finish().map_err(err)?;
            dst.flush().map_err(err)?;
            Ok(total)
        })
        .await
    }

    pub async fn close(&self) {
        let _ = self.run(|f| f.quit().map_err(err)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_from_mlsd_and_list() {
        let mlsd = vec![
            "type=cdir;modify=20240101120000; .".to_string(),
            "type=file;size=12;modify=20240102030405; b.txt".to_string(),
            "type=dir;modify=20240101120000; Arkiv".to_string(),
        ];
        let e = parse_listing(&mlsd, true);
        assert_eq!(e.iter().map(|x| (x.name.as_str(), x.is_dir, x.size)).collect::<Vec<_>>(), vec![("Arkiv", true, 0), ("b.txt", false, 12)]);
        assert!(e[1].modified.is_some());
        let list = vec!["drwxr-xr-x 2 u g 4096 Jan 01 12:00 logs".to_string(), "-rw-r--r-- 1 u g 42 Jan 01 12:00 a b.conf".to_string()];
        let e = parse_listing(&list, false);
        assert_eq!(e.iter().map(|x| (x.name.as_str(), x.is_dir, x.size)).collect::<Vec<_>>(), vec![("logs", true, 0), ("a b.conf", false, 42)]);
        let dos = vec!["01-02-24  03:04PM       <DIR>          Uppladdat".to_string(), "01-02-24  03:04PM                 7 x.bin".to_string()];
        assert_eq!(parse_listing(&dos, false).len(), 2);
    }
}
