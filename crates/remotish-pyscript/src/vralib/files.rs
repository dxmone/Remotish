//! VRALib:s filobjekt över SFTP: IBinaryStream, FileInformation
//! (`Stat`/`LStat`/`SetStat`), IFileObject/IFolderObject med IFileCollection/IFolderCollection,
//! IDriveObject (`Drives`/`GetDrive` via OpenSSH:s `statvfs@openssh.com`), `CopyFile`/`CopyFolder`,
//! `HashFile` och ContentEncoding för textfiler.
//!
//! OpenSSH talar SFTP version 3: storlek, uid/gid, rättigheter och åtkomst-/ändringstid finns,
//! övriga FileInformation-egenskaper har `…Present = False` och ger ett fel om de läses (som
//! hjälpen beskriver).

use super::*;
use russh_sftp::protocol::FileAttributes;

// ---------------------------------------------------------------------------
// ContentEncoding (sftpContentEncoding*)
// ---------------------------------------------------------------------------

pub(super) const ENC_ASCII: i64 = 0;
pub(super) const ENC_AUTO: i64 = 1;
pub(super) const ENC_SYSTEM: i64 = -2;
pub(super) const ENC_UTF16LE: i64 = -1;
pub(super) const ENC_UTF16BE: i64 = -4;
pub(super) const ENC_UTF8: i64 = -3;

/// Avkodar en textfil. Autodetektering: BOM (UTF-8/UTF-16), annars UTF-8 om det är giltigt,
/// annars systemets ANSI-teckentabell (Windows-1252).
pub(super) fn decode_text(b: &[u8], enc: i64) -> Result<String, String> {
    let utf16 = |b: &[u8], le: bool| {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&units)
    };
    Ok(match enc {
        ENC_UTF8 => String::from_utf8_lossy(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)).into_owned(),
        ENC_UTF16LE => utf16(b.strip_prefix(b"\xFF\xFE").unwrap_or(b), true),
        ENC_UTF16BE => utf16(b.strip_prefix(b"\xFE\xFF").unwrap_or(b), false),
        ENC_ASCII => b.iter().map(|&c| if c < 0x80 { c as char } else { '?' }).collect(),
        ENC_SYSTEM => encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0.into_owned(),
        ENC_AUTO => {
            if let Some(r) = b.strip_prefix(b"\xEF\xBB\xBF") {
                String::from_utf8_lossy(r).into_owned()
            } else if let Some(r) = b.strip_prefix(b"\xFF\xFE") {
                utf16(r, true)
            } else if let Some(r) = b.strip_prefix(b"\xFE\xFF") {
                utf16(r, false)
            } else {
                match std::str::from_utf8(b) {
                    Ok(s) => s.to_string(),
                    Err(_) => encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0.into_owned(),
                }
            }
        }
        other => return Err(format!("Okänd ContentEncoding {other} (0, 1, -1, -2, -3, -4)")),
    })
}

/// Kodar text för en fil. UTF-16 får BOM (som Windows); UTF-8 och autodetektering skrivs utan.
pub(super) fn encode_text(s: &str, enc: i64) -> Result<Vec<u8>, String> {
    Ok(match enc {
        ENC_UTF8 | ENC_AUTO => s.as_bytes().to_vec(),
        ENC_UTF16LE => [0xFF, 0xFE].into_iter().chain(s.encode_utf16().flat_map(|u| u.to_le_bytes())).collect(),
        ENC_UTF16BE => [0xFE, 0xFF].into_iter().chain(s.encode_utf16().flat_map(|u| u.to_be_bytes())).collect(),
        ENC_ASCII => s.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect(),
        ENC_SYSTEM => encoding_rs::WINDOWS_1252.encode(s).0.into_owned(),
        other => return Err(format!("Okänd ContentEncoding {other} (0, 1, -1, -2, -3, -4)")),
    })
}

/// Byte ur ett skriptvärde: bytefält, lista med tal (JScript) eller text (UTF-8).
pub(super) fn bytes_of(v: &V) -> Vec<u8> {
    match v {
        V::Bytes(b) => b.clone(),
        V::List(l) => l.iter().map(|x| x.int() as u8).collect(),
        other => other.text().into_bytes(),
    }
}

// ---------------------------------------------------------------------------
// IBinaryStream
// ---------------------------------------------------------------------------

