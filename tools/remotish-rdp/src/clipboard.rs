//! Urklipp över CLIPRDR (MS-RDPECLIP): text åt båda hållen, och lokalt kopierade filer och mappar
//! till fjärrsidan.
//!
//! IronRDP anropar [`Backend`] mitt i behandlingen av en PDU, då kanalen inte kan nås. Backenden
//! lägger därför bara händelser i en kö som sessionsloopen tar hand om efteråt (se
//! `session::handle_clipboard`). Text går som `CF_UNICODETEXT`/`CF_TEXT`.
//!
//! Filer: appen skickar sökvägarna till det som kopierats lokalt. De gås igenom ([`LocalFiles`])
//! till en fillista (`FileGroupDescriptorW`) med mappar före sitt innehåll, och servern hämtar
//! sedan storlek och innehåll fil för fil med FileContents-förfrågningar när användaren klistrar in
//! (fördröjd överföring, inget läses i förväg). Filer från fjärrsidan tas inte emot.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFileAttributes, ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsFlags,
    FileContentsRequest, FileContentsResponse, FileDescriptor, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};

/// Något som hänt på urklippskanalen och som sessionsloopen ska svara på.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipEvent {
    /// Kanalen är initierad: klienten ska skicka sin formatlista (tom om inget lokalt urklipp).
    RequestFormatList,
    /// Fjärrsidan har kopierat något i dessa format.
    RemoteCopy(Vec<ClipboardFormatId>),
    /// Fjärrsidan klistrar in och vill ha vårt urklipp i formatet.
    DataRequest(ClipboardFormatId),
    /// Svar på vår begäran om fjärrsidans data (`None` = fel/inte längre tillgängligt).
    DataResponse(Option<Vec<u8>>),
    /// Fjärrsidan klistrar in filer och vill ha storlek eller innehåll för en av dem.
    FileContents(FileContentsRequest),
    /// Fjärrsidan låser fillistan som gällde nu (`clipDataId`), så att senare förfrågningar med
    /// det id:t ska besvaras ur den även om urklippet ändrats.
    Lock(u32),
    Unlock(u32),
}

/// Kö som backenden fyller och sessionsloopen tömmer.
#[derive(Debug, Clone, Default)]
pub struct ClipQueue(Arc<Mutex<VecDeque<ClipEvent>>>);

impl ClipQueue {
    fn push(&self, ev: ClipEvent) {
        if let Ok(mut q) = self.0.lock() {
            q.push_back(ev);
        }
    }

    pub fn drain(&self) -> Vec<ClipEvent> {
        self.0.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default()
    }
}

#[derive(Debug)]
pub struct Backend {
    queue: ClipQueue,
    temp_dir: String,
}

impl Backend {
    pub fn new(queue: ClipQueue) -> Self {
        Self {
            queue,
            temp_dir: std::env::temp_dir().to_string_lossy().into_owned(),
        }
    }
}

ironrdp_core::impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn temporary_directory(&self) -> &str {
        &self.temp_dir
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
            | ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED
            | ClipboardGeneralCapabilityFlags::FILECLIP_NO_FILE_PATHS
            | ClipboardGeneralCapabilityFlags::CAN_LOCK_CLIPDATA
            | ClipboardGeneralCapabilityFlags::HUGE_FILE_SUPPORT_ENABLED
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        self.queue.push(ClipEvent::RequestFormatList);
    }

    fn on_process_negotiated_capabilities(&mut self, _capabilities: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        self.queue
            .push(ClipEvent::RemoteCopy(available_formats.iter().map(ClipboardFormat::id).collect()));
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.queue.push(ClipEvent::DataRequest(request.format));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let data = (!response.is_error()).then(|| response.data().to_vec());
        self.queue.push(ClipEvent::DataResponse(data));
    }

    fn on_file_contents_request(&mut self, request: FileContentsRequest) {
        self.queue.push(ClipEvent::FileContents(request));
    }

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, data_id: LockDataId) {
        self.queue.push(ClipEvent::Lock(data_id.0));
    }

    fn on_unlock(&mut self, data_id: LockDataId) {
        self.queue.push(ClipEvent::Unlock(data_id.0));
    }
}

/// Högst så många låsta fillistor sparas (samma gräns som IronRDP håller).
const MAX_LOCKED: usize = ironrdp_cliprdr::MAX_LOCKED_FILE_LISTS;
/// Största bit som läses per förfrågan, oavsett vad servern begär.
const MAX_CHUNK: u32 = 16 * 1024 * 1024;
/// Längsta namn i fillistan (`cFileName` rymmer 260 UTF-16-enheter inklusive NUL).
const MAX_WIRE_NAME: usize = 259;

