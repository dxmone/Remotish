//! Inbäddad RDP via hjälpprocessen `remotish-rdp` (IronRDP, se `tools/remotish-rdp`).
//!
//! Hjälpprocessen körs separat eftersom IronRDP och russh låser oförenliga förhandsversioner av
//! samma kryptobibliotek. Den isolerar också RDP-protokollet: en krasch där fäller inte appen.
//!
//! Protokoll (båda riktningarna `[u8 typ][u32 LE längd][data]`, efter en inledande JSON-rad på stdin):
//! - ut: 1 Status(text), 2 Connected(w,h), 3 Rect(x,y,w,h,RGBA), 4 Closed(fel eller tomt), 5 DesktopResize(w,h),
//!   6 Clipboard(UTF-8), 7 ResizeUnsupported(w,h), 8 Pointer(0 standard | 1 dold | 2 b,h,hx,hy,RGBA),
//!   9 LoggedOff, 10 FrameEnd (en omgång Rect/Pointer är komplett: bilden kan skickas vidare)
//! - in: 1 Key(scancode,extended,down), 2 MouseMove(x,y), 3 MouseButton(knapp 0–4: vänster, höger, mitten, bakåt, framåt; down), 4 Wheel(delta,horisontell),
//!   5 Unicode(kodpunkt,down), 6 Resize(w,h,skalning), 7 Clipboard(UTF-8),
//!   8 ClipboardFiles(UTF-8-sökvägar åtskilda av NUL), 9 Close

use crate::SessionEvent;
use crate::graphic::{Framebuffer, GraphicHandle, RemoteInput, RemotePointer};
use remotish_core::ConnectionSettings;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// Hittar `remotish-rdp.exe`: `REMOTISH_RDP_HELPER`, bredvid appen, eller i utvecklingsträdet.
pub fn helper_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("REMOTISH_RDP_HELPER").map(PathBuf::from).filter(|p| p.exists()) {
        return Some(p);
    }
    let exe_name = if cfg!(windows) { "remotish-rdp.exe" } else { "remotish-rdp" };
    let current = std::env::current_exe().ok()?;
    let mut dir = current.parent();
    if let Some(d) = dir {
        let beside = d.join(exe_name);
        if beside.exists() {
            return Some(beside);
        }
    }
    // Utveckling: gå uppåt till repots rot och leta i tools/remotish-rdp/target.
    while let Some(d) = dir {
        for profile in ["release", "debug"] {
            let p = d.join("tools").join("remotish-rdp").join("target").join(profile).join(exe_name);
            if p.exists() {
                return Some(p);
            }
        }
        dir = d.parent();
    }
    None
}

pub fn encode_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + payload.len());
    v.push(kind);
    v.extend((payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).await?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > 64 * 1024 * 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "för stor ram från RDP-processen"));
    }
    let mut data = vec![0u8; len];
    r.read_exact(&mut data).await?;
    Ok((head[0], data))
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn key_frame(code: u16, extended: bool, down: bool) -> Vec<u8> {
    let c = code.to_le_bytes();
    encode_frame(1, &[c[0], c[1], u8::from(extended), u8::from(down)])
}

/// Val för en inbäddad RDP-session utöver anslutningsinställningarna.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpOptions {
    /// Tangentbordslayout (KLID) som servern ska tolka scancodes med; standard är Windows aktiva.
    pub keyboard_layout: u32,
    /// Dela urklipp (CLIPRDR).
    pub clipboard: bool,
    /// Försök byta storlek med Display Control. Av när servern redan visat att den inte klarar det,
    /// så att storleksbyte direkt blir en ny anslutning.
    pub display_control: bool,
}

impl Default for RdpOptions {
    fn default() -> Self {
        Self { keyboard_layout: keyboard_layout(), clipboard: true, display_control: true }
    }
}

/// KLID för en HKL från `GetKeyboardLayout`: övre ordet är layouten (t.ex. 0x041D svenska); börjar
/// det på 0xF är det en variant som inte går att översätta här, och då används språket (nedre ordet).
pub fn klid_from_hkl(hkl: usize) -> u32 {
    let device = ((hkl >> 16) & 0xFFFF) as u32;
    let lang = (hkl & 0xFFFF) as u32;
    if device == 0 || device & 0xF000 == 0xF000 { lang } else { device }
}