pub(super) const BIN_PROPS: &[&str] = &["AtEndOfStream", "LastReadTimedOut", "Position", "Position64", "ReadTimeOut"];
pub(super) const BIN_METHODS: &[&str] = &["Close", "Read", "ReadAll", "Skip", "Write"];

pub(super) enum BinSrc {
    /// Fjärrprocessens utdata (`BinOut`).
    Read(Arc<PipeShared>),
    /// Fjärrprocessens indata (`BinIn`).
    Stdin(tokio::sync::mpsc::UnboundedSender<Input>),
    /// En fjärrfil: läses in vid öppning, skrivs tillbaka vid `Close` om den ändrats.
    File { conn: Arc<SshConn>, sftp: Arc<russh_sftp::client::SftpSession>, path: String, data: Vec<u8>, readable: bool, writable: bool, dirty: bool, closed: bool },
}

pub(super) struct BinStream {
    pub src: BinSrc,
    pos: u64,
    timeout_ms: i64,
    timed_out: bool,
}

impl BinStream {
    pub fn new(src: BinSrc) -> Self {
        let pos = match &src {
            // Läge 8 (lägga till): skrivningen börjar i slutet.
            BinSrc::File { data, readable: false, .. } => data.len() as u64,
            _ => 0,
        };
        Self { src, pos, timeout_ms: -1, timed_out: false }
    }

    fn timeout(&self) -> Option<Duration> {
        (self.timeout_ms >= 0).then(|| Duration::from_millis(self.timeout_ms as u64))
    }

    /// Läser högst `n` byte (alla med `None`).
    fn read(&mut self, n: Option<usize>, shared: &Shared) -> Result<Vec<u8>, VErr> {
        let timeout = self.timeout();
        match &mut self.src {
            BinSrc::Read(p) => {
                let ok = p.wait(shared, timeout, |g| g.done || n.is_some_and(|n| g.out.len() >= n))?;
                self.timed_out = !ok;
                let mut g = p.lock();
                let k = n.unwrap_or(usize::MAX).min(g.out.len());
                let out: Vec<u8> = g.out.drain(..k).collect();
                self.pos += out.len() as u64;
                Ok(out)
            }
            BinSrc::File { data, readable, closed, .. } => {
                if !*readable || *closed {
                    return Err(msg("IBinaryStream: filen är inte öppen för läsning"));
                }
                let start = (self.pos as usize).min(data.len());
                let end = n.map_or(data.len(), |n| (start + n).min(data.len()));
                self.pos = end as u64;
                self.timed_out = false;
                Ok(data[start..end].to_vec())
            }
            BinSrc::Stdin(_) => Err(msg("IBinaryStream: strömmen är öppen för skrivning")),
        }
    }

