//! Grafiska sessioner (VNC och inbäddad RDP) i webbvyn – motsvarar `remote_view.rs` i det gamla
//! gränssnittet.
//!
//! Bildflöde: varje session har en egen strömtråd som högst 60 gånger per sekund tittar efter
//! ändrade områden i bildbufferten ([`Framebuffer::take_dirty`]), kodar dem och skickar dem i ett
//! binärt meddelande över en Tauri-kanal till `<canvas>` i webbvyn. Små områden skickas okodade
//! (RGBA), större som PNG (förlustfritt, snabbt med `Filter::Up` + `Compression::Fastest`). När
//! innehållet är fotografiskt (PNG blir stor) växlar strömmen till JPEG för stora områden och
//! skickar en förlustfri PNG av samma yta när bilden stått still en stund. Webbvyn kvitterar varje
//! meddelande (`remote_ack`); högst två får vara okvitterade, så att en långsam vy aldrig får en
//! växande kö – ändringarna samlas i stället i bildbufferten och skickas sammanslagna.
//!
//! Meddelandeformat (little endian):
//! - huvud (12 byte): `0x52`, typ (1 = bild), bildbuffertens bredd u16, höjd u16, antal områden u16, löpnummer u32
//! - per område (16 byte + data): x u16, y u16, b u16, h u16, kodning u8 (0 RGBA, 1 PNG, 2 JPEG), 3 byte utfyllnad, längd u32
//!
//! Muspekare (RDP): fjärrsidans pekare ritas inte in i bilden utan skickas som eget meddelande när
//! den ändras, och vyn sätter den som CSS-pekare på canvasen. Då följer pekaren musen direkt, och
//! det syns bara en. Meddelandet kvitteras inte: `0x50`, 1, typ u8 (0 standard, 1 dold, 2 bild),
//! 1 byte utfyllnad, bredd u16, höjd u16, hotspot x u16, hotspot y u16, sedan PNG (RGBA) för typ 2.
//!
//! Urklipp (som i mstsc): text som fjärrsidan kopierar läggs i Windows urklipp; när Windows
//! urklipp ändras erbjuds texten den fjärrsession som har fokus (och när en session får fokus).
//! Kan stängas av med [`RemoteSettings::clipboard`].
//!
//! Storleksbyte: i läget "Anpassa" skickar vyn ny storlek när fliken ändrar storlek
//! ([`remote_resize`]). RDP försöker Display Control och ansluter annars om i den nya storleken;
//! VNC använder SetDesktopSize när servern stöder det.

use crate::controller::{Controller, SessionInfo};
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::SessionEvent;
use remotish_session::graphic::{Framebuffer, GraphicHandle, NamedKey, RemoteInput, RemotePointer};
use remotish_session::manager::SessionId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Emitter, Manager};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use uuid::Uuid;

/// Grafiska sessioner har id i ett eget intervall så att de aldrig krockar med terminalernas.
pub const REMOTE_ID_BASE: SessionId = 1 << 40;

/// Kortaste tid mellan två bildmeddelanden (≈ 60 bilder/s).
const FRAME_INTERVAL: Duration = Duration::from_millis(15);
/// Så ofta strömtråden tittar efter ändringar när inget väcker den. Sessionerna väcker den när en
/// uppdatering är komplett (`Framebuffer::wake`) och vyn när den kvitterat, så det här behövs bara
/// för förfiningen av JPEG-ytor och om vyn slutat kvittera.
const POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Områden från så många pixlar delas i remsor som kodas parallellt (och avkodas parallellt i vyn).
const SPLIT_MIN_PIXELS: usize = 512 * 512;
const SPLIT_STRIPS: u16 = 4;
/// Högst så många okvitterade bildmeddelanden.
const MAX_IN_FLIGHT: u64 = 2;
/// Områden upp till så många pixlar skickas okodade.
const RAW_MAX_PIXELS: usize = 64 * 64;
/// Områden från så många pixlar kan skickas som JPEG när innehållet är fotografiskt.
const LOSSY_MIN_PIXELS: usize = 256 * 256;
/// PNG större än så här (byte per pixel) räknas som fotografiskt innehåll.
const LOSSY_BYTES_PER_PIXEL: f64 = 1.0;
/// Så länge bilden ska stå still innan JPEG-ytor ersätts med förlustfri PNG.
const REFINE_AFTER: Duration = Duration::from_millis(400);

pub const ENC_RAW: u8 = 0;
pub const ENC_PNG: u8 = 1;
pub const ENC_JPEG: u8 = 2;

/// Mätvärden för bildflödet (visas av `remote_stats`, används av helhetstesterna).
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStats {
    pub messages: u64,
    pub rects: u64,
    pub bytes: u64,
    pub raw_rects: u64,
    pub png_rects: u64,
    pub jpeg_rects: u64,
    /// Total tid för att kopiera ut och koda områden (mikrosekunder).
    pub encode_us: u64,
    /// Längsta kodningstid för ett meddelande (mikrosekunder).
    pub max_encode_us: u64,
    /// Meddelanden som väntade på kvittens (vyn hann inte med).
    pub throttled: u64,
    pub acked: u64,
    /// Inmatningshändelser från vyn (mus/tangentbord) som skickats vidare till sessionen.
    pub inputs: u64,
    /// Urklipp: texter från fjärrsidan till Windows, och lokala texter som erbjudits fjärrsidan.
    pub clipboard_in: u64,
    pub clipboard_out: u64,
    /// Begärda storleksbyten (Display Control/SetDesktopSize) och återanslutningar för ny storlek.
    pub resizes: u64,
    pub resize_reconnects: u64,
    /// Senaste bildmeddelandet: när kodningen började och när det lämnats till webbvyn (ms sedan
    /// 1970, för mätningar av var tiden går).
    pub last_encode_start_ms: f64,
    pub last_sent_ms: f64,
}

/// Nu i ms sedan 1970 (med delar av ms).
fn epoch_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// Det som strömtråden, kommandona och kontrollern delar för en session.
pub struct Stream {
    fb: Mutex<Arc<Mutex<Framebuffer>>>,
    input: Mutex<UnboundedSender<RemoteInput>>,
    channel: Mutex<Option<Channel<InvokeResponseBody>>>,
    sent: AtomicU64,
    acked: AtomicU64,
    /// Skicka hela bilden i nästa meddelande (efter att vyn kopplats).
    full: AtomicBool,
    stop: AtomicBool,
    stats: Mutex<StreamStats>,
    /// Strömtråden, som väcks av kvittenser och begäran om hel bild.
    thread: Mutex<Option<std::thread::Thread>>,
    /// Canvasen har tangentbordsfokus (urklipp erbjuds bara sessionen med fokus).
    focused: AtomicBool,
}

impl Stream {
    fn wake(&self) {
        if let Some(t) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            t.unpark();
        }
    }

    fn framebuffer(&self) -> Arc<Mutex<Framebuffer>> {
        self.fb.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn send(&self, input: RemoteInput) {
        let _ = self.input.lock().unwrap_or_else(|e| e.into_inner()).send(input);
    }
}

/// Strömmar per session, utanför kontrollerns lås så att kvittenser och inmatning aldrig väntar
/// på annat arbete.
static STREAMS: LazyLock<Mutex<HashMap<SessionId, Arc<Stream>>>> = LazyLock::new(Default::default);

fn stream(id: SessionId) -> Option<Arc<Stream>> {
    STREAMS.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
}

/// En pågående inspelning (egen tråd som fångar 5 bilder/s).
struct Recording {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<PathBuf, String>>,
    started: chrono::DateTime<chrono::Local>,
}

/// Inställningar för grafiska sessioner (sparas i datamappen).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteSettings {
    /// Spela in alla RDP/VNC-sessioner automatiskt.
    pub auto_record: bool,
    /// Mapp för inspelningar; standard är Hämtade filer\Remotish-inspelningar.
    pub record_dir: Option<PathBuf>,
    /// Dela urklipp (text) med fjärrdatorn åt båda hållen (mstsc: "Urklipp").
    pub clipboard: bool,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self { auto_record: false, record_dir: None, clipboard: true }
    }
}

