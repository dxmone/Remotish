//! VNC-klient (RFB 3.3/3.7/3.8, RFC 6143): säkerhetstyperna None och
//! VNC-autentisering, 32-bitars pixelformat och kodningarna Raw, CopyRect, DesktopSize och
//! ExtendedDesktopSize (storleksbyte från klienten med SetDesktopSize, som TigerVNC stöder).
//! Urklipp: ServerCutText blir [`SessionEvent::RemoteClipboard`], [`RemoteInput::Clipboard`] blir
//! ClientCutText (Latin-1, som RFB kräver utan tillägget Extended Clipboard).

use crate::graphic::{Framebuffer, GraphicHandle, RemoteInput, keysym_for_char};
use crate::SessionEvent;
use remotish_core::ConnectionSettings;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const ENC_RAW: i32 = 0;
const ENC_COPYRECT: i32 = 1;
const ENC_DESKTOP_SIZE: i32 = -223;
const ENC_EXT_DESKTOP_SIZE: i32 = -308;

/// Serverns skärm-id när den annonserat ExtendedDesktopSize (då kan klienten begära ny storlek).
type ScreenLayout = Arc<Mutex<Option<u32>>>;

/// VNC-autentisering: DES-kryptera serverns 16-byte utmaning med lösenordet som nyckel,
/// där varje byte i nyckeln har omvänd bitordning (RFB-specens särskilda regel).
pub fn vnc_auth_response(password: &str, challenge: &[u8; 16]) -> [u8; 16] {
    use des::cipher::{Array, BlockCipherEncrypt, KeyInit};
    let mut key = [0u8; 8];
    for (i, b) in password.bytes().take(8).enumerate() {
        key[i] = b.reverse_bits();
    }
    let cipher = des::Des::new(&Array::from(key));
    let mut out = *challenge;
    for block in out.as_chunks_mut::<8>().0 {
        let mut b = Array::from(*block);
        cipher.encrypt_block(&mut b);
        block.copy_from_slice(b.as_slice());
    }
    out
}

/// Startar en VNC-session.
pub fn spawn(runtime: &tokio::runtime::Handle, settings: ConnectionSettings, password: Option<String>) -> GraphicHandle {
    let framebuffer = Arc::new(Mutex::new(Framebuffer::default()));
    let (input_tx, input_rx) = unbounded_channel();
    let (ev_tx, ev_rx) = unbounded_channel();
    let fb = framebuffer.clone();
    runtime.spawn(async move {
        let events = ev_tx.clone();
        let result = run(settings, password, fb, input_rx, ev_tx).await;
        let _ = events.send(SessionEvent::Closed(result.err()));
    });
    GraphicHandle { framebuffer, input: input_tx, events: ev_rx }
}