/// Windows aktiva tangentbordslayout (0 = låt servern välja).
#[cfg(windows)]
pub fn keyboard_layout() -> u32 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetKeyboardLayout(thread: u32) -> usize;
    }
    // SAFETY: GetKeyboardLayout har inga förvillkor; 0 betyder den egna tråden.
    klid_from_hkl(unsafe { GetKeyboardLayout(0) })
}

#[cfg(not(windows))]
pub fn keyboard_layout() -> u32 {
    0
}

/// Översätter en neutral inmatning till hjälpprocessens ramar.
pub fn input_frames(input: &RemoteInput) -> Vec<Vec<u8>> {
    match input {
        RemoteInput::Text(c) => {
            let cp = (*c as u32).to_le_bytes();
            vec![encode_frame(5, &[cp[0], cp[1], cp[2], cp[3], 1]), encode_frame(5, &[cp[0], cp[1], cp[2], cp[3], 0])]
        }
        RemoteInput::Key { key, down } => {
            let (code, ext) = key.scancode();
            vec![key_frame(code, ext, *down)]
        }
        RemoteInput::Scancode { code, extended, down } => vec![key_frame(*code, *extended, *down)],
        RemoteInput::Resize { width, height, scale } => {
            let mut p = width.to_le_bytes().to_vec();
            p.extend(height.to_le_bytes());
            p.extend(scale.to_le_bytes());
            vec![encode_frame(6, &p)]
        }
        RemoteInput::MouseMove { x, y } => {
            let (x, y) = (x.to_le_bytes(), y.to_le_bytes());
            vec![encode_frame(2, &[x[0], x[1], y[0], y[1]])]
        }
        RemoteInput::MouseButton { button, down } => vec![encode_frame(3, &[*button, u8::from(*down)])],
        RemoteInput::Wheel { delta } => {
            let d = (delta * 120).to_le_bytes();
            vec![encode_frame(4, &[d[0], d[1], 0])]
        }
        RemoteInput::Clipboard(text) => vec![encode_frame(7, text.as_bytes())],
        RemoteInput::ClipboardFiles(paths) => vec![encode_frame(8, paths.join("\0").as_bytes())],
        RemoteInput::Close => vec![encode_frame(9, &[])],
    }
}

/// Startar en inbäddad RDP-session.
pub fn spawn(
    runtime: &tokio::runtime::Handle,
    settings: ConnectionSettings,
    password: Option<String>,
    known_hosts: &Path,
    width: u16,
    height: u16,
) -> GraphicHandle {
    spawn_with(runtime, settings, password, known_hosts, width, height, RdpOptions::default())
}

/// Som [`spawn`], med egna [`RdpOptions`].
pub fn spawn_with(
    runtime: &tokio::runtime::Handle,
    settings: ConnectionSettings,
    password: Option<String>,
    known_hosts: &Path,
    width: u16,
    height: u16,
    options: RdpOptions,
) -> GraphicHandle {
    let framebuffer = Arc::new(Mutex::new(Framebuffer::default()));
    let (input_tx, mut input_rx) = unbounded_channel::<RemoteInput>();
    let (ev_tx, ev_rx) = unbounded_channel();
    let fb = framebuffer.clone();
    let known_hosts = known_hosts.to_path_buf();
    runtime.spawn(async move {
        let events = ev_tx.clone();
        let result = async {
            let exe = helper_path().ok_or("RDP-komponenten (remotish-rdp.exe) hittades inte")?;
            // Felsökning: REMOTISH_RDP_STDERR=fil samlar hjälpprocessens logg (nivå: REMOTISH_RDP_LOG).
            let stderr = std::env::var_os("REMOTISH_RDP_STDERR")
                .and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok())
                .map_or_else(Stdio::null, Stdio::from);
            let mut command = tokio::process::Command::new(&exe);
            // Hjälpprocessen är ett konsolprogram som bara pratar över rör: inget konsolfönster.
            #[cfg(windows)]
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(stderr)
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| format!("Kunde inte starta {}: {e}", exe.display()))?;
            let mut stdin = child.stdin.take().ok_or("ingen stdin")?;
            let mut stdout = child.stdout.take().ok_or("ingen stdout")?;
            let config = serde_json::json!({
                "host": settings.host,
                "port": settings.effective_port().unwrap_or(3389),
                "username": settings.username.clone().unwrap_or_default(),
                "domain": settings.domain,
                "password": password.unwrap_or_default(),
                "width": settings.rdp.width.map(|w| w as u16).unwrap_or(width),
                "height": settings.rdp.height.map(|h| h as u16).unwrap_or(height),
                "known_hosts": known_hosts,
                "keyboard_layout": options.keyboard_layout,
                "clipboard": options.clipboard,
                "display_control": options.display_control,
                // Enkel inloggning (SSO): utan lösenord loggar hjälpprocessen in med Windows-kontot.
                "sso": settings.sso,
            });
            stdin.write_all(format!("{config}\n").as_bytes()).await.map_err(|e| e.to_string())?;
            stdin.flush().await.map_err(|e| e.to_string())?;
            let res = pump(&mut stdout, &mut stdin, &mut input_rx, &fb, &ev_tx).await;
            let _ = child.wait().await;
            res
        }
        .await;
        let _ = events.send(SessionEvent::Closed(result.err()));
    });
    GraphicHandle { framebuffer, input: input_tx, events: ev_rx }
}

