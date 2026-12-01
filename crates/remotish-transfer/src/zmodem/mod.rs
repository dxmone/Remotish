//! ZMODEM (sändning och mottagning) som transportoberoende tillståndsmaskiner.
//!
//! Maskinerna gör ingen nätverks-IO själva. Appen:
//! 1. matar in mottagna bytes med `feed`,
//! 2. hämtar bytes att skicka med `poll_transmit` och skriver dem till sessionen,
//! 3. hämtar händelser (filstart, förlopp, klar, fel) med `poll_event`,
//! 4. anropar `on_timeout` om motparten varit tyst för länge (t.ex. 10 s).
//!
//! Se [`detect`] för hur en session upptäcks i terminalströmmen.

pub mod crc;
pub mod decoder;
pub mod detect;
pub mod frame;
mod receiver;
mod sender;

use std::fs::File;
use std::io::{self, BufWriter, Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use detect::{Detection, Direction, ZmodemDetector, detect_zmodem_start, find_zmodem_start};
pub use receiver::{ReceiverConfig, ZmodemReceiver};
pub use sender::{SenderConfig, ZmodemSender};

/// Händelser som maskinerna rapporterar till appen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZmodemEvent {
    /// En fil börjar överföras. `offset` > 0 betyder återupptagen överföring.
    FileStarted {
        name: String,
        size: Option<u64>,
        offset: u64,
    },
    /// Antal överförda bytes för aktuell fil.
    Progress {
        name: String,
        bytes: u64,
        total: Option<u64>,
    },
    /// Filen är komplett överförd.
    FileCompleted { name: String, bytes: u64 },
    /// Filen hoppades över (av oss eller av motparten).
    FileSkipped { name: String },
    /// Hela sessionen är avslutad normalt.
    Finished,
    /// Sessionen avbröts (`by_remote` = motparten skickade CAN-sekvensen).
    Cancelled { by_remote: bool },
    /// Fel som avbröt sessionen eller en fil.
    Error(String),
}

/// Fel vid tolkning av ZMODEM-data.
#[derive(Debug, thiserror::Error)]
pub enum ZmodemError {
    #[error("ogiltig filinformation i ZFILE")]
    InvalidFileInfo,
    #[error("IO-fel: {0}")]
    Io(#[from] io::Error),
}

/// Filinformation från ett ZFILE-subpaket.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileInfo {
    /// Filnamn exakt som motparten angav (kan innehålla sökväg – sanera!).
    pub name: String,
    pub size: Option<u64>,
    /// Ändringstid i sekunder sedan 1970.
    pub mtime: Option<u64>,
    /// Unix-rättigheter (t.ex. 0o100644).
    pub mode: Option<u32>,
    pub files_left: Option<u32>,
    pub bytes_left: Option<u64>,
}

impl FileInfo {
    /// Tolkar `namn\0storlek mtime(oktal) mode(oktal) serienr filer_kvar bytes_kvar\0`.
    pub fn parse(data: &[u8]) -> Result<Self, ZmodemError> {
        let nul = data
            .iter()
            .position(|&b| b == 0)
            .ok_or(ZmodemError::InvalidFileInfo)?;
        let name = String::from_utf8_lossy(&data[..nul]).into_owned();
        if name.is_empty() {
            return Err(ZmodemError::InvalidFileInfo);
        }
        let rest = &data[nul + 1..];
        let rest = &rest[..rest.iter().position(|&b| b == 0).unwrap_or(rest.len())];
        let rest = String::from_utf8_lossy(rest);
        let mut fields = rest.split_ascii_whitespace();
        let size = fields.next().and_then(|s| s.parse::<u64>().ok());
        let mtime = fields.next().and_then(|s| u64::from_str_radix(s, 8).ok());
        let mode = fields.next().and_then(|s| u32::from_str_radix(s, 8).ok());
        let _serial = fields.next();
        let files_left = fields.next().and_then(|s| s.parse::<u32>().ok());
        let bytes_left = fields.next().and_then(|s| s.parse::<u64>().ok());
        Ok(Self {
            name,
            size,
            mtime,
            mode,
            files_left,
            bytes_left,
        })
    }