    pub fn invoke(&mut self, name: &str, args: &[V], put: bool, shared: &Shared) -> R {
        if put {
            let v = put_value(args);
            return match name {
                "ReadTimeOut" => {
                    self.timeout_ms = v.int().max(-1);
                    Ok(V::Empty)
                }
                "Position" | "Position64" => match &self.src {
                    BinSrc::File { .. } => {
                        self.pos = v.int().max(0) as u64;
                        Ok(V::Empty)
                    }
                    _ => Err(msg("IBinaryStream.Position kan bara ändras för filer")),
                },
                _ => Err(msg(format!("IBinaryStream.{name} är skrivskyddad"))),
            };
        }
        match name {
            "ReadTimeOut" => Ok(V::Int(self.timeout_ms)),
            "LastReadTimedOut" => Ok(V::Bool(self.timed_out)),
            "Position" | "Position64" => Ok(V::Int(self.pos as i64)),
            "AtEndOfStream" => match &self.src {
                BinSrc::Read(p) => {
                    p.wait(shared, self.timeout(), |g| g.done || !g.out.is_empty())?;
                    let g = p.lock();
                    Ok(V::Bool(g.done && g.out.is_empty()))
                }
                BinSrc::File { data, .. } => Ok(V::Bool(self.pos as usize >= data.len())),
                BinSrc::Stdin(_) => Ok(V::Bool(false)),
            },
            "Read" => Ok(V::Bytes(self.read(Some(arg(args, 0).int().max(0) as usize), shared)?)),
            "ReadAll" => Ok(V::Bytes(self.read(None, shared)?)),
            "Skip" => {
                self.read(Some(arg(args, 0).int().max(0) as usize), shared)?;
                Ok(V::Empty)
            }
            "Write" => {
                let b = bytes_of(&arg(args, 0));
                match &mut self.src {
                    BinSrc::Stdin(tx) => tx.send(Input::Data(b)).map_err(|_| msg("IBinaryStream: fjärrprocessen tar inte emot mer indata"))?,
                    BinSrc::File { data, writable, dirty, closed, .. } => {
                        if !*writable || *closed {
                            return Err(msg("IBinaryStream: filen är inte öppen för skrivning"));
                        }
                        let start = self.pos as usize;
                        if data.len() < start {
                            data.resize(start, 0);
                        }
                        let end = start + b.len();
                        if data.len() < end {
                            data.resize(end, 0);
                        }
                        data[start..end].copy_from_slice(&b);
                        self.pos = end as u64;
                        *dirty = true;
                    }
                    BinSrc::Read(_) => return Err(msg("IBinaryStream: strömmen är öppen för läsning")),
                }
                Ok(V::Empty)
            }
            "Close" => {
                match &mut self.src {
                    BinSrc::Stdin(tx) => {
                        let _ = tx.send(Input::Eof);
                    }
                    BinSrc::File { conn, sftp, path, data, dirty, closed, .. } if !*closed => {
                        *closed = true;
                        if *dirty {
                            let (sftp, path, data) = (sftp.clone(), path.clone(), std::mem::take(data));
                            conn.block(shared, async move { write_file(&sftp, &path, &data).await })?;
                        }
                    }
                    _ => {}
                }
                Ok(V::Empty)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

// ---------------------------------------------------------------------------
// FileInformation
// ---------------------------------------------------------------------------

pub(super) const INFO_PROPS: &[&str] = &[
    "AccessTime", "AccessTimePresent", "Acl", "AclPresent", "AllocationSize", "AllocationSize64", "AllocationSizePresent",
    "AppendOnly", "AppendOnlyPresent", "Archive", "ArchivePresent", "CaseInsensitive", "CaseInsensitivePresent", "ChangeTime",
    "ChangeTimePresent", "Compressed", "CompressedPresent", "CreateTime", "CreateTimePresent", "Encrypted", "EncryptedPresent",
    "Gid", "Group", "Hidden", "HiddenPresent", "Immutable", "ImmutablePresent", "LinkCount", "LinkCountPresent", "MimeType",
    "MimeTypePresent", "ModifyTime", "ModifyTimePresent", "Owner", "OwnerGroupPresent", "PermissionPresent", "Permissions",
    "Readonly", "ReadonlyPresent", "Size", "Size64", "SizePresent", "Sparse", "SparsePresent", "Sync", "SyncPresent", "System",
    "SystemPresent", "TextHintPresent", "Type", "Uid", "UidGidPresent",
];

/// SFTP-attributen för en fil (`Stat`, `LStat`, `CreateObject("VRALib.FileInformation")`).
#[derive(Default, Clone)]
pub(super) struct FileInfo {
    pub attrs: FileAttributes,
}

/// `sftpFileType`: 1 fil, 2 mapp, 3 symbolisk länk, 5 okänd …
fn file_type(a: &FileAttributes) -> i64 {
    match a.permissions.map(|p| p & 0o170000) {
        Some(0o100000) => 1,
        Some(0o040000) => 2,
        Some(0o120000) => 3,
        Some(0o140000) => 6,
        Some(0o020000) => 7,
        Some(0o060000) => 8,
        Some(0o010000) => 9,
        _ => 5,
    }
}

impl FileInfo {
    pub fn invoke(&mut self, name: &str, args: &[V], put: bool) -> R {
        let a = &mut self.attrs;
        let absent = |n: &str| Err(msg(format!("FileInformation.{n}: egenskapen finns inte för filen (servern talar SFTP v3)")));
        if put {
            let v = put_value(args);
            match name {
                "Size" | "Size64" => a.size = Some(v.int().max(0) as u64),
                "Uid" => a.uid = Some(v.int() as u32),
                "Gid" => a.gid = Some(v.int() as u32),
                "Permissions" => a.permissions = Some((a.permissions.unwrap_or(0) & 0o170000) | (v.int() as u32 & 0o7777)),
                "AccessTime" => a.atime = Some(date_secs(&v)? as u32),
                "ModifyTime" => a.mtime = Some(date_secs(&v)? as u32),
                n if n.ends_with("Present") || n == "Type" => return Err(msg(format!("FileInformation.{n} är skrivskyddad"))),
                n => return Err(msg(format!("FileInformation.{n} kan inte sättas över SFTP v3"))),
            }
            return Ok(V::Empty);
        }
        match name {
            "SizePresent" => Ok(V::Bool(a.size.is_some())),
            "UidGidPresent" => Ok(V::Bool(a.uid.is_some() && a.gid.is_some())),
            "PermissionPresent" => Ok(V::Bool(a.permissions.is_some())),
            "AccessTimePresent" => Ok(V::Bool(a.atime.is_some())),
            "ModifyTimePresent" => Ok(V::Bool(a.mtime.is_some())),
            "OwnerGroupPresent" => Ok(V::Bool(a.user.is_some() && a.group.is_some())),
            n if n.ends_with("Present") => Ok(V::Bool(false)),
            "Size" | "Size64" => a.size.map(|s| V::Int(s as i64)).map_or_else(|| absent(name), Ok),
            "Uid" => a.uid.map(|s| V::Int(i64::from(s))).map_or_else(|| absent(name), Ok),
            "Gid" => a.gid.map(|s| V::Int(i64::from(s))).map_or_else(|| absent(name), Ok),
            "Permissions" => a.permissions.map(|p| V::Int(i64::from(p & 0o7777))).map_or_else(|| absent(name), Ok),
            "AccessTime" => a.atime.map(|t| V::Date(f64::from(t))).map_or_else(|| absent(name), Ok),
            "ModifyTime" => a.mtime.map(|t| V::Date(f64::from(t))).map_or_else(|| absent(name), Ok),
            "Owner" => a.user.clone().map(V::Str).map_or_else(|| absent(name), Ok),
            "Group" => a.group.clone().map(V::Str).map_or_else(|| absent(name), Ok),
            "Type" => Ok(V::Int(file_type(a))),
            _ => absent(name),
        }
    }
}

/// En tidpunkt som sekunder sedan 1970 (datum, tal eller "ÅÅÅÅ-MM-DD TT:MM:SS" i lokal tid).
fn date_secs(v: &V) -> Result<i64, VErr> {
    match v {
        V::Date(s) => Ok(*s as i64),
        V::Int(i) => Ok(*i),
        V::Num(f) => Ok(*f as i64),
        V::Str(s) => {
            use chrono::TimeZone;
            let t = s.trim();
            let parsed = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S"))
                .map_err(|_| msg(format!("Ogiltig tidpunkt: {t}")))?;
            chrono::Local.from_local_datetime(&parsed).single().map(|d| d.timestamp()).ok_or_else(|| msg(format!("Ogiltig tidpunkt: {t}")))
        }
        _ => Err(msg("Tidpunkt saknas")),
    }
}

// ---------------------------------------------------------------------------
// IFileObject, IFolderObject, samlingar och IDriveObject
// ---------------------------------------------------------------------------

pub(super) const FILE_PROPS: &[&str] = &["Attributes", "DateCreated", "DateLastAccessed", "DateLastModified", "Name", "ParentFolder", "Path", "Size", "Size64"];
pub(super) const FILE_METHODS: &[&str] = &["OpenAsBinaryStream", "OpenAsTextStream", "SetStat", "Stat"];
pub(super) const FOLDER_PROPS: &[&str] = &[
    "Attributes", "DateCreated", "DateLastAccessed", "DateLastModified", "Files", "Name", "ParentFolder", "Path", "Size", "Size64", "SubFolders",
];
pub(super) const FOLDER_METHODS: &[&str] = &["Rescan", "SetStat", "Stat"];
pub(super) const COLL_PROPS: &[&str] = &["Count"];
// `Item(i)` är en egenskap med argument; i Python anropas den som en metod.
pub(super) const COLL_METHODS: &[&str] = &["Item"];
pub(super) const DRIVE_PROPS: &[&str] = &[
    "AvailableSpace", "DriveLetter", "DriveType", "FileSystem", "FreeSpace", "IsReady", "Path", "RootFolder", "SerialNumber", "TotalSize",
    "UniqueVolumeName", "VolumeName",
];

/// SFTP-förbindelsen som filobjekten delar.
#[derive(Clone)]
pub(super) struct Remote {
    pub conn: Arc<SshConn>,
    pub sftp: Arc<russh_sftp::client::SftpSession>,
}

impl Remote {
    pub fn block<T>(&self, shared: &Shared, fut: impl Future<Output = Result<T, String>>) -> Result<T, VErr> {
        self.conn.block(shared, fut)
    }

    async fn stat(&self, path: &str) -> Result<FileAttributes, String> {
        self.sftp.metadata(path).await.map_err(|e| format!("{path}: {}", sftp_err(e)))
    }
}

/// En fil eller mapp (`GetFile`, `GetFolder`, `Files`, `SubFolders`).
pub(super) struct FileObj {
    pub remote: Remote,
    pub path: String,
    pub folder: bool,
    attrs: Option<FileAttributes>,
}

/// Windows-attribut ur SFTP-attribut: ReadOnly 1, Hidden 2 (namn som börjar med punkt),
/// Directory 16, Archive 32 (vanliga filer).
fn windows_attributes(path: &str, a: &FileAttributes) -> i64 {
    let mut v = 0;
    if a.permissions.is_some_and(|p| p & 0o200 == 0) {
        v |= 1;
    }
    if remote_name(path).starts_with('.') {
        v |= 2;
    }
    if a.is_dir() {
        v |= 16;
    } else {
        v |= 32;
    }
    v
}

/// Storleken på allt i en mapp (rekursivt).
async fn tree_size(sftp: &russh_sftp::client::SftpSession, path: &str) -> Result<u64, String> {
    let mut total = 0;
    let mut stack = vec![path.to_string()];
    while let Some(dir) = stack.pop() {
        for e in sftp.read_dir(&dir).await.map_err(|e| format!("{dir}: {}", sftp_err(e)))? {
            let p = format!("{}/{}", dir.trim_end_matches('/'), e.file_name());
            if e.file_type().is_dir() {
                stack.push(p);
            } else {
                total += e.metadata().size.unwrap_or(0);
            }
        }
    }
    Ok(total)
}

pub(super) fn file_obj(remote: &Remote, path: String, folder: bool, attrs: Option<FileAttributes>) -> V {
    V::Obj(VObj::new(Kind::FileObj(Box::new(FileObj { remote: remote.clone(), path, folder, attrs }))))
}

impl FileObj {
    fn attrs(&mut self, shared: &Shared, refresh: bool) -> Result<FileAttributes, VErr> {
        if refresh || self.attrs.is_none() {
            let (r, p) = (self.remote.clone(), self.path.clone());
            self.attrs = Some(r.block(shared, async { r.stat(&p).await })?);
        }
        Ok(self.attrs.clone().unwrap_or_default())
    }

    pub fn invoke(&mut self, name: &str, args: &[V], put: bool, shared: &Shared) -> R {
        let remote = self.remote.clone();
        if put {
            return match name {
                // Bara ReadOnly går att ändra (ägarens skrivrättighet).
                "Attributes" => {
                    let a = self.attrs(shared, true)?;
                    let ro = put_value(args).int() & 1 != 0;
                    let perm = a.permissions.unwrap_or(0o644) & 0o7777;
                    let perm = if ro { perm & !0o222 } else { perm | 0o200 };
                    let set = FileAttributes { permissions: Some(perm), ..Default::default() };
                    let p = self.path.clone();
                    remote.block(shared, async { remote.sftp.set_metadata(&p, set).await.map_err(|e| format!("{p}: {}", sftp_err(e))) })?;
                    self.attrs = None;
                    Ok(V::Empty)
                }
                _ => Err(msg(format!("{}.{name} är skrivskyddad", if self.folder { "IFolderObject" } else { "IFileObject" }))),
            };
        }
        match name {
            "Name" => Ok(V::Str(remote_name(&self.path).to_string())),
            "Path" => Ok(V::Str(self.path.clone())),
            "ParentFolder" => Ok(file_obj(&remote, remote_parent(&self.path).to_string(), true, None)),
            "Attributes" => {
                let a = self.attrs(shared, false)?;
                Ok(V::Int(windows_attributes(&self.path, &a)))
            }
            // SFTP v3 har ingen skapelsetid.
            "DateCreated" => Ok(V::Empty),
            "DateLastAccessed" => Ok(self.attrs(shared, false)?.atime.map_or(V::Empty, |t| V::Date(f64::from(t)))),
            "DateLastModified" => Ok(self.attrs(shared, false)?.mtime.map_or(V::Empty, |t| V::Date(f64::from(t)))),
            "Size" | "Size64" if self.folder => {
                let p = self.path.clone();
                Ok(V::Int(remote.block(shared, async { tree_size(&remote.sftp, &p).await })? as i64))
            }
            "Size" | "Size64" => Ok(V::Int(self.attrs(shared, false)?.size.unwrap_or(0) as i64)),
            "Files" | "SubFolders" => {
                let p = self.path.clone();
                let dirs = name == "SubFolders";
                let list = remote.block(shared, async {
                    let mut v: Vec<(String, FileAttributes)> = remote
                        .sftp
                        .read_dir(&p)
                        .await
                        .map_err(|e| format!("{p}: {}", sftp_err(e)))?
                        .filter(|e| e.file_type().is_dir() == dirs)
                        .map(|e| (format!("{}/{}", p.trim_end_matches('/'), e.file_name()), e.metadata()))
                        .collect();
                    v.sort_by(|a, b| a.0.cmp(&b.0));
                    Ok(v)
                })?;
                let items = list.into_iter().map(|(path, a)| file_obj(&remote, path, dirs, Some(a))).filter_map(|v| if let V::Obj(o) = v { Some(o) } else { None }).collect();
                Ok(V::Obj(VObj::new(Kind::Coll { items, folders: dirs })))
            }
            "Rescan" => {
                self.attrs(shared, true)?;
                Ok(V::Empty)
            }
            "Stat" => Ok(V::Obj(VObj::new(Kind::FileInfo(Box::new(FileInfo { attrs: self.attrs(shared, arg(args, 0).truthy())? }))))),
            "SetStat" => {
                set_stat(&remote, &self.path, &arg(args, 0), shared)?;
                self.attrs = None;
                Ok(V::Empty)
            }
            "OpenAsTextStream" if !self.folder => {
                let mode = if arg(args, 0).missing() { 1 } else { arg(args, 0).int() };
                text_stream(&remote, &self.path, mode, true, &arg(args, 1), shared)
            }
            "OpenAsBinaryStream" if !self.folder => {
                let mode = if arg(args, 0).missing() { 1 } else { arg(args, 0).int() };
                binary_stream(&remote, &self.path, mode, true, shared)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

/// `SetStat(sökväg, FileInformation)`.
pub(super) fn set_stat(remote: &Remote, path: &str, info: &V, shared: &Shared) -> Result<(), VErr> {
    let V::Obj(o) = info else { return Err(msg("SetStat: ett FileInformation-objekt behövs")) };
    let attrs = match &*o.lock() {
        Kind::FileInfo(fi) => fi.attrs.clone(),
        _ => return Err(msg("SetStat: ett FileInformation-objekt behövs")),
    };
    // Filtypen skickas inte (bara rättighetsbitarna).
    let attrs = FileAttributes { permissions: attrs.permissions.map(|p| p & 0o7777), user: None, group: None, ..attrs };
    let p = path.to_string();
    remote.block(shared, async { remote.sftp.set_metadata(&p, attrs).await.map_err(|e| format!("{p}: {}", sftp_err(e))) })
}

/// Textström för en fjärrfil (läge 1 läsa, 2 skriva, 8 lägga till; `create` = skapa om den saknas).
pub(super) fn text_stream(remote: &Remote, path: &str, mode: i64, create: bool, format: &V, shared: &Shared) -> R {
    let enc_read = if format.missing() { ENC_AUTO } else { format.int() };
    let enc_write = if format.missing() { ENC_UTF8 } else { format.int() };
    decode_text(b"", enc_read).map_err(VErr::Msg)?;
    let (data, exists) = open_data(remote, path, mode, create, shared)?;
    if mode & (2 | 8) == 0 {
        let text = decode_text(&data, enc_read).map_err(VErr::Msg)?;
        let pipes = Arc::new(PipeShared::default());
        pipes.update(|p| {
            p.out = text.into_bytes();
            p.done = true;
        });
        return Ok(V::Obj(VObj::new(Kind::Stream(Box::new(Stream::new(StreamSrc::Read(pipes, false)))))));
    }
    let _ = exists;
    let existing = if mode & 8 != 0 { decode_text(&data, enc_read).map_err(VErr::Msg)?.into_bytes() } else { Vec::new() };
    let src = StreamSrc::File { conn: remote.conn.clone(), sftp: remote.sftp.clone(), path: path.to_string(), data: existing, closed: false, encoding: enc_write };
    Ok(V::Obj(VObj::new(Kind::Stream(Box::new(Stream::new(src))))))
}

/// Binärström för en fjärrfil.
pub(super) fn binary_stream(remote: &Remote, path: &str, mode: i64, create: bool, shared: &Shared) -> R {
    let (data, _) = open_data(remote, path, mode, create, shared)?;
    let readable = mode & 1 != 0 || mode & (2 | 8) == 0;
    let writable = mode & (2 | 8) != 0;
    // Läge 2 utan 1 (bara skriva) skriver över filen.
    let data = if writable && !readable && mode & 8 == 0 { Vec::new() } else { data };
    let dirty = writable && mode & 8 == 0 && !readable;
    let src = BinSrc::File { conn: remote.conn.clone(), sftp: remote.sftp.clone(), path: path.to_string(), data, readable, writable, dirty, closed: false };
    Ok(V::Obj(VObj::new(Kind::Bin(Box::new(BinStream::new(src))))))
}

/// Filens innehåll (tomt om den inte finns och får skapas) och om den fanns.
fn open_data(remote: &Remote, path: &str, mode: i64, create: bool, shared: &Shared) -> Result<(Vec<u8>, bool), VErr> {
    let p = path.to_string();
    let exists = remote.block(shared, async { Ok(is_dir(&remote.sftp, &p).await) })?;
    match exists {
        Some(true) => Err(msg(format!("{path} är en mapp"))),
        Some(false) if mode & (1 | 8) != 0 || mode & 2 == 0 => {
            let data = remote.block(shared, async { read_file(&remote.sftp, &p).await })?;
            Ok((data, true))
        }
        Some(false) => Ok((Vec::new(), true)),
        None if create || mode & 2 != 0 && mode & 1 == 0 => Ok((Vec::new(), false)),
        None => Err(msg(format!("{path} finns inte"))),
    }
}

/// IDriveObject: OpenSSH:s `statvfs@openssh.com` (hjälpen: bara VShell; Remotish använder
/// tillägget när servern har det).
pub(super) struct Drive {
    remote: Remote,
    path: String,
    st: russh_sftp::extensions::Statvfs,
}

pub(super) fn drive(remote: &Remote, path: &str, shared: &Shared) -> R {
    let p = path.to_string();
    let st = remote.block(shared, async {
        remote
            .sftp
            .fs_info(&p)
            .await
            .map_err(|e| format!("{p}: {}", sftp_err(e)))?
            .ok_or_else(|| "Servern saknar statvfs@openssh.com (VRALib: Drives/GetDrive fungerar bara mot VShell)".to_string())
    })?;
    Ok(V::Obj(VObj::new(Kind::Drive(Box::new(Drive { remote: remote.clone(), path: path.to_string(), st })))))
}

impl Drive {
    pub fn invoke(&mut self, name: &str) -> R {
        let s = &self.st;
        let frag = if s.fragment_size > 0 { s.fragment_size } else { s.block_size };
        Ok(match name {
            "AvailableSpace" => V::Int((s.blocks_avail * frag) as i64),
            "FreeSpace" => V::Int((s.blocks_free * frag) as i64),
            "TotalSize" => V::Int((s.blocks * frag) as i64),
            "DriveLetter" | "FileSystem" | "VolumeName" => V::Str(String::new()),
            // Windows DriveTypeConst: 2 = fast disk.
            "DriveType" => V::Int(2),
            "IsReady" => V::Bool(true),
            "Path" => V::Str(self.path.clone()),
            "RootFolder" => file_obj(&self.remote, self.path.clone(), true, None),
            "SerialNumber" => V::Int(s.fs_id as i64),
            "UniqueVolumeName" => V::Str(format!("fsid:{:x}", s.fs_id)),
            _ => return Err(VErr::NotFound),
        })
    }
}

// ---------------------------------------------------------------------------
// Kopiering och kontrollsumma
// ---------------------------------------------------------------------------

/// `CopyFile(källa, mål, [skriv över])`: källan får ha `*`/`?`; målet kan vara en mapp. Kopian
/// görs genom att läsa och skriva över SFTP (OpenSSH saknar serverkopiering i SFTP v3).
pub(super) async fn copy_files(sftp: &russh_sftp::client::SftpSession, src: &str, dst: &str, overwrite: bool) -> Result<usize, String> {
    let files: Vec<String> = if has_wildcard(remote_name(src)) {
        let dir = remote_parent(src).to_string();
        let pat = remote_name(src).to_string();
        sftp.read_dir(&dir)
            .await
            .map_err(|e| format!("{dir}: {}", sftp_err(e)))?
            .filter(|e| !e.file_type().is_dir() && wildcard(&pat, &e.file_name()))
            .map(|e| format!("{}/{}", dir.trim_end_matches('/'), e.file_name()))
            .collect()
    } else {
        vec![src.to_string()]
    };
    if files.is_empty() {
        return Err(format!("Inga filer matchar {src}"));
    }
    let into_dir = is_dir(sftp, dst).await == Some(true) || files.len() > 1;
    for f in &files {
        let target = if into_dir { format!("{}/{}", dst.trim_end_matches('/'), remote_name(f)) } else { dst.to_string() };
        if !overwrite && is_dir(sftp, &target).await.is_some() {
            return Err(format!("{target} finns redan"));
        }
        let data = read_file(sftp, f).await?;
        write_file(sftp, &target, &data).await?;
    }
    Ok(files.len())
}

/// `CopyFolder(källa, mål, [skriv över])`: hela mappträdet.
pub(super) async fn copy_folder(sftp: &russh_sftp::client::SftpSession, src: &str, dst: &str, overwrite: bool) -> Result<(), String> {
    let mut stack = vec![(src.to_string(), dst.to_string())];
    while let Some((from, to)) = stack.pop() {
        match is_dir(sftp, &to).await {
            Some(true) => {}
            Some(false) => return Err(format!("{to} är en fil")),
            None => sftp.create_dir(&to).await.map_err(|e| format!("{to}: {}", sftp_err(e)))?,
        }
        for e in sftp.read_dir(&from).await.map_err(|e| format!("{from}: {}", sftp_err(e)))? {
            let (a, b) = (format!("{}/{}", from.trim_end_matches('/'), e.file_name()), format!("{}/{}", to.trim_end_matches('/'), e.file_name()));
            if e.file_type().is_dir() {
                stack.push((a, b));
            } else {
                if !overwrite && is_dir(sftp, &b).await.is_some() {
                    return Err(format!("{b} finns redan"));
                }
                let data = read_file(sftp, &a).await?;
                write_file(sftp, &b, &data).await?;
            }
        }
    }
    Ok(())
}

/// `HashFile(sökväg, "md5,sha256,…")`: den första algoritmen i listan som stöds, hexkodad.
pub fn hash_hex(data: &[u8], algorithms: &str) -> Result<String, String> {
    use sha2::Digest;
    for a in algorithms.split(',').map(|a| a.trim().to_ascii_lowercase()) {
        let h = match a.as_str() {
            "md5" => md5::Md5::digest(data).to_vec(),
            "sha1" => sha1::Sha1::digest(data).to_vec(),
            "sha224" => sha2::Sha224::digest(data).to_vec(),
            "sha256" => sha2::Sha256::digest(data).to_vec(),
            "sha384" => sha2::Sha384::digest(data).to_vec(),
            "sha512" => sha2::Sha512::digest(data).to_vec(),
            _ => continue,
        };
        return Ok(h.iter().map(|b| format!("{b:02x}")).collect());
    }
    Err(format!("HashFile: ingen giltig algoritm i {algorithms:?} (md5, sha1, sha224, sha256, sha384, sha512)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_encodings_round_trip() {
        let s = "Åsa – 100€";
        for enc in [ENC_UTF8, ENC_UTF16LE, ENC_UTF16BE, ENC_SYSTEM] {
            let b = encode_text(s, enc).unwrap();
            assert_eq!(decode_text(&b, enc).unwrap(), s, "{enc}");
            assert_eq!(decode_text(&b, ENC_AUTO).unwrap(), s, "auto {enc}");
        }
        assert_eq!(encode_text(s, ENC_UTF16LE).unwrap()[..2], [0xFF, 0xFE]);
        assert_eq!(encode_text(s, ENC_SYSTEM).unwrap()[0], 0xC5);
        assert_eq!(encode_text("åx", ENC_ASCII).unwrap(), b"?x");
        assert!(decode_text(b"x", 7).is_err());
    }

    #[test]
    fn hashes_like_coreutils() {
        assert_eq!(hash_hex(b"abc", "md5").unwrap(), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hash_hex(b"abc", "x, sha1").unwrap(), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hash_hex(b"abc", "sha256").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(hash_hex(b"abc", "crc32").is_err());
    }

    #[test]
    fn windows_attributes_from_sftp() {
        let f = FileAttributes { permissions: Some(0o100444), ..Default::default() };
        assert_eq!(windows_attributes("/x/.dold", &f), 1 | 2 | 32);
        let d = FileAttributes { permissions: Some(0o040755), ..Default::default() };
        assert_eq!(windows_attributes("/x/mapp", &d), 16);
        assert_eq!(file_type(&f), 1);
        assert_eq!(file_type(&d), 2);
    }
}