/// Lägger text i Windows urklipp (t.ex. ett kopierat lösenord).
pub fn set_local_clipboard(text: &str) -> Result<(), String> {
    local_clipboard::set_text(text)
}

/// Tömmer Windows urklipp (när det inte finns något lösenord att kopiera).
pub fn clear_local_clipboard() -> Result<(), String> {
    local_clipboard::clear()
}

/// Windows urklipp (text). Andra plattformar saknar stöd (appen är byggd för Windows).
mod local_clipboard {
    #[cfg(windows)]
    pub fn clear() -> Result<(), String> {
        let _open = clipboard_win::Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
        clipboard_win::raw::empty().map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    pub fn clear() -> Result<(), String> {
        Err("urklipp stöds bara i Windows".into())
    }
    /// Ändras varje gång urklippet ändras (GetClipboardSequenceNumber).
    #[cfg(windows)]
    pub fn seq() -> u32 {
        clipboard_win::seq_num().map_or(0, |n| n.get())
    }
    #[cfg(windows)]
    pub fn text() -> Option<String> {
        clipboard_win::get_clipboard_string().ok()
    }
    /// Kopierade filer och mappar (CF_HDROP, t.ex. från Utforskaren), om urklippet har sådana.
    #[cfg(windows)]
    pub fn files() -> Option<Vec<String>> {
        if !clipboard_win::is_format_avail(clipboard_win::formats::CF_HDROP) {
            return None;
        }
        clipboard_win::get_clipboard(clipboard_win::formats::FileList).ok().filter(|f: &Vec<String>| !f.is_empty())
    }
    #[cfg(windows)]
    pub fn set_text(text: &str) -> Result<(), String> {
        clipboard_win::set_clipboard_string(text).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    pub fn seq() -> u32 {
        0
    }
    #[cfg(not(windows))]
    pub fn text() -> Option<String> {
        None
    }
    #[cfg(not(windows))]
    pub fn files() -> Option<Vec<String>> {
        None
    }
    #[cfg(not(windows))]
    pub fn set_text(_text: &str) -> Result<(), String> {
        Err("urklipp stöds bara i Windows".into())
    }
}

/// Radslut till Windows (CRLF) för text från fjärrsidan.
pub fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// Hur ofta Windows urklipp kontrolleras (sekvensnumret är billigt att läsa).
const CLIPBOARD_POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInfo {
    pub id: SessionId,
    pub width: u16,
    pub height: u16,
    pub recording: bool,
    /// När inspelningen startade (RFC 3339).
    pub recording_since: Option<String>,
    pub last_recording: Option<PathBuf>,
    /// RDP kan ansluta om med en ny upplösning.
    pub can_resize: bool,
    /// Anslutningen har en fast upplösning (ändras inte när fliken ändrar storlek).
    pub fixed_size: bool,
}

pub struct RemoteSession {
    pub title: String,
    pub status: String,
    pub connected: bool,
    pub closed: bool,
    pub connection: Option<Uuid>,
    pub protocol: Protocol,
    settings: ConnectionSettings,
    /// Behålls i minnet för "Anslut igen".
    password: Option<String>,
    events: UnboundedReceiver<SessionEvent>,
    stream: Arc<Stream>,
    recording: Option<Recording>,
    pub last_recording: Option<PathBuf>,
    /// Automatisk inspelning ska starta när bilden finns (bestäms när sessionen ansluter).
    auto_pending: bool,
    size: (u16, u16),
    /// Återanslutning som väntar på att den gamla anslutningen stängs: (upplösning, begärd).
    reconnect: Option<(Option<(u16, u16)>, Instant)>,
    /// RDP: servern kan byta storlek med Display Control (blir falskt när den visat att den inte kan).
    display_control: bool,
    /// Urklippets sekvensnummer som senast erbjudits (eller satts från) den här sessionen.
    clip_seq: u32,
}

#[derive(Default)]
pub struct Remotes {
    pub sessions: HashMap<SessionId, RemoteSession>,
    next: u64,
    settings: Option<RemoteSettings>,
    clip_checked: Option<Instant>,
}

/// Hur en RDP-anslutning öppnas.
#[derive(Debug, PartialEq, Eq)]
pub enum RdpMode {
    /// I en flik via hjälpprocessen `remotish-rdp`.
    Embedded,
    /// I Windows egen klient (mstsc) i eget fönster.
    External,
}

pub fn rdp_mode(settings: &ConnectionSettings, helper_available: bool) -> RdpMode {
    if settings.rdp.external_client || !helper_available { RdpMode::External } else { RdpMode::Embedded }
}

/// Appens nedladdningskatalog (inställningssidan), där inspelningar och skärmbilder hamnar.
pub fn download_dir() -> PathBuf {
    crate::prefs::download_dir()
}

/// Startar strömtråden för en session.
fn spawn_stream(id: SessionId, stream: Arc<Stream>) {
    let _ = std::thread::Builder::new().name(format!("remotish-remote-{id}")).spawn(move || stream_loop(&stream));
}

/// Ett område som kopierats ut ur bildbufferten.
struct Region {
    rect: (u16, u16, u16, u16),
    /// RGBA, rad för rad (kopieras under bildbuffertens lås; konverteras sedan utanför det).
    rgba: Vec<u8>,
    raw: bool,
}

impl Region {
    /// RGBA med alfa 255 (bildbufferten kan ha alfa 0; canvasen ska vara ogenomskinlig).
    fn into_opaque_rgba(mut self) -> Vec<u8> {
        for p in self.rgba.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        self.rgba
    }

    fn rgb(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.rgba.len() / 4 * 3];
        for (d, s) in out.as_chunks_mut::<3>().0.iter_mut().zip(self.rgba.as_chunks::<4>().0) {
            *d = [s[0], s[1], s[2]];
        }
        out
    }
}

fn copy_region(f: &Framebuffer, (x, y, w, h): (u16, u16, u16, u16)) -> Region {
    let (fw, x, y, w, h) = (f.width as usize, x as usize, y as usize, w as usize, h as usize);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in y..y + h {
        rgba.extend_from_slice(&f.rgba[(row * fw + x) * 4..(row * fw + x + w) * 4]);
    }
    Region { rect: (x as u16, y as u16, w as u16, h as u16), rgba, raw: w * h <= RAW_MAX_PIXELS }
}

pub fn encode_png_rgb(rgb: &[u8], w: u16, h: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() / 8);
    let mut e = png::Encoder::new(&mut out, u32::from(w), u32::from(h));
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fastest);
    e.set_filter(png::Filter::Up);
    if let Ok(mut wr) = e.write_header() {
        let _ = wr.write_image_data(rgb);
        let _ = wr.finish();
    }
    out
}

fn encode_jpeg_rgb(rgb: &[u8], w: u16, h: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() / 10);
    let _ = jpeg_encoder::Encoder::new(&mut out, 82).encode(rgb, w, h, jpeg_encoder::ColorType::Rgb);
    out
}

/// Bygger ett bildmeddelande (se modulens dokumentation).
/// Ett kodat område: (x, y, b, h), kodning och data.
pub type EncodedRect = ((u16, u16, u16, u16), u8, Vec<u8>);

pub fn frame_message(seq: u32, fb_size: (u16, u16), rects: &[EncodedRect]) -> Vec<u8> {
    let total: usize = rects.iter().map(|r| 16 + r.2.len()).sum();
    let mut m = Vec::with_capacity(12 + total);
    m.push(0x52);
    m.push(1);
    m.extend(fb_size.0.to_le_bytes());
    m.extend(fb_size.1.to_le_bytes());
    m.extend((rects.len() as u16).to_le_bytes());
    m.extend(seq.to_le_bytes());
    for ((x, y, w, h), enc, data) in rects {
        for v in [x, y, w, h] {
            m.extend(v.to_le_bytes());
        }
        m.extend([*enc, 0, 0, 0]);
        m.extend((data.len() as u32).to_le_bytes());
        m.extend_from_slice(data);
    }
    m
}