/// Lokala filer som erbjudits fjärrsidan: sökvägen till varje post i fillistan, i samma ordning
/// som fillistan (förfrågningarnas `lindex`).
#[derive(Debug, Default)]
pub struct LocalFiles {
    current: Vec<PathBuf>,
    locked: HashMap<u32, Vec<PathBuf>>,
    /// Senast öppnade fil, så att en fil inte öppnas om för varje bit.
    open: Option<(PathBuf, File)>,
}

impl LocalFiles {
    /// Ny fillista att erbjuda. Låsta listor ligger kvar tills servern låser upp dem.
    pub fn set(&mut self, paths: Vec<PathBuf>) {
        self.current = paths;
        self.open = None;
    }

    pub fn lock(&mut self, id: u32) {
        if self.locked.len() >= MAX_LOCKED && !self.locked.contains_key(&id) {
            return;
        }
        self.locked.insert(id, self.current.clone());
    }

    pub fn unlock(&mut self, id: u32) {
        self.locked.remove(&id);
    }

    /// Svar på en FileContents-förfrågan: storleken eller en bit av filen.
    pub fn respond(&mut self, req: &FileContentsRequest) -> FileContentsResponse<'static> {
        let list = req.data_id.and_then(|id| self.locked.get(&id)).unwrap_or(&self.current);
        let Some(path) = usize::try_from(req.index).ok().and_then(|i| list.get(i)).cloned() else {
            return FileContentsResponse::new_error(req.stream_id);
        };
        let result = if req.flags.contains(FileContentsFlags::SIZE) {
            std::fs::metadata(&path).map(|m| FileContentsResponse::new_size_response(req.stream_id, m.len()))
        } else {
            self.read_range(&path, req.position, req.requested_size.min(MAX_CHUNK))
                .map(|data| FileContentsResponse::new_data_response(req.stream_id, data))
        };
        result.unwrap_or_else(|e| {
            eprintln!("remotish-rdp: urklipp: kunde inte läsa {}: {e}", path.display());
            self.open = None;
            FileContentsResponse::new_error(req.stream_id)
        })
    }

    fn read_range(&mut self, path: &Path, position: u64, size: u32) -> std::io::Result<Vec<u8>> {
        if self.open.as_ref().is_none_or(|(p, _)| p != path) {
            self.open = Some((path.to_path_buf(), File::open(path)?));
        }
        let (_, file) = self.open.as_mut().expect("öppnades ovan");
        file.seek(SeekFrom::Start(position))?;
        let mut data = Vec::with_capacity(size as usize);
        file.take(u64::from(size)).read_to_end(&mut data)?;
        Ok(data)
    }
}

/// Går igenom kopierade filer och mappar (rekursivt) till fillistan som erbjuds servern, och
/// sökvägen till varje post. En mapp kommer före sitt innehåll; poster i undermappar får mappens
/// relativa sökväg (`mapp\\under`). Symboliska länkar till mappar följs inte. Det som inte går att
/// läsa hoppas över.
pub fn collect_files(paths: &[String]) -> (Vec<FileDescriptor>, Vec<PathBuf>) {
    let mut out = (Vec::new(), Vec::new());
    for p in paths {
        let path = PathBuf::from(p);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        add_entry(&mut out, &path, name, None);
    }
    out
}

fn add_entry(out: &mut (Vec<FileDescriptor>, Vec<PathBuf>), path: &Path, name: String, parent: Option<&str>) {
    if out.0.len() >= ironrdp_cliprdr::pdu::MAX_FILE_COUNT {
        return;
    }
    // Samma gräns som IronRDP:s `initiate_file_copy` (som annars tyst hoppar över posten, och då
    // stämmer inte längre index mot sökvägarna): `relativ\\namn` högst 259 tecken. En för lång mapp
    // hoppas över med hela sitt innehåll.
    let wire_len = parent.map_or(0, |p| p.chars().count() + 1) + name.chars().count();
    if name.is_empty() || wire_len > MAX_WIRE_NAME {
        eprintln!("remotish-rdp: urklipp: hoppar över {} (för lång sökväg)", path.display());
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(path).or_else(|_| std::fs::metadata(path)) else {
        return;
    };
    // En länk till en fil läses som filen själv.
    let meta = if meta.file_type().is_symlink() {
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => m,
            _ => return,
        }
    } else {
        meta
    };
    let is_dir = meta.is_dir();
    let mut d = FileDescriptor::new(name.clone()).with_attributes(attributes(&meta));
    if let Some(t) = last_write_time(&meta) {
        d = d.with_last_write_time(t);
    }
    if !is_dir {
        d = d.with_file_size(meta.len());
    }
    if let Some(parent) = parent {
        d = d.with_relative_path(parent);
    }
    out.0.push(d);
    out.1.push(path.to_path_buf());
    if is_dir {
        let rel = match parent {
            Some(p) => format!("{p}\\{name}"),
            None => name,
        };
        let Ok(entries) = std::fs::read_dir(path) else { return };
        let mut children: Vec<_> = entries.filter_map(Result::ok).collect();
        children.sort_by_key(|e| e.file_name());
        for e in children {
            add_entry(out, &e.path(), e.file_name().to_string_lossy().into_owned(), Some(&rel));
        }
    }
}