    /// Kodar filinformationen som ZFILE-subpaketdata.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.name.as_bytes().to_vec();
        out.push(0);
        let meta = format!(
            "{} {:o} {:o} 0 {} {}",
            self.size.unwrap_or(0),
            self.mtime.unwrap_or(0),
            self.mode.unwrap_or(0o100644),
            self.files_left.unwrap_or(1),
            self.bytes_left.unwrap_or(self.size.unwrap_or(0)),
        );
        out.extend_from_slice(meta.as_bytes());
        out.push(0);
        out
    }

    /// Endast sista namnkomponenten, rensad från tecken som är ogiltiga på
    /// Windows/Unix. Returnerar `None` för tomma namn eller `.`/`..`.
    pub fn safe_file_name(&self) -> Option<String> {
        let base = self
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .trim();
        let cleaned: String = base
            .chars()
            .map(|c| {
                if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
        if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
            None
        } else {
            Some(cleaned)
        }
    }
}

/// Mål för mottagna filer.
pub trait ReceiveSink {
    type Writer: Write;

    /// Öppnar en fil för skrivning. `Ok(None)` betyder att filen ska hoppas över
    /// (ZSKIP skickas).
    fn open(&mut self, info: &FileInfo) -> io::Result<Option<Self::Writer>>;

    /// Anropas när hela filen tagits emot.
    fn finish(&mut self, _info: &FileInfo, mut writer: Self::Writer) -> io::Result<()> {
        writer.flush()
    }

    /// Anropas om filen inte blev komplett (avbrott, fel).
    fn abort(&mut self, _info: &FileInfo, _writer: Self::Writer) {}
}

/// Sparar mottagna filer i en katalog. Filnamn saneras så att inget kan
/// skrivas utanför katalogen.
#[derive(Debug, Clone)]
pub struct DirectorySink {
    dir: PathBuf,
    overwrite: bool,
    saved: Vec<PathBuf>,
}

/// Skrivare för [`DirectorySink`].
#[derive(Debug)]
pub struct DirectoryWriter {
    file: BufWriter<File>,
    path: PathBuf,
}

impl Write for DirectoryWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl DirectorySink {
    /// `overwrite = false` ger unika namn (`fil.1`, `fil.2`, …) om filen finns.
    pub fn new(dir: impl Into<PathBuf>, overwrite: bool) -> Self {
        Self {
            dir: dir.into(),
            overwrite,
            saved: Vec::new(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Sökvägar till färdigt mottagna filer.
    pub fn saved_paths(&self) -> &[PathBuf] {
        &self.saved
    }

    fn target_path(&self, name: &str) -> PathBuf {
        let first = self.dir.join(name);
        if self.overwrite || !first.exists() {
            return first;
        }
        (1..10_000)
            .map(|i| self.dir.join(format!("{name}.{i}")))
            .find(|p| !p.exists())
            .unwrap_or(first)
    }
}

impl ReceiveSink for DirectorySink {
    type Writer = DirectoryWriter;

    fn open(&mut self, info: &FileInfo) -> io::Result<Option<DirectoryWriter>> {
        let Some(name) = info.safe_file_name() else {
            return Ok(None);
        };
        let path = self.target_path(&name);
        let file = File::create(&path)?;
        Ok(Some(DirectoryWriter {
            file: BufWriter::new(file),
            path,
        }))
    }

    fn finish(&mut self, info: &FileInfo, writer: DirectoryWriter) -> io::Result<()> {
        let DirectoryWriter { file, path } = writer;
        let file = file.into_inner().map_err(|e| e.into_error())?;
        if let Some(mtime) = info.mtime.filter(|&m| m > 0) {
            // Bästa försök: att sätta tiden är inte kritiskt.
            let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime));
        }
        file.sync_all()?;
        self.saved.push(path);
        Ok(())
    }

    fn abort(&mut self, _info: &FileInfo, writer: DirectoryWriter) {
        let DirectoryWriter { file, path } = writer;
        drop(file);
        // Ofullständig fil tas bort; fel ignoreras eftersom vi redan avbryter.
        let _ = std::fs::remove_file(path);
    }
}

/// Samlar mottagna filer i minnet (praktiskt för tester och små filer).
#[derive(Debug, Default, Clone)]
pub struct MemorySink {
    pub files: Vec<(FileInfo, Vec<u8>)>,
}

impl ReceiveSink for MemorySink {
    type Writer = Vec<u8>;