/// Bygger ett pekarmeddelande (se modulens dokumentation).
pub fn pointer_message(p: &RemotePointer) -> Vec<u8> {
    let mut m = vec![0x50, 1];
    match p {
        RemotePointer::Default => m.extend([0u8; 10]),
        RemotePointer::Hidden => {
            m.push(1);
            m.extend([0u8; 9]);
        }
        RemotePointer::Bitmap { width, height, hotspot_x, hotspot_y, rgba } => {
            m.extend([2, 0]);
            for v in [width, height, hotspot_x, hotspot_y] {
                m.extend(v.to_le_bytes());
            }
            m.extend(encode_png_rgba(rgba, *width, *height));
        }
    }
    m
}

fn encode_png_rgba(rgba: &[u8], w: u16, h: u16) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, u32::from(w), u32::from(h));
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    if let Ok(mut wr) = e.write_header() {
        let _ = wr.write_image_data(rgba);
        let _ = wr.finish();
    }
    out
}

fn area(r: (u16, u16, u16, u16)) -> usize {
    r.2 as usize * r.3 as usize
}

fn stream_loop(s: &Stream) {
    // Fotografiskt innehåll: JPEG för stora områden; `lossy` är ytan som ska förfinas senare.
    let mut lossy_mode = false;
    let mut lossy: Option<(u16, u16, u16, u16)> = None;
    let mut last_change = Instant::now();
    let mut last_ack_progress = Instant::now();
    let mut last_acked = 0;
    let mut last_send = Instant::now() - FRAME_INTERVAL;
    // Senast skickade pekare: (bildbuffertens adress, pekarens generation).
    let mut last_pointer: Option<(usize, u64)> = None;
    *s.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current());
    while !s.stop.load(Ordering::Relaxed) {
        std::thread::park_timeout(POLL_INTERVAL);
        let since = last_send.elapsed();
        if since < FRAME_INTERVAL {
            std::thread::sleep(FRAME_INTERVAL - since);
        }
        let Some(channel) = s.channel.lock().unwrap_or_else(|e| e.into_inner()).clone() else { continue };
        // Pekarbyten skickas direkt, utanför bildflödets kvittenser (en ny vy får pekaren igen).
        {
            if s.full.load(Ordering::Relaxed) {
                last_pointer = None;
            }
            let fb = s.framebuffer();
            let key = Arc::as_ptr(&fb) as usize;
            let pointer = {
                let mut f = fb.lock().unwrap_or_else(|e| e.into_inner());
                // Sessionen väcker tråden när en uppdatering är klar (bildbufferten byts vid återanslutning).
                if f.waker.is_none() {
                    f.waker = Some(std::thread::current());
                }
                (last_pointer != Some((key, f.pointer_generation))).then(|| (f.pointer_generation, f.pointer.clone()))
            };
            if let Some((generation, p)) = pointer {
                if channel.send(InvokeResponseBody::Raw(pointer_message(&p))).is_err() {
                    *s.channel.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    s.full.store(true, Ordering::Relaxed);
                    continue;
                }
                last_pointer = Some((key, generation));
            }
        }
        let sent = s.sent.load(Ordering::Relaxed);
        let acked = s.acked.load(Ordering::Relaxed);
        if acked != last_acked {
            last_acked = acked;
            last_ack_progress = Instant::now();
        }
        if sent.saturating_sub(acked) >= MAX_IN_FLIGHT {
            // Vyn kvitterar inte (t.ex. omladdad): börja om efter en stund i stället för att fastna.
            if last_ack_progress.elapsed() > Duration::from_secs(3) {
                s.acked.store(sent, Ordering::Relaxed);
                s.full.store(true, Ordering::Relaxed);
            }
            s.stats.lock().unwrap_or_else(|e| e.into_inner()).throttled += 1;
            continue;
        }

        let t0 = Instant::now();
        let encode_start = epoch_ms();
        let fb = s.framebuffer();
        let (size, regions) = {
            let mut f = fb.lock().unwrap_or_else(|e| e.into_inner());
            if f.width == 0 || f.height == 0 {
                continue;
            }
            let size = (f.width, f.height);
            let mut rects = if s.full.swap(false, Ordering::Relaxed) {
                f.dirty.clear();
                vec![(0, 0, f.width, f.height)]
            } else {
                f.take_dirty()
            };
            if rects.is_empty() {
                // Bilden står still: ersätt JPEG-ytor med förlustfri PNG.
                match lossy {
                    Some(r) if last_change.elapsed() >= REFINE_AFTER => {
                        lossy = None;
                        lossy_mode = false;
                        rects.push(r);
                    }
                    _ => continue,
                }
            } else {
                last_change = Instant::now();
            }
            // Många områden som tillsammans täcker det mesta: skicka hela bilden som ett.
            let full_area = area((0, 0, f.width, f.height));
            if rects.len() > 1 && rects.iter().map(|r| area(*r)).sum::<usize>() * 2 > full_area {
                rects = vec![(0, 0, f.width, f.height)];
            }
            let regions: Vec<Region> = rects
                .into_iter()
                .filter(|r| r.0 < f.width && r.1 < f.height)
                .flat_map(split_strips)
                .map(|r| copy_region(&f, r))
                .collect();
            (size, regions)
        };

        let mut stats = StreamStats::default();
        let lossy_now = lossy_mode;
        // Stora områden kodas parallellt (en tråd per remsa); små direkt.
        let encoded: Vec<(EncodedRect, bool)> = if regions.len() > 1 && regions.iter().any(|r| area(r.rect) >= LOSSY_MIN_PIXELS) {
            std::thread::scope(|sc| {
                let handles: Vec<_> = regions.into_iter().map(|r| sc.spawn(move || encode_region(r, lossy_now))).collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            })
        } else {
            regions.into_iter().map(|r| encode_region(r, lossy_now)).collect()
        };
        let encoded: Vec<EncodedRect> = encoded
            .into_iter()
            .map(|(e, photo)| {
                match e.1 {
                    ENC_RAW => stats.raw_rects += 1,
                    ENC_JPEG => {
                        stats.jpeg_rects += 1;
                        lossy = Some(lossy.map_or(e.0, |l| union(l, e.0)));
                    }
                    _ => stats.png_rects += 1,
                }
                lossy_mode |= photo;
                e
            })
            .collect();
        let seq = sent + 1;
        let msg = frame_message(seq as u32, size, &encoded);
        let elapsed = t0.elapsed().as_micros() as u64;
        let len = msg.len() as u64;
        if channel.send(InvokeResponseBody::Raw(msg)).is_err() {
            *s.channel.lock().unwrap_or_else(|e| e.into_inner()) = None;
            s.full.store(true, Ordering::Relaxed);
            continue;
        }
        s.sent.store(seq, Ordering::Relaxed);
        last_send = Instant::now();
        let mut st = s.stats.lock().unwrap_or_else(|e| e.into_inner());
        st.messages += 1;
        st.rects += encoded.len() as u64;
        st.bytes += len;
        st.raw_rects += stats.raw_rects;
        st.png_rects += stats.png_rects;
        st.jpeg_rects += stats.jpeg_rects;
        st.encode_us += elapsed;
        st.max_encode_us = st.max_encode_us.max(elapsed);
        st.last_encode_start_ms = encode_start;
        st.last_sent_ms = epoch_ms();
    }
}

/// Delar ett stort område i vågräta remsor.
fn split_strips(r: (u16, u16, u16, u16)) -> Vec<(u16, u16, u16, u16)> {
    let (x, y, w, h) = r;
    if area(r) < SPLIT_MIN_PIXELS || h < SPLIT_STRIPS * 16 {
        return vec![r];
    }
    let step = h.div_ceil(SPLIT_STRIPS);
    (0..SPLIT_STRIPS).map(|i| i * step).filter(|dy| *dy < h).map(|dy| (x, y + dy, w, step.min(h - dy))).collect()
}