async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    out: &mut R,
    inp: &mut W,
    input: &mut tokio::sync::mpsc::UnboundedReceiver<RemoteInput>,
    fb: &Arc<Mutex<Framebuffer>>,
    events: &UnboundedSender<SessionEvent>,
) -> Result<(), String> {
    // Läsning och skrivning är två egna futures som lever hela sessionen. (`read_frame` får inte
    // avbrytas mitt i en ram, vilket ett `select!` per varv gjorde när inmatning kom samtidigt
    // som en stor bildram lästes: halvlästa byte försvann och ramflödet hamnade ur fas.)
    let writer = async {
        loop {
            // Stängd kanal (sessionen släppt) = stäng; sedan avgör läsningen när det är klart.
            let Some(i) = input.recv().await else {
                let _ = inp.write_all(&encode_frame(9, &[])).await;
                let _ = inp.flush().await;
                return std::future::pending::<Result<(), String>>().await;
            };
            for f in input_frames(&i) {
                if inp.write_all(&f).await.is_err() {
                    return Ok(());
                }
            }
            let _ = inp.flush().await;
        }
    };
    let reader = async {
        loop {
            let (kind, data) = read_frame(out).await.map_err(|_| "RDP-komponenten avslutades oväntat".to_string())?;
            match kind {
                1 => { let _ = events.send(SessionEvent::Status(String::from_utf8_lossy(&data).into_owned())); }
                2 | 5 if data.len() >= 4 => {
                    let (w, h) = (u16le(&data, 0), u16le(&data, 2));
                    fb.lock().unwrap().resize(w, h);
                    if kind == 2 {
                        let _ = events.send(SessionEvent::Connected);
                    }
                }
                3 if data.len() >= 8 => {
                    let (x, y, w, h) = (u16le(&data, 0), u16le(&data, 2), u16le(&data, 4), u16le(&data, 6));
                    fb.lock().unwrap().blit(x, y, w, h, &data[8..]);
                }
                4 => {
                    let msg = String::from_utf8_lossy(&data).into_owned();
                    return if msg.is_empty() { Ok(()) } else { Err(msg) };
                }
                6 => { let _ = events.send(SessionEvent::RemoteClipboard(String::from_utf8_lossy(&data).into_owned())); }
                7 if data.len() >= 4 => { let _ = events.send(SessionEvent::ResizeUnsupported(u16le(&data, 0), u16le(&data, 2))); }
                9 => { let _ = events.send(SessionEvent::LoggedOff); }
                8 => {
                    if let Some(p) = RemotePointer::decode(&data) {
                        fb.lock().unwrap().set_pointer(p);
                    }
                }
                10 => fb.lock().unwrap().wake(),
                _ => {}
            }
        }
    };
    tokio::select! {
        r = reader => r,
        w = writer => w,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphic::NamedKey;

    #[test]
    fn input_encoding() {
        assert_eq!(input_frames(&RemoteInput::Key { key: NamedKey::Up, down: true }), vec![vec![1, 4, 0, 0, 0, 0x48, 0, 1, 1]]);
        assert_eq!(input_frames(&RemoteInput::MouseMove { x: 300, y: 2 }), vec![vec![2, 4, 0, 0, 0, 0x2c, 1, 2, 0]]);
        assert_eq!(input_frames(&RemoteInput::Text('å')).len(), 2);
        assert_eq!(input_frames(&RemoteInput::Close), vec![vec![9, 0, 0, 0, 0]]);
        assert_eq!(input_frames(&RemoteInput::Scancode { code: 0x1d, extended: true, down: false }), vec![vec![1, 4, 0, 0, 0, 0x1d, 0, 1, 0]]);
        assert_eq!(
            input_frames(&RemoteInput::Resize { width: 1600, height: 900, scale: 125 }),
            vec![vec![6, 6, 0, 0, 0, 0x40, 6, 0x84, 3, 125, 0]]
        );
        assert_eq!(input_frames(&RemoteInput::Clipboard("å".into())), vec![vec![7, 2, 0, 0, 0, 0xc3, 0xa5]]);
        assert_eq!(input_frames(&RemoteInput::ClipboardFiles(vec!["C:\\a".into(), "b".into()])), vec![vec![8, 6, 0, 0, 0, b'C', b':', b'\\', b'a', 0, b'b']]);
    }

    /// Inmatning medan en stor bildram läses i omgångar får inte tappa byte ur ramflödet.
    #[tokio::test]
    async fn input_during_partial_frame_keeps_frames_in_sync() {
        let (mut helper_out, mut app_in) = tokio::io::duplex(1 << 10);
        let (mut app_out, mut helper_in) = tokio::io::duplex(1 << 16);
        let fb = Arc::new(Mutex::new(Framebuffer::default()));
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let (in_tx, mut in_rx) = unbounded_channel();
        let fb2 = fb.clone();
        let task = tokio::spawn(async move { pump(&mut app_in, &mut app_out, &mut in_rx, &fb2, &ev_tx).await });

        helper_out.write_all(&encode_frame(2, &[64, 0, 64, 0])).await.unwrap();
        let mut rect = vec![0, 0, 0, 0, 64, 0, 64, 0];
        rect.extend([9u8; 64 * 64 * 4]);
        let frame = encode_frame(3, &rect);
        for (i, chunk) in frame.chunks(700).enumerate() {
            helper_out.write_all(chunk).await.unwrap();
            in_tx.send(RemoteInput::Scancode { code: 0x10 + (i % 8) as u16, extended: false, down: true }).unwrap();
            tokio::task::yield_now().await;
        }
        helper_out.write_all(&encode_frame(1, b"efter")).await.unwrap();
        helper_out.write_all(&encode_frame(4, b"")).await.unwrap();
        assert_eq!(task.await.unwrap(), Ok(()));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::Connected));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::Status("efter".into())));
        assert_eq!(fb.lock().unwrap().non_black_pixels(), 64 * 64);
        let mut sent = vec![0u8; frame.len().div_ceil(700) * 9];
        helper_in.read_exact(&mut sent).await.unwrap();
        assert!(sent.chunks(9).all(|f| f[0] == 1 && f[1] == 4), "alla tangenter skickade");
    }

    #[test]
    fn keyboard_layout_ids() {
        // Svenskt tangentbord med engelskt Windows: HKL 0x041D0409 → layout 0x041D.
        assert_eq!(klid_from_hkl(0x041D_0409), 0x041D);
        assert_eq!(klid_from_hkl(0x0409_0409), 0x0409);
        // Varianter (0xF…) går inte att översätta: språket används.
        assert_eq!(klid_from_hkl(0xF002_0409), 0x0409);
    }

    #[tokio::test]
    async fn pump_handles_frames_from_fake_helper() {
        let (mut helper_out, mut app_in) = tokio::io::duplex(1 << 16);
        let (mut app_out, mut helper_in) = tokio::io::duplex(1 << 16);
        let fb = Arc::new(Mutex::new(Framebuffer::default()));
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let (in_tx, mut in_rx) = unbounded_channel();
        let fb2 = fb.clone();
        let task = tokio::spawn(async move { pump(&mut app_in, &mut app_out, &mut in_rx, &fb2, &ev_tx).await });

        helper_out.write_all(&encode_frame(1, b"Ansluter")).await.unwrap();
        helper_out.write_all(&encode_frame(2, &[4, 0, 2, 0])).await.unwrap();
        let mut rect = vec![1, 0, 0, 0, 2, 0, 2, 0];
        rect.extend([200u8; 2 * 2 * 4]);
        helper_out.write_all(&encode_frame(3, &rect)).await.unwrap();
        in_tx.send(RemoteInput::MouseButton { button: 0, down: true }).unwrap();
        let mut got = [0u8; 7];
        helper_in.read_exact(&mut got).await.unwrap();
        assert_eq!(got, [3, 2, 0, 0, 0, 0, 1]);
        helper_out.write_all(&encode_frame(6, "fjärr".as_bytes())).await.unwrap();
        helper_out.write_all(&encode_frame(7, &[0x40, 6, 0x84, 3])).await.unwrap();
        let mut pointer = vec![2, 2, 0, 1, 0, 1, 0, 9, 0];
        pointer.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        helper_out.write_all(&encode_frame(8, &pointer)).await.unwrap();
        // Användaren loggade ut ur Windows: LoggedOff före Closed.
        helper_out.write_all(&encode_frame(9, b"")).await.unwrap();
        helper_out.write_all(&encode_frame(4, b"")).await.unwrap();
        assert_eq!(task.await.unwrap(), Ok(()));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::Status("Ansluter".into())));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::Connected));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::RemoteClipboard("fjärr".into())));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::ResizeUnsupported(1600, 900)));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::LoggedOff));
        let f = fb.lock().unwrap();
        assert_eq!((f.width, f.height, f.non_black_pixels()), (4, 2, 4));
        assert_eq!(
            f.pointer,
            RemotePointer::Bitmap { width: 2, height: 1, hotspot_x: 1, hotspot_y: 0, rgba: vec![1, 2, 3, 4, 5, 6, 7, 8] },
            "hotspot klipps mot bilden"
        );
        assert_eq!(f.pointer_generation, 1);
    }

    /// FrameEnd väcker tråden som skickar bilden vidare (i stället för att den tittar med jämna
    /// mellanrum); områden ensamma gör det inte, så att tråden inte tar en halv uppdatering.
    #[tokio::test]
    async fn frame_end_wakes_the_stream_thread() {
        use std::time::Duration;
        let (mut helper_out, mut app_in) = tokio::io::duplex(1 << 16);
        let (mut app_out, _helper_in) = tokio::io::duplex(1 << 16);
        let fb = Arc::new(Mutex::new(Framebuffer::default()));
        let (ev_tx, _ev_rx) = unbounded_channel();
        let (_in_tx, mut in_rx) = unbounded_channel();
        let fb2 = fb.clone();
        let task = tokio::spawn(async move { pump(&mut app_in, &mut app_out, &mut in_rx, &fb2, &ev_tx).await });
        helper_out.write_all(&encode_frame(2, &[4, 0, 2, 0])).await.unwrap();
        while fb.lock().unwrap().width != 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        fb.lock().unwrap().dirty.clear();

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (woke_tx, woke_rx) = std::sync::mpsc::channel();
        let fb_thread = fb.clone();
        let waiter = std::thread::spawn(move || {
            fb_thread.lock().unwrap().waker = Some(std::thread::current());
            ready_tx.send(()).unwrap();
            std::thread::park_timeout(Duration::from_secs(10));
            woke_tx.send(()).unwrap();
        });
        ready_rx.recv().unwrap();
        let mut rect = vec![1, 0, 0, 0, 2, 0, 2, 0];
        rect.extend([200u8; 2 * 2 * 4]);
        helper_out.write_all(&encode_frame(3, &rect)).await.unwrap();
        let early = tokio::task::spawn_blocking(move || {
            let r = woke_rx.recv_timeout(Duration::from_millis(300));
            (r, woke_rx)
        });
        let (r, woke_rx) = early.await.unwrap();
        assert!(r.is_err(), "ett område ensamt ska inte väcka tråden");
        helper_out.write_all(&encode_frame(10, b"")).await.unwrap();
        let woke = tokio::task::spawn_blocking(move || woke_rx.recv_timeout(Duration::from_secs(5))).await.unwrap();
        assert!(woke.is_ok(), "FrameEnd väckte inte tråden");
        waiter.join().unwrap();
        helper_out.write_all(&encode_frame(4, b"")).await.unwrap();
        assert_eq!(task.await.unwrap(), Ok(()));
    }

    #[test]
    fn pointer_decoding() {
        assert_eq!(RemotePointer::decode(&[0]), Some(RemotePointer::Default));
        assert_eq!(RemotePointer::decode(&[1]), Some(RemotePointer::Hidden));
        assert_eq!(RemotePointer::decode(&[2, 1, 0, 1, 0, 0, 0, 0, 0, 9]), None, "för lite bilddata");
        assert_eq!(RemotePointer::decode(&[]), None);
    }
}
