//! SFTP (protokollet SFTP och SFTP-fliken): bläddra, ladda upp, ladda ned,
//! skapa mapp, byta namn och ta bort. Använder samma SSH-anslutning som terminalsessioner,
//! inklusive hopp-värdar och kontroll av värdnyckel.

use crate::ConnectParams;
use crate::ssh::{Connection, establish};
use russh_sftp::client::SftpSession;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Sekunder sedan 1970.
    pub modified: Option<u32>,
}

pub struct SftpClient {
    sftp: SftpSession,
    _conn: Connection,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("SFTP: {e}")
}

/// Sätter ihop en fjärrsökväg med `/`.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// Föräldermappen till en fjärrsökväg.
pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((p, _)) => p.to_string(),
    }
}

impl SftpClient {
    pub async fn connect(params: &ConnectParams) -> Result<Self, String> {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = establish(params, &params.hooks, &tx, 0).await?;
        let channel = conn.handle.channel_open_session().await.map_err(err)?;
        channel.request_subsystem(true, "sftp").await.map_err(err)?;
        let sftp = SftpSession::new(channel.into_stream()).await.map_err(err)?;
        Ok(Self { sftp, _conn: conn })
    }

    /// Hemkatalogen (startplats).
    pub async fn home(&self) -> Result<String, String> {
        self.sftp.canonicalize(".").await.map(|p| p.to_string()).map_err(err)
    }

    /// Mappar först, sedan filer, var för sig i bokstavsordning. `.` och `..` utelämnas.
    pub async fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>, String> {
        let mut out: Vec<RemoteEntry> = self
            .sftp
            .read_dir(dir)
            .await
            .map_err(err)?
            .filter(|e| e.file_name() != "." && e.file_name() != "..")
            .map(|e| {
                let m = e.metadata();
                RemoteEntry { name: e.file_name(), is_dir: m.is_dir(), size: m.size.unwrap_or(0), modified: m.mtime }
            })
            .collect();
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(out)
    }

    /// Laddar upp en lokal fil. Returnerar antal byte.
    pub async fn upload(&self, local: &Path, remote: &str) -> Result<u64, String> {
        self.upload_with_progress(local, remote, |_, _| {}).await
    }

    /// Som [`upload`](Self::upload) men rapporterar förlopp (överfört, totalt) efter varje block.
    pub async fn upload_with_progress(&self, local: &Path, remote: &str, mut progress: impl FnMut(u64, Option<u64>) + Send) -> Result<u64, String> {
        let mut src = tokio::fs::File::open(local).await.map_err(|e| format!("{}: {e}", local.display()))?;
        let size = src.metadata().await.ok().map(|m| m.len());
        let mut dst = self.sftp.create(remote).await.map_err(err)?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        progress(0, size);
        loop {
            let n = src.read(&mut buf).await.map_err(err)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).await.map_err(err)?;
            total += n as u64;
            progress(total, size);
        }
        dst.flush().await.map_err(err)?;
        dst.shutdown().await.map_err(err)?;
        Ok(total)
    }

    /// Laddar ned en fjärrfil. Returnerar antal byte.
    pub async fn download(&self, remote: &str, local: &Path) -> Result<u64, String> {
        self.download_with_progress(remote, local, |_, _| {}).await
    }

    /// Som [`download`](Self::download) men rapporterar förlopp (överfört, totalt) efter varje block.
    pub async fn download_with_progress(&self, remote: &str, local: &Path, mut progress: impl FnMut(u64, Option<u64>) + Send) -> Result<u64, String> {
        let size = self.sftp.metadata(remote).await.ok().and_then(|m| m.size);
        let mut src = self.sftp.open(remote).await.map_err(err)?;
        let mut dst = tokio::fs::File::create(local).await.map_err(|e| format!("{}: {e}", local.display()))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        progress(0, size);
        loop {
            let n = src.read(&mut buf).await.map_err(err)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).await.map_err(err)?;
            total += n as u64;
            progress(total, size);
        }
        dst.flush().await.map_err(err)?;
        Ok(total)
    }

    pub async fn mkdir(&self, path: &str) -> Result<(), String> {
        self.sftp.create_dir(path).await.map_err(err)
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        self.sftp.rename(from, to).await.map_err(err)
    }

    /// Tar bort en fil eller en tom mapp.
    pub async fn remove(&self, path: &str, is_dir: bool) -> Result<(), String> {
        if is_dir { self.sftp.remove_dir(path).await.map_err(err) } else { self.sftp.remove_file(path).await.map_err(err) }
    }

    pub async fn close(self) {
        let _ = self.sftp.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_helpers() {
        assert_eq!(join("/home/a", "f.txt"), "/home/a/f.txt");
        assert_eq!(join("/", "f.txt"), "/f.txt");
        assert_eq!(parent("/home/a/b"), "/home/a");
        assert_eq!(parent("/home"), "/");
        assert_eq!(parent("/"), "/");
    }
}