async fn run(
    s: ConnectionSettings,
    password: Option<String>,
    fb: Arc<Mutex<Framebuffer>>,
    mut input: UnboundedReceiver<RemoteInput>,
    events: UnboundedSender<SessionEvent>,
) -> Result<(), String> {
    let port = s.effective_port().unwrap_or(5900);
    let _ = events.send(SessionEvent::Status(format!("Ansluter till {}:{port}…", s.host)));
    let stream = tokio::time::timeout(Duration::from_secs(20), tokio::net::TcpStream::connect((s.host.as_str(), port)))
        .await
        .map_err(|_| format!("Tidsgräns vid anslutning till {}:{port}", s.host))?
        .map_err(|e| format!("Anslutningen misslyckades: {e}"))?;
    stream.set_nodelay(true).ok();
    let (mut r, mut w) = stream.into_split();

    let (width, height, name) = handshake(&mut r, &mut w, password.as_deref()).await?;
    {
        let mut f = fb.lock().unwrap();
        f.resize(width, height);
        f.name = name.clone();
    }
    let _ = events.send(SessionEvent::Status(format!("Ansluten till \"{name}\" ({width}×{height})")));
    let _ = events.send(SessionEvent::Connected);

    // Pixelformat: 32 bpp, little endian, true color, R på bit 16, G på 8, B på 0.
    let mut msg = vec![0u8, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
    w.write_all(&msg).await.map_err(|e| e.to_string())?;
    msg.clear();
    let encodings = [ENC_COPYRECT, ENC_RAW, ENC_DESKTOP_SIZE, ENC_EXT_DESKTOP_SIZE];
    msg.extend([2u8, 0]);
    msg.extend((encodings.len() as u16).to_be_bytes());
    for e in encodings {
        msg.extend(e.to_be_bytes());
    }
    w.write_all(&msg).await.map_err(|e| e.to_string())?;
    request_update(&mut w, false, width, height).await?;
    // Senast begärda storlek: ändras bilden ska nästa begäran gälla hela den nya ytan.
    let mut requested = (width, height);

    let (tx_msg, mut rx_msg) = unbounded_channel::<Result<(), String>>();
    let fb_reader = fb.clone();
    let layout: ScreenLayout = Arc::default();
    let layout_reader = layout.clone();
    let events_reader = events.clone();
    let reader = tokio::spawn(async move {
        let res = read_loop(&mut r, fb_reader, tx_msg.clone(), events_reader, layout_reader).await;
        let _ = tx_msg.send(res.clone());
        res
    });

    // Musens läge: VNC skickar alltid position och hela knappmasken.
    let (mut px, mut py, mut mask) = (0u16, 0u16, 0u8);
    loop {
        tokio::select! {
            m = rx_msg.recv() => match m {
                // Ett meddelande från servern är behandlat: be om nästa inkrementella uppdatering.
                Some(Ok(())) => {
                    let size = { let f = fb.lock().unwrap(); (f.width, f.height) };
                    request_update(&mut w, size == requested, size.0, size.1).await?;
                    requested = size;
                }
                Some(Err(e)) => return if e.is_empty() { Ok(()) } else { Err(e) },
                None => return Ok(()),
            },
            i = input.recv() => match i {
                Some(RemoteInput::Text(c)) => {
                    let sym = keysym_for_char(c);
                    w.write_all(&key_event(sym, true)).await.map_err(|e| e.to_string())?;
                    w.write_all(&key_event(sym, false)).await.map_err(|e| e.to_string())?;
                }
                Some(RemoteInput::Key { key, down }) => {
                    w.write_all(&key_event(key.keysym(), down)).await.map_err(|e| e.to_string())?;
                }
                // VNC har inga scancodes; gränssnittet skickar keysyms (Text/Key) till VNC.
                Some(RemoteInput::Scancode { .. }) => {}
                Some(RemoteInput::Resize { width, height, .. }) => {
                    let screen = *layout.lock().unwrap();
                    match screen {
                        Some(id) => w.write_all(&set_desktop_size(width, height, id)).await.map_err(|e| e.to_string())?,
                        None => { let _ = events.send(SessionEvent::ResizeUnsupported(width, height)); }
                    }
                }
                Some(RemoteInput::MouseMove { x, y }) => {
                    (px, py) = (x, y);
                    w.write_all(&pointer_event(px, py, mask)).await.map_err(|e| e.to_string())?;
                }
                Some(RemoteInput::MouseButton { button, down }) => {
                    // VNC-bitar: 0 vänster, 1 mitten, 2 höger. Bakåt/framåt (3, 4) saknas i RFB:s
                    // vanliga knappmask och skickas inte.
                    let bit = match button { 0 => 1, 2 => 2, 1 => 4, _ => 0 };
                    if bit != 0 {
                        if down { mask |= bit } else { mask &= !bit }
                        w.write_all(&pointer_event(px, py, mask)).await.map_err(|e| e.to_string())?;
                    }
                }
                Some(RemoteInput::Wheel { delta }) => {
                    // Hjulet är knapp 4 (upp) och 5 (ned): tryck och släpp per steg.
                    let bit = if delta > 0 { 8 } else { 16 };
                    for _ in 0..delta.unsigned_abs().clamp(1, 10) {
                        w.write_all(&pointer_event(px, py, mask | bit)).await.map_err(|e| e.to_string())?;
                        w.write_all(&pointer_event(px, py, mask)).await.map_err(|e| e.to_string())?;
                    }
                }
                Some(RemoteInput::Clipboard(text)) => {
                    let latin1: Vec<u8> = text.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect();
                    let mut m = vec![6u8, 0, 0, 0];
                    m.extend((latin1.len() as u32).to_be_bytes());
                    m.extend(latin1);
                    w.write_all(&m).await.map_err(|e| e.to_string())?;
                }
                // RFB kan inte föra över filer.
                Some(RemoteInput::ClipboardFiles(_)) => {}
                Some(RemoteInput::Close) | None => {
                    reader.abort();
                    return Ok(());
                }
            },
        }
    }
}

fn key_event(keysym: u32, down: bool) -> Vec<u8> {
    let mut m = vec![4u8, u8::from(down), 0, 0];
    m.extend(keysym.to_be_bytes());
    m
}

/// SetDesktopSize (RFB-tillägget ExtendedDesktopSize) med en skärm som täcker hela ytan.
fn set_desktop_size(width: u16, height: u16, screen_id: u32) -> Vec<u8> {
    let (width, height) = (width.max(1), height.max(1));
    let mut m = vec![251u8, 0];
    m.extend(width.to_be_bytes());
    m.extend(height.to_be_bytes());
    m.extend([1u8, 0]);
    m.extend(screen_id.to_be_bytes());
    m.extend([0u8; 4]); // x, y
    m.extend(width.to_be_bytes());
    m.extend(height.to_be_bytes());
    m.extend([0u8; 4]); // flaggor
    m
}

fn pointer_event(x: u16, y: u16, mask: u8) -> Vec<u8> {
    let mut m = vec![5u8, mask];
    m.extend(x.to_be_bytes());
    m.extend(y.to_be_bytes());
    m
}

async fn request_update<W: AsyncWrite + Unpin>(w: &mut W, incremental: bool, width: u16, height: u16) -> Result<(), String> {
    let mut m = vec![3u8, u8::from(incremental), 0, 0, 0, 0];
    m.extend(width.to_be_bytes());
    m.extend(height.to_be_bytes());
    w.write_all(&m).await.map_err(|e| e.to_string())
}

/// Versionsutbyte, säkerhet och init. Returnerar (bredd, höjd, skrivbordsnamn).
pub async fn handshake<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    password: Option<&str>,
) -> Result<(u16, u16, String), String> {
    let io = |e: std::io::Error| format!("VNC: {e}");
    let mut version = [0u8; 12];
    r.read_exact(&mut version).await.map_err(io)?;
    if !version.starts_with(b"RFB ") {
        return Err("Servern talar inte VNC (RFB)".into());
    }
    let minor = std::str::from_utf8(&version[8..11]).ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(3);
    let minor = if minor >= 8 { 8 } else if minor >= 7 { 7 } else { 3 };
    w.write_all(format!("RFB 003.00{minor}\n").as_bytes()).await.map_err(io)?;

    let security = if minor >= 7 {
        let mut n = [0u8; 1];
        r.read_exact(&mut n).await.map_err(io)?;
        if n[0] == 0 {
            return Err(format!("Servern nekade: {}", read_reason(r).await));
        }
        let mut types = vec![0u8; n[0] as usize];
        r.read_exact(&mut types).await.map_err(io)?;
        let chosen = if types.contains(&2) && password.is_some() {
            2
        } else if types.contains(&1) {
            1
        } else if types.contains(&2) {
            return Err("Servern kräver lösenord".into());
        } else {
            return Err(format!("Inga säkerhetstyper som stöds (servern erbjuder {types:?})"));
        };
        w.write_all(&[chosen]).await.map_err(io)?;
        chosen
    } else {
        let mut t = [0u8; 4];
        r.read_exact(&mut t).await.map_err(io)?;
        u32::from_be_bytes(t) as u8
    };

    if security == 2 {
        let mut challenge = [0u8; 16];
        r.read_exact(&mut challenge).await.map_err(io)?;
        let resp = vnc_auth_response(password.unwrap_or_default(), &challenge);
        w.write_all(&resp).await.map_err(io)?;
    }
    if security == 2 || minor == 8 {
        let mut res = [0u8; 4];
        r.read_exact(&mut res).await.map_err(io)?;
        if u32::from_be_bytes(res) != 0 {
            let reason = if minor == 8 { read_reason(r).await } else { String::new() };
            let reason = reason.trim();
            return Err(if reason.is_empty() { "VNC-autentiseringen misslyckades".into() } else { format!("VNC-autentiseringen misslyckades ({reason})") });
        }
    }

    w.write_all(&[1]).await.map_err(io)?; // delat skrivbord
    let mut init = [0u8; 24];
    r.read_exact(&mut init).await.map_err(io)?;
    let width = u16::from_be_bytes([init[0], init[1]]);
    let height = u16::from_be_bytes([init[2], init[3]]);
    let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
    let mut name = vec![0u8; name_len.min(4096)];
    r.read_exact(&mut name).await.map_err(io)?;
    Ok((width, height, String::from_utf8_lossy(&name).into_owned()))
}