fn attributes(meta: &std::fs::Metadata) -> ClipboardFileAttributes {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let wanted = ClipboardFileAttributes::READONLY
            | ClipboardFileAttributes::HIDDEN
            | ClipboardFileAttributes::SYSTEM
            | ClipboardFileAttributes::DIRECTORY
            | ClipboardFileAttributes::ARCHIVE;
        let a = ClipboardFileAttributes::from_bits_retain(meta.file_attributes()) & wanted;
        if !a.is_empty() {
            return a;
        }
    }
    if meta.is_dir() { ClipboardFileAttributes::DIRECTORY } else { ClipboardFileAttributes::NORMAL }
}

/// Senaste ändring som Windows FILETIME (100 ns sedan 1601).
fn last_write_time(meta: &std::fs::Metadata) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Some(meta.last_write_time())
    }
    #[cfg(not(windows))]
    {
        let since_unix = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(116_444_736_000_000_000 + u64::try_from(since_unix.as_nanos() / 100).ok()?)
    }
}

/// Vilket textformat som ska begäras av fjärrsidan (Unicode före ANSI).
pub fn wanted_format(formats: &[ClipboardFormatId]) -> Option<ClipboardFormatId> {
    [ClipboardFormatId::CF_UNICODETEXT, ClipboardFormatId::CF_TEXT]
        .into_iter()
        .find(|f| formats.contains(f))
}

/// Formatlistan för ett lokalt urklipp (tom lista = inget att erbjuda).
pub fn local_formats(text: Option<&str>) -> Vec<ClipboardFormat> {
    match text {
        Some(t) if !t.is_empty() => vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)],
        _ => Vec::new(),
    }
}

/// Svar på fjärrsidans begäran om vårt urklipp.
pub fn data_response(text: Option<&str>, format: ClipboardFormatId) -> OwnedFormatDataResponse {
    match text {
        Some(t) if format == ClipboardFormatId::CF_UNICODETEXT => FormatDataResponse::new_unicode_string(t),
        Some(t) if format == ClipboardFormatId::CF_TEXT => FormatDataResponse::new_string(t),
        _ => FormatDataResponse::new_error(),
    }
}