    fn open(&mut self, _info: &FileInfo) -> io::Result<Option<Vec<u8>>> {
        Ok(Some(Vec::new()))
    }

    fn finish(&mut self, info: &FileInfo, writer: Vec<u8>) -> io::Result<()> {
        self.files.push((info.clone(), writer));
        Ok(())
    }
}

/// Läsbar och sökbar källa.
pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// En fil som ska skickas.
pub struct OutgoingFile {
    pub name: String,
    pub size: u64,
    pub mtime: Option<u64>,
    pub mode: Option<u32>,
    pub(crate) reader: Box<dyn ReadSeek>,
}

impl std::fmt::Debug for OutgoingFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingFile")
            .field("name", &self.name)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl OutgoingFile {
    /// Öppnar en lokal fil. Endast filnamnet (inte katalogen) skickas.
    pub fn from_path(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let file = File::open(path)?;
        let meta = file.metadata()?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "sökvägen saknar filnamn")
            })?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        Ok(Self {
            name,
            size: meta.len(),
            mtime,
            mode: Some(0o100644),
            reader: Box::new(std::io::BufReader::new(file)),
        })
    }

    /// Skickar en buffert i minnet som en fil.
    pub fn from_bytes(name: impl Into<String>, data: Vec<u8>) -> Self {
        let mtime = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs());
        Self {
            name: name.into(),
            size: data.len() as u64,
            mtime,
            mode: Some(0o100644),
            reader: Box::new(Cursor::new(data)),
        }
    }

    /// Godtycklig källa med känd storlek.
    pub fn from_reader(name: impl Into<String>, size: u64, reader: Box<dyn ReadSeek>) -> Self {
        Self {
            name: name.into(),
            size,
            mtime: None,
            mode: Some(0o100644),
            reader,
        }
    }

    pub(crate) fn info(&self, files_left: u32, bytes_left: u64) -> FileInfo {
        FileInfo {
            name: self.name.clone(),
            size: Some(self.size),
            mtime: self.mtime,
            mode: self.mode,
            files_left: Some(files_left),
            bytes_left: Some(bytes_left),
        }
    }
}

/// Hoppar över CR/LF/XON som följer direkt efter en avslutande hex-header,
/// så att de inte hamnar i terminalen. Returnerar antal förbrukade bytes.
fn skip_header_trailer(input: &[u8]) -> usize {
    input
        .iter()
        .take(3)
        .take_while(|&&b| matches!(b, b'\r' | b'\n' | 0x8A | 0x8D | frame::XON))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_info_roundtrip() {
        let info = FileInfo {
            name: "test.bin".into(),
            size: Some(204_800),
            mtime: Some(1_700_000_000),
            mode: Some(0o100644),
            files_left: Some(1),
            bytes_left: Some(204_800),
        };
        let enc = info.encode();
        assert_eq!(FileInfo::parse(&enc).ok(), Some(info));
    }

    #[test]
    fn file_info_minimal() {
        let info = FileInfo::parse(b"a.txt\0").expect("giltig");
        assert_eq!(info.name, "a.txt");
        assert_eq!(info.size, None);
        assert!(FileInfo::parse(b"\x00123").is_err());
        assert!(FileInfo::parse(b"utan-nul").is_err());
    }

    #[test]
    fn safe_names() {
        let mk = |n: &str| FileInfo {
            name: n.into(),
            ..Default::default()
        };
        assert_eq!(
            mk("../../etc/passwd").safe_file_name().as_deref(),
            Some("passwd")
        );
        assert_eq!(
            mk("C:\\Windows\\x.dll").safe_file_name().as_deref(),
            Some("x.dll")
        );
        assert_eq!(mk("..").safe_file_name(), None);
        assert_eq!(mk("dir/").safe_file_name(), None);
        assert_eq!(mk("a:b?.txt").safe_file_name().as_deref(), Some("a_b_.txt"));
    }
}