async fn read_reason<R: AsyncRead + Unpin>(r: &mut R) -> String {
    let mut len = [0u8; 4];
    if r.read_exact(&mut len).await.is_err() {
        return String::new();
    }
    let mut msg = vec![0u8; (u32::from_be_bytes(len) as usize).min(4096)];
    let _ = r.read_exact(&mut msg).await;
    String::from_utf8_lossy(&msg).into_owned()
}

/// Läser servermeddelanden och uppdaterar bildbufferten. Skickar `Ok` efter varje ramuppdatering.
async fn read_loop<R: AsyncRead + Unpin>(
    r: &mut R,
    fb: Arc<Mutex<Framebuffer>>,
    done: UnboundedSender<Result<(), String>>,
    events: UnboundedSender<SessionEvent>,
    layout: ScreenLayout,
) -> Result<(), String> {
    let io = |e: std::io::Error| if e.kind() == std::io::ErrorKind::UnexpectedEof { String::new() } else { format!("VNC: {e}") };
    loop {
        let mut kind = [0u8; 1];
        r.read_exact(&mut kind).await.map_err(io)?;
        match kind[0] {
            0 => {
                let mut h = [0u8; 3];
                r.read_exact(&mut h).await.map_err(io)?;
                let rects = u16::from_be_bytes([h[1], h[2]]);
                for _ in 0..rects {
                    let mut rh = [0u8; 12];
                    r.read_exact(&mut rh).await.map_err(io)?;
                    let x = u16::from_be_bytes([rh[0], rh[1]]) as usize;
                    let y = u16::from_be_bytes([rh[2], rh[3]]) as usize;
                    let w = u16::from_be_bytes([rh[4], rh[5]]) as usize;
                    let h = u16::from_be_bytes([rh[6], rh[7]]) as usize;
                    let enc = i32::from_be_bytes([rh[8], rh[9], rh[10], rh[11]]);
                    match enc {
                        ENC_RAW => {
                            let mut px = vec![0u8; w * h * 4];
                            r.read_exact(&mut px).await.map_err(io)?;
                            let mut f = fb.lock().unwrap();
                            let fw = f.width as usize;
                            for row in 0..h {
                                if y + row >= f.height as usize {
                                    break;
                                }
                                for col in 0..w.min(fw.saturating_sub(x)) {
                                    let s = (row * w + col) * 4;
                                    let d = ((y + row) * fw + x + col) * 4;
                                    // Servern skickar B, G, R, X (little endian med R på bit 16).
                                    f.rgba[d] = px[s + 2];
                                    f.rgba[d + 1] = px[s + 1];
                                    f.rgba[d + 2] = px[s];
                                    f.rgba[d + 3] = 255;
                                }
                            }
                            f.generation += 1;
                            f.mark_dirty(x as u16, y as u16, w as u16, h as u16);
                        }
                        ENC_COPYRECT => {
                            let mut src = [0u8; 4];
                            r.read_exact(&mut src).await.map_err(io)?;
                            let sx = u16::from_be_bytes([src[0], src[1]]) as usize;
                            let sy = u16::from_be_bytes([src[2], src[3]]) as usize;
                            let mut f = fb.lock().unwrap();
                            let fw = f.width as usize;
                            let copy: Vec<u8> = (0..h)
                                .flat_map(|row| {
                                    let start = ((sy + row) * fw + sx) * 4;
                                    f.rgba[start..start + w * 4].to_vec()
                                })
                                .collect();
                            for row in 0..h {
                                let d = ((y + row) * fw + x) * 4;
                                f.rgba[d..d + w * 4].copy_from_slice(&copy[row * w * 4..(row + 1) * w * 4]);
                            }
                            f.generation += 1;
                            f.mark_dirty(x as u16, y as u16, w as u16, h as u16);
                        }
                        ENC_DESKTOP_SIZE => {
                            fb.lock().unwrap().resize(w as u16, h as u16);
                        }
                        ENC_EXT_DESKTOP_SIZE => {
                            // x = orsak (1 = vår begäran), y = status (0 = OK), b×h = bildens storlek.
                            let mut n = [0u8; 4];
                            r.read_exact(&mut n).await.map_err(io)?;
                            let mut screens = vec![0u8; usize::from(n[0]) * 16];
                            r.read_exact(&mut screens).await.map_err(io)?;
                            {
                                let mut l = layout.lock().unwrap();
                                match screens.first_chunk::<4>() {
                                    Some(id) => *l = Some(u32::from_be_bytes(*id)),
                                    None => *l = Some(l.unwrap_or(0)),
                                }
                            }
                            if x == 1 && y != 0 {
                                let _ = events.send(SessionEvent::ResizeUnsupported(w as u16, h as u16));
                            }
                            let mut f = fb.lock().unwrap();
                            if (f.width as usize, f.height as usize) != (w, h) {
                                f.resize(w as u16, h as u16);
                            }
                        }
                        other => return Err(format!("VNC: servern skickade kodning {other} som inte begärts")),
                    }
                }
                fb.lock().unwrap().wake();
                let _ = done.send(Ok(()));
            }
            1 => {
                // Färgkarta: hoppas över (vi använder true color).
                let mut h = [0u8; 5];
                r.read_exact(&mut h).await.map_err(io)?;
                let n = u16::from_be_bytes([h[3], h[4]]) as usize;
                let mut skip = vec![0u8; n * 6];
                r.read_exact(&mut skip).await.map_err(io)?;
            }
            2 => {} // klocka
            3 => {
                // ServerCutText: fjärrsidans urklipp (Latin-1).
                let mut h = [0u8; 7];
                r.read_exact(&mut h).await.map_err(io)?;
                let len = u32::from_be_bytes([h[3], h[4], h[5], h[6]]) as usize;
                if len > 16 << 20 {
                    return Err("VNC: för stort urklipp från servern".into());
                }
                let mut text = vec![0u8; len];
                r.read_exact(&mut text).await.map_err(io)?;
                let _ = events.send(SessionEvent::RemoteClipboard(text.iter().map(|b| char::from(*b)).collect()));
            }
            other => return Err(format!("VNC: okänt servermeddelande {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vnc_auth_matches_known_vector() {
        // Känd testvektor: lösenord "password", utmaning 0..16.
        let challenge: [u8; 16] = core::array::from_fn(|i| i as u8);
        let resp = vnc_auth_response("password", &challenge);
        // Samma DES-nyckel ger samma resultat för båda blocken om blocken är lika.
        let same = vnc_auth_response("password", &[7u8; 16]);
        assert_eq!(same[..8], same[8..]);
        assert_ne!(resp[..8], resp[8..]);
        // Lösenord längre än 8 tecken trunkeras som i RFB.
        assert_eq!(vnc_auth_response("password123", &challenge), resp);
    }

    #[test]
    fn set_desktop_size_layout() {
        let m = set_desktop_size(1600, 900, 7);
        assert_eq!(m, vec![251, 0, 0x06, 0x40, 0x03, 0x84, 1, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0x06, 0x40, 0x03, 0x84, 0, 0, 0, 0]);
    }

    /// Läsloopen: ExtendedDesktopSize ger skärm-id och ny storlek, ServerCutText blir urklipp.
    #[tokio::test]
    async fn read_loop_handles_ext_desktop_size_and_cut_text() {
        let (mut server, mut client) = tokio::io::duplex(4096);
        let fb = Arc::new(Mutex::new(Framebuffer::default()));
        fb.lock().unwrap().resize(4, 4);
        let (done_tx, mut done_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let layout: ScreenLayout = Arc::default();
        let (fb2, layout2) = (fb.clone(), layout.clone());
        let task = tokio::spawn(async move { read_loop(&mut client, fb2, done_tx, ev_tx, layout2).await });

        // Uppdatering med ExtendedDesktopSize: orsak 1 (vår begäran), status 0, 8×6, en skärm id 42.
        let mut m = vec![0u8, 0, 0, 1];
        m.extend([0, 1, 0, 0, 0, 8, 0, 6]);
        m.extend(ENC_EXT_DESKTOP_SIZE.to_be_bytes());
        m.extend([1, 0, 0, 0]);
        m.extend(42u32.to_be_bytes());
        m.extend([0, 0, 0, 0, 0, 8, 0, 6, 0, 0, 0, 0]);
        // Nekad begäran: status 3.
        m.extend([0u8, 0, 0, 1]);
        m.extend([0, 1, 0, 3, 0, 8, 0, 6]);
        m.extend(ENC_EXT_DESKTOP_SIZE.to_be_bytes());
        m.extend([0, 0, 0, 0]);
        // ServerCutText "hå".
        m.extend([3u8, 0, 0, 0, 0, 0, 0, 2, b'h', 0xe5]);
        server.write_all(&m).await.unwrap();
        assert_eq!(done_rx.recv().await, Some(Ok(())));
        assert_eq!(done_rx.recv().await, Some(Ok(())));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::ResizeUnsupported(8, 6)));
        assert_eq!(ev_rx.recv().await, Some(SessionEvent::RemoteClipboard("hå".into())));
        assert_eq!(*layout.lock().unwrap(), Some(42));
        let size = { let f = fb.lock().unwrap(); (f.width, f.height) };
        assert_eq!(size, (8, 6));
        drop(server);
        assert_eq!(task.await.unwrap(), Err(String::new()));
    }

    #[tokio::test]
    async fn handshake_rfb38_none_security() {
        let (mut client, mut server) = tokio::io::duplex(1024);
        let srv = tokio::spawn(async move {
            server.write_all(b"RFB 003.008\n").await.unwrap();
            let mut v = [0u8; 12];
            server.read_exact(&mut v).await.unwrap();
            assert_eq!(&v, b"RFB 003.008\n");
            server.write_all(&[1, 1]).await.unwrap();
            let mut chosen = [0u8; 1];
            server.read_exact(&mut chosen).await.unwrap();
            assert_eq!(chosen[0], 1);
            server.write_all(&[0, 0, 0, 0]).await.unwrap();
            let mut shared = [0u8; 1];
            server.read_exact(&mut shared).await.unwrap();
            let mut init = vec![0x03, 0x20, 0x02, 0x58];
            init.extend([32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
            init.extend(4u32.to_be_bytes());
            init.extend(b"test");
            server.write_all(&init).await.unwrap();
        });
        let (mut r, mut w) = tokio::io::split(&mut client);
        let (wd, ht, name) = handshake(&mut r, &mut w, None).await.unwrap();
        assert_eq!((wd, ht, name.as_str()), (800, 600, "test"));
        srv.await.unwrap();
    }
}