/// Kodar ett område. Returnerar även om PNG blev så stor att innehållet är fotografiskt.
fn encode_region(r: Region, lossy_mode: bool) -> (EncodedRect, bool) {
    let (_, _, w, h) = r.rect;
    let px = area(r.rect);
    if r.raw {
        let rect = r.rect;
        ((rect, ENC_RAW, r.into_opaque_rgba()), false)
    } else if lossy_mode && px >= LOSSY_MIN_PIXELS {
        ((r.rect, ENC_JPEG, encode_jpeg_rgb(&r.rgb(), w, h)), false)
    } else {
        let png = encode_png_rgb(&r.rgb(), w, h);
        let photo = px >= LOSSY_MIN_PIXELS && png.len() as f64 > px as f64 * LOSSY_BYTES_PER_PIXEL;
        ((r.rect, ENC_PNG, png), photo)
    }
}

fn union(a: (u16, u16, u16, u16), b: (u16, u16, u16, u16)) -> (u16, u16, u16, u16) {
    let x0 = a.0.min(b.0);
    let y0 = a.1.min(b.1);
    let x1 = (u32::from(a.0) + u32::from(a.2)).max(u32::from(b.0) + u32::from(b.2));
    let y1 = (u32::from(a.1) + u32::from(a.3)).max(u32::from(b.1) + u32::from(b.3));
    (x0, y0, (x1 - u32::from(x0)) as u16, (y1 - u32::from(y0)) as u16)
}