/// Avkodar text från fjärrsidan: UTF-16LE för `CF_UNICODETEXT`, annars en byte per tecken
/// (Latin-1). Allt efter första NUL ignoreras.
pub fn decode_text(format: ClipboardFormatId, data: &[u8]) -> String {
    if format == ClipboardFormatId::CF_UNICODETEXT {
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .take_while(|u| *u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        data.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_queues_events() {
        let q = ClipQueue::default();
        let mut b = Backend::new(q.clone());
        b.on_request_format_list();
        b.on_remote_copy(&[
            ClipboardFormat::new(ClipboardFormatId::new(49_000)),
            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
        ]);
        b.on_format_data_request(FormatDataRequest {
            format: ClipboardFormatId::CF_UNICODETEXT,
        });
        b.on_format_data_response(FormatDataResponse::new_error());
        b.on_format_data_response(FormatDataResponse::new_data(vec![b'a', 0]));
        assert_eq!(
            q.drain(),
            vec![
                ClipEvent::RequestFormatList,
                ClipEvent::RemoteCopy(vec![ClipboardFormatId::new(49_000), ClipboardFormatId::CF_UNICODETEXT]),
                ClipEvent::DataRequest(ClipboardFormatId::CF_UNICODETEXT),
                ClipEvent::DataResponse(None),
                ClipEvent::DataResponse(Some(vec![b'a', 0])),
            ]
        );
        assert!(q.drain().is_empty());
    }

    #[test]
    fn text_roundtrip() {
        let text = "Hej åäö €\r\nrad två";
        let resp = data_response(Some(text), ClipboardFormatId::CF_UNICODETEXT);
        assert_eq!(decode_text(ClipboardFormatId::CF_UNICODETEXT, resp.data()), text);
        let ansi = data_response(Some("abc"), ClipboardFormatId::CF_TEXT);
        assert_eq!(decode_text(ClipboardFormatId::CF_TEXT, ansi.data()), "abc");
        assert_eq!(decode_text(ClipboardFormatId::CF_TEXT, &[0xe5, 0, b'x']), "å");
        assert!(data_response(None, ClipboardFormatId::CF_UNICODETEXT).is_error());
        assert!(data_response(Some("x"), ClipboardFormatId::new(2)).is_error());
    }

    #[test]
    fn format_choice() {
        let u = ClipboardFormatId::CF_UNICODETEXT;
        let a = ClipboardFormatId::CF_TEXT;
        assert_eq!(wanted_format(&[a, u]), Some(u));
        assert_eq!(wanted_format(&[a]), Some(a));
        assert_eq!(wanted_format(&[ClipboardFormatId::new(8)]), None);
        assert!(local_formats(None).is_empty());
        assert!(local_formats(Some("")).is_empty());
        assert_eq!(local_formats(Some("x")).len(), 1);
    }

    fn temp_tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("remotish-clip-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mapp").join("under")).unwrap();
        std::fs::write(root.join("mapp").join("a.txt"), b"hej").unwrap();
        std::fs::write(root.join("mapp").join("under").join("b.bin"), (0..=255u8).collect::<Vec<_>>()).unwrap();
        std::fs::write(root.join("lös fil.txt"), b"0123456789").unwrap();
        root
    }

    #[test]
    fn collects_folders_before_their_contents_with_relative_paths() {
        let root = temp_tree("lista");
        let paths = [root.join("mapp"), root.join("lös fil.txt")].map(|p| p.to_string_lossy().into_owned());
        let (list, sources) = collect_files(&paths);
        let names: Vec<(Option<&str>, &str, bool)> = list
            .iter()
            .map(|d| {
                let dir = d.attributes.is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY));
                (d.relative_path.as_deref(), d.name.as_str(), dir)
            })
            .collect();
        assert_eq!(
            names,
            [
                (None, "mapp", true),
                (Some("mapp"), "a.txt", false),
                (Some("mapp"), "under", true),
                (Some("mapp\\under"), "b.bin", false),
                (None, "lös fil.txt", false),
            ]
        );
        assert_eq!(list[1].file_size, Some(3));
        assert_eq!(list[0].file_size, None);
        assert_eq!(sources[3], root.join("mapp").join("under").join("b.bin"));
        assert!(collect_files(&[root.join("finns inte").to_string_lossy().into_owned()]).0.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn answers_size_and_ranges_from_the_right_list() {
        let root = temp_tree("svar");
        let paths = [root.join("lös fil.txt"), root.join("mapp")].map(|p| p.to_string_lossy().into_owned());
        let mut files = LocalFiles::default();
        files.set(collect_files(&paths).1);
        let req = |index, flags, position, requested_size, data_id| FileContentsRequest {
            stream_id: 7,
            index,
            flags,
            position,
            requested_size,
            data_id,
        };
        let size = files.respond(&req(0, FileContentsFlags::SIZE, 0, 8, None));
        assert_eq!(size.data_as_size().unwrap(), 10);
        let range = files.respond(&req(0, FileContentsFlags::RANGE, 3, 4, None));
        assert_eq!((range.stream_id(), range.data()), (7, &b"3456"[..]));
        // Läsning förbi slutet ger det som finns kvar.
        assert_eq!(files.respond(&req(0, FileContentsFlags::RANGE, 8, 100, None)).data(), b"89");
        assert!(files.respond(&req(9, FileContentsFlags::SIZE, 0, 8, None)).is_error());
        // Låst lista gäller för sitt id även när urklippet bytts.
        files.lock(1);
        files.set(vec![root.join("mapp").join("a.txt")]);
        assert_eq!(files.respond(&req(0, FileContentsFlags::RANGE, 0, 100, Some(1))).data(), b"0123456789");
        assert_eq!(files.respond(&req(0, FileContentsFlags::RANGE, 0, 100, None)).data(), b"hej");
        files.unlock(1);
        assert_eq!(files.respond(&req(0, FileContentsFlags::RANGE, 0, 100, Some(1))).data(), b"hej");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skips_names_too_long_for_the_file_list() {
        let root = std::env::temp_dir().join(format!("remotish-clip-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let deep = root.join("d".repeat(200));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("ok.txt"), b"x").unwrap();
        std::fs::write(deep.join("x".repeat(70)), b"x").unwrap();
        let (list, sources) = collect_files(&[deep.to_string_lossy().into_owned()]);
        assert_eq!(list.iter().map(|d| d.name.len()).collect::<Vec<_>>(), [200, 6]);
        assert_eq!(list.len(), sources.len());
        let _ = std::fs::remove_dir_all(root);
    }

}