/// Startar en inspelning av bildbufferten: Motion-JPEG-AVI med 5 bilder/s.
fn start_recording(fb: Arc<Mutex<Framebuffer>>, dir: &Path, title: &str) -> Result<(Recording, PathBuf), String> {
    let (w, h) = {
        let f = fb.lock().unwrap_or_else(|e| e.into_inner());
        (f.width, f.height)
    };
    if w == 0 || h == 0 {
        return Err("Sessionen har ingen bild ännu".into());
    }
    let path = remotish_session::recording::recording_path(dir, title);
    let mut rec = remotish_session::recording::AviRecorder::create(&path, w, h, 5).map_err(|e| format!("Kunde inte skapa {}: {e}", path.display()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let thread = std::thread::Builder::new()
        .name("remotish-recording".into())
        .spawn(move || {
            let start = Instant::now();
            let mut n = 0u32;
            while !stop2.load(Ordering::Relaxed) {
                // Kopiera bilden och koda utanför låset, så att sessionen inte väntar.
                let frame = fb.lock().unwrap_or_else(|e| e.into_inner()).clone();
                rec.add_frame(&frame).map_err(|e| e.to_string())?;
                n += 1;
                let next = start + Duration::from_millis(200) * n;
                while !stop2.load(Ordering::Relaxed) && Instant::now() < next {
                    std::thread::sleep((next - Instant::now()).min(Duration::from_millis(20)));
                }
            }
            rec.finish().map_err(|e| e.to_string())
        })
        .map_err(|e| e.to_string())?;
    Ok((Recording { stop, thread, started: chrono::Local::now() }, path))
}

fn finish_recording(r: Recording) -> Result<PathBuf, String> {
    r.stop.store(true, Ordering::Relaxed);
    r.thread.join().map_err(|_| "Inspelningen avbröts".to_string())?
}

/// Spara en skärmbild av sessionen som PNG.
fn save_screenshot(fb: &Framebuffer, dir: &Path, title: &str) -> Result<PathBuf, String> {
    if fb.width == 0 {
        return Err("Sessionen har ingen bild ännu".into());
    }
    let rgb: Vec<u8> = fb.rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let safe: String = title.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{safe}_{}.png", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, u32::from(fb.width), u32::from(fb.height));
    e.set_color(png::ColorType::Rgb);
    e.set_compression(png::Compression::Balanced);
    let mut wr = e.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(&rgb).map_err(|e| e.to_string())?;
    wr.finish().map_err(|e| e.to_string())?;
    std::fs::write(&path, out).map_err(|e| format!("Kunde inte spara {}: {e}", path.display()))?;
    Ok(path)
}

/// Neutralt tangentnamn från webbvyn till [`NamedKey`].
pub fn named_key(name: &str) -> Option<NamedKey> {
    Some(match name {
        "Enter" => NamedKey::Enter,
        "Backspace" => NamedKey::Backspace,
        "Tab" => NamedKey::Tab,
        "Escape" => NamedKey::Escape,
        "Up" => NamedKey::Up,
        "Down" => NamedKey::Down,
        "Left" => NamedKey::Left,
        "Right" => NamedKey::Right,
        "Home" => NamedKey::Home,
        "End" => NamedKey::End,
        "PageUp" => NamedKey::PageUp,
        "PageDown" => NamedKey::PageDown,
        "Insert" => NamedKey::Insert,
        "Delete" => NamedKey::Delete,
        "Shift" => NamedKey::Shift,
        "Ctrl" => NamedKey::Ctrl,
        "Alt" => NamedKey::Alt,
        "Meta" => NamedKey::Meta,
        f if f.starts_with('F') => match f[1..].parse::<u8>() {
            Ok(n @ 1..=12) => NamedKey::F(n),
            _ => return None,
        },
        _ => return None,
    })
}

/// Inmatning från webbvyn.
#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum InputEvent {
    /// Skriven text (tryck och släpp per tecken; radbrytning blir Enter).
    Text { text: String },
    Key { key: String, down: bool },
    Move { x: u16, y: u16 },
    /// 0 vänster, 1 höger, 2 mitten, 3 bakåt (X1), 4 framåt (X2).
    Button { button: u8, down: bool },
    /// Positivt = upp.
    Wheel { delta: i16 },
    /// Sätt fjärrsidans urklipp (VNC).
    Clipboard { text: String },
    /// Ctrl+Alt+Del.
    CtrlAltDel,
    /// Fysisk tangent som PC/AT set 1-scancode (RDP).
    Scancode { code: u16, ext: bool, down: bool },
}

pub fn to_remote(ev: InputEvent) -> Vec<RemoteInput> {
    match ev {
        InputEvent::Text { text } => text
            .chars()
            .filter(|c| *c != '\r')
            .flat_map(|c| {
                if c == '\n' {
                    vec![RemoteInput::Key { key: NamedKey::Enter, down: true }, RemoteInput::Key { key: NamedKey::Enter, down: false }]
                } else {
                    vec![RemoteInput::Text(c)]
                }
            })
            .collect(),
        InputEvent::Key { key, down } => named_key(&key).map(|key| vec![RemoteInput::Key { key, down }]).unwrap_or_default(),
        InputEvent::Move { x, y } => vec![RemoteInput::MouseMove { x, y }],
        InputEvent::Button { button, down } if button <= 4 => vec![RemoteInput::MouseButton { button, down }],
        InputEvent::Button { .. } => vec![],
        InputEvent::Wheel { delta } => vec![RemoteInput::Wheel { delta: delta.clamp(-10, 10) }],
        InputEvent::Clipboard { text } => vec![RemoteInput::Clipboard(text)],
        InputEvent::Scancode { code, ext, down } => vec![RemoteInput::Scancode { code, extended: ext, down }],
        InputEvent::CtrlAltDel => [NamedKey::Ctrl, NamedKey::Alt, NamedKey::Delete]
            .iter()
            .map(|k| RemoteInput::Key { key: *k, down: true })
            .chain([NamedKey::Delete, NamedKey::Alt, NamedKey::Ctrl].iter().map(|k| RemoteInput::Key { key: *k, down: false }))
            .collect(),
    }
}

impl Remotes {
    fn settings(&mut self, data_dir: &Path) -> &mut RemoteSettings {
        self.settings.get_or_insert_with(|| {
            std::fs::read_to_string(data_dir.join("remote-settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        })
    }
}

impl Controller {
    fn record_dir(&mut self) -> PathBuf {
        let dir = self.data_dir.clone();
        self.remotes.settings(&dir).record_dir.clone().unwrap_or_else(|| download_dir().join("Remotish-inspelningar"))
    }

    pub fn remote_settings(&mut self) -> RemoteSettings {
        let dir = self.data_dir.clone();
        self.remotes.settings(&dir).clone()
    }

    pub fn set_remote_settings(&mut self, s: RemoteSettings) -> Result<(), String> {
        let path = self.data_dir.join("remote-settings.json");
        std::fs::write(&path, serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?).map_err(|e| format!("Kunde inte spara {}: {e}", path.display()))?;
        self.remotes.settings = Some(s);
        Ok(())
    }

    /// Flikytans storlek (logiska pixlar), som standardupplösning för inbäddad RDP: den som
    /// webbvyn rapporterat ([`ui_view_size`]), annars uppskattad ur fönstrets storlek.
    fn default_rdp_size(&self) -> (u16, u16) {
        let reported = VIEW_SIZE.load(std::sync::atomic::Ordering::Relaxed);
        if reported != 0 {
            let (w, h) = ((reported >> 32) as f64, (reported & 0xffff_ffff) as f64);
            return ((w.clamp(640.0, 3840.0) as u16) & !7, (h.clamp(480.0, 2160.0) as u16) & !1);
        }
        let Some(win) = self.app.get_webview_window("main") else { return (1280, 800) };
        let (Ok(size), Ok(scale)) = (win.inner_size(), win.scale_factor()) else { return (1280, 800) };
        let logical = size.to_logical::<f64>(scale);
        // Aktivitetsremsa + sidopanel, flikrad + verktygsrad + statusfält.
        let w = (logical.width - 52.0 - 300.0).clamp(800.0, 3840.0) as u16 & !7;
        let h = (logical.height - 40.0 - 44.0 - 26.0).clamp(600.0, 2160.0) as u16 & !1;
        (w, h)
    }

    fn spawn_graphic(&mut self, settings: &ConnectionSettings, password: Option<String>, size: Option<(u16, u16)>, display_control: bool) -> GraphicHandle {
        match settings.protocol {
            Protocol::Vnc => remotish_session::vnc::spawn(self.runtime.handle(), settings.clone(), password),
            _ => {
                let (w, h) = size.unwrap_or_else(|| self.default_rdp_size());
                let kh = self.known_hosts.with_file_name("rdp_known_hosts");
                let options = remotish_session::rdp_helper::RdpOptions { clipboard: self.remote_settings().clipboard, display_control, ..Default::default() };
                remotish_session::rdp_helper::spawn_with(self.runtime.handle(), settings.clone(), password, &kh, w, h, options)
            }
        }
    }

    /// Startar en grafisk session (VNC, inbäddad RDP) eller mstsc i eget fönster.
    pub fn start_remote(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Result<Option<SessionId>, String> {
        if matches!(settings.protocol, Protocol::Rdp | Protocol::FreeRdp)
            && rdp_mode(&settings, remotish_session::rdp_helper::helper_path().is_some()) == RdpMode::External
        {
            let path = remotish_session::rdp::launch(&settings).map_err(|e| format!("Kunde inte starta mstsc: {e}"))?;
            let msg = if path.as_os_str().is_empty() {
                format!("Startade fjärrskrivbord till {} i eget fönster", settings.host)
            } else {
                format!("Startade fjärrskrivbord i eget fönster ({})", path.display())
            };
            self.set_status(msg);
            return Ok(None);
        }
        let handle = self.spawn_graphic(&settings, password.clone(), None, true);
        self.remotes.next += 1;
        let id = REMOTE_ID_BASE + self.remotes.next;
        let stream = Arc::new(Stream {
            fb: Mutex::new(handle.framebuffer.clone()),
            input: Mutex::new(handle.input.clone()),
            channel: Mutex::new(None),
            sent: AtomicU64::new(0),
            acked: AtomicU64::new(0),
            full: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            stats: Mutex::new(StreamStats::default()),
            thread: Mutex::new(None),
            focused: AtomicBool::new(false),
        });
        STREAMS.lock().unwrap_or_else(|e| e.into_inner()).insert(id, stream.clone());
        spawn_stream(id, stream.clone());
        self.remotes.sessions.insert(
            id,
            RemoteSession {
                title,
                status: "Ansluter…".into(),
                connected: false,
                closed: false,
                connection,
                protocol: settings.protocol,
                settings,
                password,
                events: handle.events,
                stream,
                recording: None,
                last_recording: None,
                auto_pending: false,
                size: (0, 0),
                reconnect: None,
                display_control: true,
                clip_seq: 0,
            },
        );
        self.emit_remote(id);
        Ok(Some(id))
    }

    /// Ansluter en grafisk session igen i samma flik (valfritt med ny upplösning för RDP).
    /// `password` ersätter det sparade (t.ex. efter fel lösenord). En pågående anslutning
    /// stängs först; den nya startas när den gamla avslutats (servern kan annars neka, t.ex.
    /// xrdp som återansluter till samma session).
    pub fn reconnect_remote(&mut self, id: SessionId, size: Option<(u16, u16)>, password: Option<String>) -> Result<(), String> {
        let r = self.remotes.sessions.get_mut(&id).ok_or("Sessionen finns inte")?;
        if password.is_some() {
            r.password = password;
        }
        let size = size.map(|(w, h)| (w.clamp(640, 3840) & !1, h.clamp(480, 2160) & !1));
        if let Some(rec) = r.recording.take() {
            r.last_recording = finish_recording(rec).ok();
        }
        r.connected = false;
        r.auto_pending = false;
        r.status = "Ansluter igen…".into();
        if r.closed {
            self.respawn_remote(id, size);
        } else {
            r.stream.send(RemoteInput::Close);
            r.reconnect = Some((size, Instant::now()));
        }
        self.emit_remote(id);
        Ok(())
    }

    /// Kopplar ner en grafisk session; fliken finns kvar för "Anslut igen" (trädets "Koppla från").
    pub fn disconnect_remote(&mut self, id: SessionId) -> bool {
        let Some(r) = self.remotes.sessions.get_mut(&id) else { return false };
        if r.closed {
            return false;
        }
        r.reconnect = None;
        r.stream.send(RemoteInput::Close);
        true
    }

    /// Startar en ny anslutning för sessionen (samma flik, ström och canvas).
    fn respawn_remote(&mut self, id: SessionId, size: Option<(u16, u16)>) {
        let Some(r) = self.remotes.sessions.get(&id) else { return };
        let (settings, password, display_control) = (r.settings.clone(), r.password.clone(), r.display_control);
        let handle = self.spawn_graphic(&settings, password, size, display_control);
        let Some(r) = self.remotes.sessions.get_mut(&id) else { return };
        *r.stream.fb.lock().unwrap_or_else(|e| e.into_inner()) = handle.framebuffer.clone();
        *r.stream.input.lock().unwrap_or_else(|e| e.into_inner()) = handle.input.clone();
        r.stream.full.store(true, Ordering::Relaxed);
        r.events = handle.events;
        r.closed = false;
        r.connected = false;
        r.reconnect = None;
        r.status = "Ansluter igen…".into();
    }

    pub fn remote_info(&self, id: SessionId) -> Option<SessionInfo> {
        let r = self.remotes.sessions.get(&id)?;
        Some(SessionInfo {
            id,
            kind: "remote",
            title: r.title.clone(),
            status: r.status.clone(),
            connected: r.connected,
            closed: r.closed,
            protocol: r.protocol,
            connection: r.connection,
            font_size: 0.0,
            window: None,
        })
    }

    /// Det som bara grafiska sessioner har (upplösning, inspelning).
    pub fn remote_details(&self, id: SessionId) -> Option<RemoteInfo> {
        let r = self.remotes.sessions.get(&id)?;
        Some(RemoteInfo {
            id,
            width: r.size.0,
            height: r.size.1,
            recording: r.recording.is_some(),
            recording_since: r.recording.as_ref().map(|rec| rec.started.to_rfc3339()),
            last_recording: r.last_recording.clone(),
            can_resize: r.protocol != Protocol::Vnc,
            fixed_size: r.protocol != Protocol::Vnc && r.settings.rdp.width.is_some() && r.settings.rdp.height.is_some(),
        })
    }

    /// Skickar sessionens allmänna och grafiska tillstånd till webbvyn.
    fn emit_remote(&self, id: SessionId) {
        self.emit_session(id);
        if let Some(info) = self.remote_details(id) {
            let _ = self.app.emit("remote-info", info);
        }
    }

    pub fn close_remote(&mut self, id: SessionId) {
        let Some(mut r) = self.remotes.sessions.remove(&id) else { return };
        r.stream.send(RemoteInput::Close);
        r.stream.stop.store(true, Ordering::Relaxed);
        r.stream.wake();
        STREAMS.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        if let Some(rec) = r.recording.take() {
            match finish_recording(rec) {
                Ok(p) => self.set_status(format!("Inspelning sparad: {}", p.display())),
                Err(e) => self.set_status(format!("Inspelningen kunde inte sparas: {e}")),
            }
        }
    }

    pub fn toggle_recording(&mut self, id: SessionId) -> Result<Option<PathBuf>, String> {
        let dir = self.record_dir();
        let may_record = self.guard().may_record();
        let r = self.remotes.sessions.get_mut(&id).ok_or("Sessionen finns inte")?;
        let result = match r.recording.take() {
            Some(rec) => {
                let p = finish_recording(rec)?;
                r.last_recording = Some(p.clone());
                self.set_status(format!("Inspelning sparad: {}", p.display()));
                Ok(Some(p))
            }
            None => {
                if !r.connected {
                    return Err("Sessionen är inte ansluten".into());
                }
                // Inspelning kräver den globala behörigheten `RecordVideos`. Att stoppa
                // en pågående inspelning går alltid.
                if !may_record {
                    return Err("Behörighet saknas: du får inte spela in sessioner (kräver behörigheten RecordVideos).".into());
                }
                let (rec, path) = start_recording(r.stream.framebuffer(), &dir, &r.title)?;
                r.recording = Some(rec);
                self.set_status(format!("Spelar in till {}", path.display()));
                Ok(None)
            }
        };
        self.emit_remote(id);
        result
    }

    /// Fliken har ändrat storlek i läget "Anpassa": begär motsvarande skrivbordsstorlek.
    /// RDP med fast upplösning i anslutningen påverkas inte.
    pub fn resize_remote(&mut self, id: SessionId, width: u16, height: u16, scale: u16) -> Result<(), String> {
        let r = self.remotes.sessions.get_mut(&id).ok_or("Sessionen finns inte")?;
        let fixed = r.protocol != Protocol::Vnc && r.settings.rdp.width.is_some() && r.settings.rdp.height.is_some();
        if fixed || !r.connected || r.reconnect.is_some() {
            return Ok(());
        }
        let (w, h) = (width.clamp(200, 8192) & !1, height.clamp(200, 8192));
        if (w, h) == r.size {
            return Ok(());
        }
        r.stream.stats.lock().unwrap_or_else(|e| e.into_inner()).resizes += 1;
        if r.protocol == Protocol::Vnc || r.display_control {
            r.stream.send(RemoteInput::Resize { width: w, height: h, scale: scale.clamp(100, 500) });
            Ok(())
        } else {
            // Servern klarar inte storleksbyte under sessionen: anslut om i den nya storleken.
            r.stream.stats.lock().unwrap_or_else(|e| e.into_inner()).resize_reconnects += 1;
            self.reconnect_remote(id, Some((w, h)), None)
        }
    }

    pub fn remote_screenshot(&mut self, id: SessionId) -> Result<PathBuf, String> {
        let r = self.remotes.sessions.get(&id).ok_or("Sessionen finns inte")?;
        let fb = r.stream.framebuffer();
        let frame = fb.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let path = save_screenshot(&frame, &download_dir().join("Remotish-skärmbilder"), &r.title)?;
        self.set_status(format!("Skärmbild sparad: {}", path.display()));
        Ok(path)
    }

    /// Hämtar händelser från de grafiska sessionerna. Anropas av pumptråden.
    pub fn remote_pump(&mut self) {
        let mut changed = Vec::new();
        let mut status = Vec::new();
        let mut respawn = Vec::new();
        let mut resize_reconnect = Vec::new();
        // Användaren loggade ut ur Windows i sessionen: fliken stängs (frånkopplingar ligger kvar).
        let mut logged_off = Vec::new();
        let settings = if self.remotes.sessions.is_empty() { RemoteSettings::default() } else { self.remote_settings() };
        // Automatisk inspelning är i Remotish ett eget val (inte miljöns administrativa
        // AutoRecordingSettings) och räknas därför som inspelning: den kräver `RecordVideos`.
        let auto = !self.remotes.sessions.is_empty() && settings.auto_record && self.guard().may_record();
        let share_clipboard = settings.clipboard;
        let dir = if auto { Some(self.record_dir()) } else { None };
        let record_dir = if self.remotes.sessions.values().any(|r| r.recording.is_some()) { self.record_dir() } else { PathBuf::new() };
        for (id, r) in self.remotes.sessions.iter_mut() {
            let mut any = false;
            while let Ok(ev) = r.events.try_recv() {
                any = true;
                match ev {
                    SessionEvent::Status(s) => r.status = s,
                    SessionEvent::Connected => {
                        r.connected = true;
                        r.status = "Ansluten".into();
                        r.auto_pending = auto;
                    }
                    SessionEvent::Closed(err) => {
                        r.closed = true;
                        r.connected = false;
                        r.status = match err {
                            Some(e) => format!("Frånkopplad: {e}"),
                            None => "Frånkopplad".into(),
                        };
                        if let Some(rec) = r.recording.take() {
                            match finish_recording(rec) {
                                Ok(p) => {
                                    status.push(format!("Inspelning sparad: {}", p.display()));
                                    r.last_recording = Some(p);
                                }
                                Err(e) => status.push(format!("Inspelningen kunde inte sparas: {e}")),
                            }
                        }
                    }
                    SessionEvent::RemoteClipboard(text) => {
                        // Fjärrsidan kopierade: lägg texten i Windows urklipp (som mstsc).
                        if share_clipboard {
                            match local_clipboard::set_text(&to_crlf(&text)) {
                                Ok(()) => {
                                    // Erbjud inte tillbaka samma text till samma session.
                                    r.clip_seq = local_clipboard::seq();
                                    r.stream.stats.lock().unwrap_or_else(|e| e.into_inner()).clipboard_in += 1;
                                }
                                Err(e) => status.push(format!("Kunde inte sätta urklipp: {e}")),
                            }
                        }
                    }
                    SessionEvent::ResizeUnsupported(w, h) => {
                        // RDP-servern kan inte byta storlek under sessionen: anslut om i stället
                        // (och försök inte med Display Control igen i den här fliken).
                        if r.protocol != Protocol::Vnc && r.display_control {
                            r.display_control = false;
                            resize_reconnect.push((*id, w, h));
                        }
                    }
                    SessionEvent::LoggedOff => logged_off.push(*id),
                    SessionEvent::Data(_) => {}
                }
            }
            let size = {
                let fb = r.stream.framebuffer();
                let f = fb.lock().unwrap_or_else(|e| e.into_inner());
                (f.width, f.height)
            };
            if size != r.size {
                // Ny upplösning under inspelning: AVI-filen har fast storlek, så inspelningen
                // fortsätter i en ny fil med den nya storleken.
                if r.size.0 > 0
                    && size.0 > 0
                    && let Some(rec) = r.recording.take()
                {
                    match finish_recording(rec) {
                        Ok(p) => {
                            status.push(format!("Inspelning sparad: {}", p.display()));
                            r.last_recording = Some(p);
                        }
                        Err(e) => status.push(format!("Inspelningen kunde inte sparas: {e}")),
                    }
                    let dir = dir.clone().unwrap_or_else(|| record_dir.clone());
                    match start_recording(r.stream.framebuffer(), &dir, &r.title) {
                        Ok((rec, path)) => {
                            r.recording = Some(rec);
                            status.push(format!("Ny upplösning {}×{}: spelar in till {}", size.0, size.1, path.display()));
                        }
                        Err(e) => status.push(e),
                    }
                }
                r.size = size;
                any = true;
            }
            if let Some(dir) = &dir
                && r.connected
                && r.auto_pending
                && r.recording.is_none()
                && size.0 > 0
            {
                r.auto_pending = false;
                match start_recording(r.stream.framebuffer(), dir, &r.title) {
                    Ok((rec, path)) => {
                        r.recording = Some(rec);
                        status.push(format!("Spelar in automatiskt till {}", path.display()));
                    }
                    Err(e) => status.push(e),
                }
                any = true;
            }
            // Den gamla anslutningen har stängts (eller svarar inte): starta den nya.
            if let Some((size, at)) = r.reconnect
                && (r.closed || at.elapsed() > Duration::from_secs(3))
            {
                respawn.push((*id, size));
            }
            if any {
                changed.push(*id);
            }
        }
        for id in logged_off {
            let title = self.remotes.sessions.get(&id).map(|r| r.title.clone()).unwrap_or_default();
            self.close_session(id);
            let _ = self.app.emit("session-closed", id);
            status.push(format!("{title}: utloggad, fliken stängdes"));
        }
        for (id, size) in respawn {
            self.respawn_remote(id, size);
            changed.push(id);
        }
        for (id, w, h) in resize_reconnect {
            if let Some(r) = self.remotes.sessions.get(&id) {
                r.stream.stats.lock().unwrap_or_else(|e| e.into_inner()).resize_reconnects += 1;
            }
            if let Err(e) = self.reconnect_remote(id, Some((w, h)), None) {
                status.push(e);
            }
            changed.push(id);
        }
        if share_clipboard {
            self.offer_clipboard();
        }
        for s in status {
            self.set_status(s);
        }
        for id in changed {
            self.emit_remote(id);
        }
    }

    /// Erbjuder Windows urklipp den anslutna session som har fokus, om urklippet ändrats sedan
    /// sessionen senast fick det (eller satte det själv). Kopierade filer och mappar går till
    /// RDP-sessioner (servern hämtar innehållet när användaren klistrar in), annars text.
    fn offer_clipboard(&mut self) {
        if self.remotes.clip_checked.is_some_and(|t| t.elapsed() < CLIPBOARD_POLL) {
            return;
        }
        self.remotes.clip_checked = Some(Instant::now());
        let seq = local_clipboard::seq();
        let mut text = None;
        let mut files = None;
        for r in self.remotes.sessions.values_mut() {
            if !r.connected || r.clip_seq == seq || !r.stream.focused.load(Ordering::Relaxed) {
                continue;
            }
            r.clip_seq = seq;
            if r.protocol != Protocol::Vnc
                && let Some(f) = files.get_or_insert_with(local_clipboard::files).clone()
            {
                r.stream.stats.lock().unwrap_or_else(|e| e.into_inner()).clipboard_out += 1;
                r.stream.send(RemoteInput::ClipboardFiles(f));
                continue;
            }
            let Some(t) = text.get_or_insert_with(local_clipboard::text).clone().filter(|t| !t.is_empty()) else { continue };
            // VNC (X11) använder LF som radslut.
            let t = if r.protocol == Protocol::Vnc { t.replace("\r\n", "\n") } else { t };
            r.stream.stats.lock().unwrap_or_else(|e| e.into_inner()).clipboard_out += 1;
            r.stream.send(RemoteInput::Clipboard(t));
        }
    }
}

// ---------- kommandon ----------

use crate::commands::Shared;
use tauri::State;

type R<T> = Result<T, String>;

/// Kopplar webbvyns canvas till sessionens bildflöde. Nästa meddelande innehåller hela bilden.
#[tauri::command]
pub fn remote_attach(id: SessionId, channel: Channel<InvokeResponseBody>) -> R<()> {
    let s = stream(id).ok_or("Sessionen finns inte")?;
    *s.channel.lock().unwrap_or_else(|e| e.into_inner()) = Some(channel);
    s.acked.store(s.sent.load(Ordering::Relaxed), Ordering::Relaxed);
    s.full.store(true, Ordering::Relaxed);
    s.wake();
    Ok(())
}

/// Skickar hela bilden igen (vyn ritar om; används även för att mäta bildflödet).
#[tauri::command]
pub fn remote_refresh(id: SessionId) -> R<()> {
    let s = stream(id).ok_or("Sessionen finns inte")?;
    s.full.store(true, Ordering::Relaxed);
    s.wake();
    Ok(())
}

#[tauri::command]
pub fn remote_detach(id: SessionId) {
    if let Some(s) = stream(id) {
        *s.channel.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Webbvyn har ritat meddelandet `seq`.
#[tauri::command]
pub fn remote_ack(id: SessionId, seq: u64) {
    if let Some(s) = stream(id) {
        s.acked.fetch_max(seq, Ordering::Relaxed);
        s.stats.lock().unwrap_or_else(|e| e.into_inner()).acked += 1;
        s.wake();
    }
}

#[tauri::command]
pub fn remote_input(id: SessionId, events: Vec<InputEvent>) {
    if let Some(s) = stream(id) {
        s.stats.lock().unwrap_or_else(|e| e.into_inner()).inputs += events.len() as u64;
        for ev in events {
            for i in to_remote(ev) {
                s.send(i);
            }
        }
    }
}

/// Canvasen fick eller tappade fokus. Med fokus erbjuds Windows urklipp fjärrsidan direkt.
#[tauri::command]
pub fn remote_focus(state: State<Shared>, id: SessionId, focused: bool) {
    if let Some(s) = stream(id) {
        s.focused.store(focused, Ordering::Relaxed);
    }
    if focused {
        let mut c = state.lock();
        c.remotes.clip_checked = None;
        if c.remote_settings().clipboard {
            c.offer_clipboard();
        }
    }
}

/// Flikens yta ändrades i läget "Anpassa" (bredd och höjd i fjärrpixlar, skalning i procent).
#[tauri::command]
pub fn remote_resize(state: State<Shared>, id: SessionId, width: u16, height: u16, scale: Option<u16>) -> R<()> {
    state.lock().resize_remote(id, width, height, scale.unwrap_or(100))
}

#[tauri::command]
pub fn remote_get_info(state: State<Shared>, id: SessionId) -> R<RemoteInfo> {
    state.lock().remote_details(id).ok_or_else(|| "Sessionen finns inte".into())
}

#[tauri::command]
pub fn remote_stats(id: SessionId) -> R<StreamStats> {
    let s = stream(id).ok_or("Sessionen finns inte")?;
    Ok(s.stats.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

/// Antal pixlar som inte är svarta i backendens bildbuffert (för tester och felsökning).
#[tauri::command]
pub fn remote_fb_info(id: SessionId) -> R<(u16, u16, usize, u64)> {
    let s = stream(id).ok_or("Sessionen finns inte")?;
    let fb = s.framebuffer();
    let f = fb.lock().unwrap_or_else(|e| e.into_inner());
    Ok((f.width, f.height, f.non_black_pixels(), f.generation))
}

#[tauri::command]
pub fn remote_reconnect(state: State<Shared>, id: SessionId, width: Option<u16>, height: Option<u16>, password: Option<String>) -> R<()> {
    state.lock().reconnect_remote(id, width.zip(height), password)
}

/// Startar eller stoppar inspelning. Returnerar filen när en inspelning stoppats.
#[tauri::command]
pub fn remote_record(state: State<Shared>, id: SessionId) -> R<Option<PathBuf>> {
    state.lock().toggle_recording(id)
}

#[tauri::command]
pub fn remote_screenshot(state: State<Shared>, id: SessionId) -> R<PathBuf> {
    state.lock().remote_screenshot(id)
}

#[tauri::command]
pub fn remote_settings_get(state: State<Shared>) -> RemoteSettings {
    state.lock().remote_settings()
}

#[tauri::command]
pub fn remote_settings_set(state: State<Shared>, settings: RemoteSettings) -> R<()> {
    state.lock().set_remote_settings(settings)
}

/// Helskärm för huvudfönstret (webbvyn döljer samtidigt sitt eget ramverk).
#[tauri::command]
pub fn window_fullscreen(window: tauri::WebviewWindow, on: bool) -> R<()> {
    // Helhetstesterna kör fönstret utanför skärmen: där får helskärm inte ta över användarens
    // skärm. Vyn går ändå till helskärm i webbvyn (document.fullscreenElement).
    if std::env::var_os("REMOTISH_BACKGROUND_WINDOW").is_some_and(|v| v == "1") {
        return Ok(());
    }
    window.set_fullscreen(on).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::settings::RdpSettings;

    fn rdp(external: bool) -> ConnectionSettings {
        ConnectionSettings {
            protocol: Protocol::Rdp,
            host: "srv01.example.local".into(),
            port: Some(3390),
            username: Some("thomas".into()),
            rdp: RdpSettings { external_client: external, width: Some(1600), height: Some(900), admin_console: true, ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn rdp_mode_falls_back_to_mstsc() {
        assert_eq!(rdp_mode(&rdp(false), true), RdpMode::Embedded);
        assert_eq!(rdp_mode(&rdp(true), true), RdpMode::External);
        assert_eq!(rdp_mode(&rdp(false), false), RdpMode::External, "utan hjälpprocessen används mstsc");
    }

    /// Den externa vägen: mstsc får rätt kommandorad (startas inte i testet).
    #[test]
    fn mstsc_arguments() {
        let s = rdp(true);
        assert!(!remotish_session::rdp::needs_rdp_file(&s));
        assert_eq!(remotish_session::rdp::mstsc_args(&s), vec!["/v:srv01.example.local:3390", "/w:1600", "/h:900", "/admin"]);
        let mut full = rdp(true);
        full.rdp.fullscreen = true;
        full.rdp.admin_console = false;
        full.port = None;
        full.host = "fe80::1".into();
        assert_eq!(remotish_session::rdp::mstsc_args(&full), vec!["/v:[fe80::1]:3389", "/f"]);
        // Gateway kräver en .rdp-fil (utan lösenord).
        let mut gw = rdp(true);
        gw.rdp.gateway = Some("gw.example.local".into());
        assert!(remotish_session::rdp::needs_rdp_file(&gw));
        let file = remotish_session::rdp::rdp_file(&gw);
        assert!(file.contains("full address:s:srv01.example.local:3390"));
        assert!(file.contains("gatewayhostname:s:gw.example.local"));
        assert!(!file.to_lowercase().contains("password"));
    }

    #[test]
    fn key_names() {
        assert_eq!(named_key("F12"), Some(NamedKey::F(12)));
        assert_eq!(named_key("F13"), None);
        assert_eq!(named_key("Meta"), Some(NamedKey::Meta));
        assert_eq!(named_key("a"), None);
    }

    #[test]
    fn input_translation() {
        let cad = to_remote(InputEvent::CtrlAltDel);
        assert_eq!(cad.len(), 6);
        assert_eq!(cad[2], RemoteInput::Key { key: NamedKey::Delete, down: true });
        assert_eq!(cad[5], RemoteInput::Key { key: NamedKey::Ctrl, down: false });
        let t = to_remote(InputEvent::Text { text: "a\r\nb".into() });
        assert_eq!(t, vec![RemoteInput::Text('a'), RemoteInput::Key { key: NamedKey::Enter, down: true }, RemoteInput::Key { key: NamedKey::Enter, down: false }, RemoteInput::Text('b')]);
        let ev: Vec<InputEvent> = serde_json::from_str(r#"[{"t":"move","x":3,"y":4},{"t":"button","button":0,"down":true},{"t":"key","key":"Ctrl","down":true},{"t":"ctrlAltDel"},{"t":"scancode","code":29,"ext":true,"down":false}]"#).unwrap();
        assert_eq!(ev.len(), 5);
        let sc = ev.into_iter().last().map(to_remote).unwrap();
        assert_eq!(sc, vec![RemoteInput::Scancode { code: 0x1d, extended: true, down: false }]);
        // Bakåt/framåt-knapparna går fram oförändrade; okända knappar släpps.
        assert_eq!(to_remote(InputEvent::Button { button: 3, down: true }), vec![RemoteInput::MouseButton { button: 3, down: true }]);
        assert_eq!(to_remote(InputEvent::Button { button: 4, down: false }), vec![RemoteInput::MouseButton { button: 4, down: false }]);
        assert!(to_remote(InputEvent::Button { button: 7, down: true }).is_empty());
    }

    #[test]
    fn clipboard_line_endings_and_settings() {
        assert_eq!(to_crlf("a\nb\r\nc"), "a\r\nb\r\nc");
        // Urklipp är på som standard, även i en äldre inställningsfil utan fältet.
        let old: RemoteSettings = serde_json::from_str(r#"{"autoRecord":true}"#).unwrap();
        assert!(old.auto_record && old.clipboard);
        assert!(RemoteSettings::default().clipboard);
    }

    #[test]
    fn large_regions_split_into_strips() {
        assert_eq!(split_strips((0, 0, 100, 100)), vec![(0, 0, 100, 100)]);
        let strips = split_strips((10, 20, 1920, 1080));
        assert_eq!(strips, vec![(10, 20, 1920, 270), (10, 290, 1920, 270), (10, 560, 1920, 270), (10, 830, 1920, 270)]);
        let odd = split_strips((0, 0, 1000, 1001));
        assert_eq!(odd.iter().map(|r| r.3 as u32).sum::<u32>(), 1001);
    }

    #[test]
    fn pointer_message_layout() {
        assert_eq!(pointer_message(&RemotePointer::Default), [0x50, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(pointer_message(&RemotePointer::Hidden)[2], 1);
        let m = pointer_message(&RemotePointer::Bitmap { width: 2, height: 1, hotspot_x: 1, hotspot_y: 0, rgba: vec![255, 0, 0, 128, 0, 0, 0, 0] });
        assert_eq!(&m[..12], &[0x50, 1, 2, 0, 2, 0, 1, 0, 1, 0, 0, 0]);
        let dec = png::Decoder::new(std::io::Cursor::new(&m[12..]));
        let mut r = dec.read_info().expect("png");
        let mut buf = vec![0; r.output_buffer_size().expect("storlek")];
        r.next_frame(&mut buf).expect("ruta");
        assert_eq!(buf, [255, 0, 0, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn frame_message_layout() {
        let m = frame_message(7, (1920, 1080), &[((10, 20, 2, 1), ENC_RAW, vec![1, 2, 3, 4, 5, 6, 7, 8])]);
        assert_eq!(&m[..12], &[0x52, 1, 0x80, 7, 0x38, 4, 1, 0, 7, 0, 0, 0]);
        assert_eq!(&m[12..28], &[10, 0, 20, 0, 2, 0, 1, 0, 0, 0, 0, 0, 8, 0, 0, 0]);
        assert_eq!(m.len(), 12 + 16 + 8);
    }

    /// Kodningen är förlustfri och snabb nog för 1080p (mäts även i helhetstesterna).
    #[test]
    fn png_roundtrip_and_speed() {
        let (w, h) = (1920u16, 1080u16);
        let mut f = Framebuffer::default();
        f.resize(w, h);
        // Skrivbordslik bild: toning, fält och "text".
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = (y * w as usize + x) * 4;
                let text = (y % 18 < 12) && (x % 9 < 6) && ((x / 9 + y / 18) % 3 != 0) && x > 200;
                let px = if text { [20, 20, 20] } else if x < 200 { [30, 40, 60] } else { [(x / 8) as u8, (y / 5) as u8, 180] };
                f.rgba[i..i + 4].copy_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        let t = Instant::now();
        let r = copy_region(&f, (0, 0, w, h));
        let rgb = r.rgb();
        let png = encode_png_rgb(&rgb, w, h);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let dec = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut buf).unwrap();
        assert_eq!(buf, rgb, "PNG ska vara förlustfri");
        eprintln!("1080p PNG: {ms:.1} ms, {} KB", png.len() / 1024);
        assert!(png.len() < 1_500_000, "{} byte", png.len());
    }
}

/// Den grafiska flikens yta (bredd << 32 | höjd, logiska pixlar), som webbvyn rapporterar när
/// huvudytan ändrar storlek (t.ex. när sidopanelen döljs). 0 = inte rapporterad.
static VIEW_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Webbvyn rapporterar ytan som en grafisk session får (flikytan under flikraden och
/// verktygsraden), så att en ny RDP-session får rätt upplösning direkt.
#[tauri::command]
pub fn ui_view_size(width: f64, height: f64) {
    if width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0 {
        let v = ((width.round() as u64) << 32) | (height.round() as u64 & 0xffff_ffff);
        VIEW_SIZE.store(v, std::sync::atomic::Ordering::Relaxed);
    }
}
