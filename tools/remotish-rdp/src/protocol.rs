//! Processprotokollet mellan huvudappen och hjälpprocessen.
//!
//! Alla binära ramar (båda riktningarna): `[u8 typ][u32 LE nyttolastlängd][nyttolast]`.
//! Första raden på stdin är däremot en UTF-8 JSON-konfiguration avslutad med `\n`.

use std::io::{self, Read, Write};

use serde::Deserialize;

// Ramtyper från hjälpprocessen till appen (stdout).
pub const OUT_STATUS: u8 = 1;
pub const OUT_CONNECTED: u8 = 2;
pub const OUT_RECT: u8 = 3;
pub const OUT_CLOSED: u8 = 4;
pub const OUT_DESKTOP_RESIZE: u8 = 5;
/// Fjärrsidan kopierade text (UTF-8).
pub const OUT_CLIPBOARD: u8 = 6;
/// Servern kan inte byta storlek under sessionen (ingen Display Control): bredd, höjd som begärdes.
pub const OUT_RESIZE_UNSUPPORTED: u8 = 7;
/// Serverns muspekare, som appen visar som lokal pekare: `[typ u8]` där 0 = standardpil,
/// 1 = dold, 2 = bild följd av bredd, höjd, hotspot x, hotspot y (u16 LE) och RGBA (ej
/// förmultiplicerad alfa).
pub const OUT_POINTER: u8 = 8;
/// Användaren loggade ut ur Windows i sessionen (Set Error Info `LogoffByUser`); följs av Closed.
pub const OUT_LOGGED_OFF: u8 = 9;
/// En omgång `OUT_RECT`/`OUT_POINTER` är komplett (tom). Appen skickar då bilden vidare direkt.
pub const OUT_FRAME_END: u8 = 10;

// Ramtyper från appen till hjälpprocessen (stdin).
pub const IN_KEY: u8 = 1;
pub const IN_MOUSE_MOVE: u8 = 2;
pub const IN_MOUSE_BUTTON: u8 = 3;
pub const IN_WHEEL: u8 = 4;
pub const IN_UNICODE: u8 = 5;
/// Ny skrivbordsstorlek: bredd, höjd, skalning i procent (u16 LE vardera).
pub const IN_RESIZE: u8 = 6;
/// Lokalt urklipp (UTF-8) som erbjuds fjärrsidan.
pub const IN_CLIPBOARD: u8 = 7;
/// Lokalt kopierade filer och mappar (fullständiga sökvägar, UTF-8, åtskilda av NUL) som erbjuds
/// fjärrsidan att klistra in.
pub const IN_CLIPBOARD_FILES: u8 = 8;
pub const IN_CLOSE: u8 = 9;

/// Övre gräns för inkommande ramar. Indataramar är små; bara urklippstext kan bli stor.
pub const MAX_INPUT_PAYLOAD: u32 = 8 * 1024 * 1024;

/// Konfigurationen som skickas som första rad på stdin.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    #[serde(default)]
    pub domain: Option<String>,
    pub password: String,
    pub width: u16,
    pub height: u16,
    pub known_hosts: String,
    /// Klientens tangentbordslayout (KLID, t.ex. 0x41D för svenska). 0 = serverns standard.
    #[serde(default)]
    pub keyboard_layout: u32,
    /// Dela urklipp med servern (CLIPRDR).
    #[serde(default = "default_true")]
    pub clipboard: bool,
    /// Försök byta storlek under sessionen med Display Control (MS-RDPEDISP).
    #[serde(default = "default_true")]
    pub display_control: bool,
    /// Logga in som den inloggade Windows-användaren (inloggningsuppgift "SSO") när inget lösenord
    /// anges: CredSSP med Windows SSPI och Restricted Admin, se `sso.rs`.
    #[serde(default)]
    pub sso: bool,
}

fn default_true() -> bool {
    true
}

fn default_port() -> u16 {
    3389
}

impl Config {
    pub fn parse(line: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(line).map_err(|_| "Konfigurationen är inte giltig UTF-8".to_owned())?;
        let config: Config =
            serde_json::from_str(text.trim()).map_err(|e| format!("Ogiltig konfiguration: {e}"))?;
        if config.host.trim().is_empty() {
            return Err("Ogiltig konfiguration: värdnamn saknas".to_owned());
        }
        if config.width == 0 || config.height == 0 {
            return Err("Ogiltig konfiguration: skrivbordsstorleken måste vara större än noll".to_owned());
        }
        if config.known_hosts.trim().is_empty() {
            return Err("Ogiltig konfiguration: sökväg till known_hosts saknas".to_owned());
        }
        Ok(config)
    }
}

/// Indatahändelse från appen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Key { scancode: u16, extended: bool, down: bool },
    MouseMove { x: u16, y: u16 },
    /// 0 vänster, 1 höger, 2 mitten, 3 bakåt (X1), 4 framåt (X2).
    MouseButton { button: u8, down: bool },
    Wheel { delta: i16, horizontal: bool },
    Unicode { codepoint: u32, down: bool },
    Resize { width: u16, height: u16, scale: u16 },
    Clipboard(String),
    ClipboardFiles(Vec<String>),
    Close,
}

/// Kodar en ram till en buffert.
#[cfg(test)]
pub fn encode_frame(kind: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
    let len = u32::try_from(payload.len()).map_err(|_| io::Error::other("ramen är för stor"))?;
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Skriver en ram utan att först kopiera nyttolasten.
pub fn write_frame<W: Write>(w: &mut W, kind: u8, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| io::Error::other("ramen är för stor"))?;
    let mut header = [0u8; 5];
    header[0] = kind;
    header[1..5].copy_from_slice(&len.to_le_bytes());
    w.write_all(&header)?;
    w.write_all(payload)
}

/// Läser en ram. Returnerar `Ok(None)` vid ren EOF precis på en ramgräns.
pub fn read_frame<R: Read>(r: &mut R, max_payload: u32) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    // Första byten läses separat så att vi kan skilja ren EOF från avhuggen ram.
    loop {
        match r.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    r.read_exact(&mut header[1..5])?;
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
    if len > max_payload {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("ram av typ {} är för stor ({len} byte)", header[0]),
        ));
    }
    let len = usize::try_from(len).map_err(|_| io::Error::other("ramlängd"))?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(Some((header[0], payload)))
}

fn u16_at(p: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([p[i], p[i + 1]])
}

fn flag(v: u8) -> Result<bool, String> {
    match v {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(format!("ogiltigt flaggvärde {other}")),
    }
}

/// Avkodar en indataram från appen.
pub fn decode_input(kind: u8, p: &[u8]) -> Result<InputEvent, String> {
    let need = |n: usize| -> Result<(), String> {
        if p.len() == n {
            Ok(())
        } else {
            Err(format!("indataram typ {kind}: väntade {n} byte, fick {}", p.len()))
        }
    };
    match kind {
        IN_KEY => {
            need(4)?;
            Ok(InputEvent::Key {
                scancode: u16_at(p, 0),
                extended: flag(p[2])?,
                down: flag(p[3])?,
            })
        }
        IN_MOUSE_MOVE => {
            need(4)?;
            Ok(InputEvent::MouseMove {
                x: u16_at(p, 0),
                y: u16_at(p, 2),
            })
        }
        IN_MOUSE_BUTTON => {
            need(2)?;
            if p[0] > 4 {
                return Err(format!("okänd musknapp {}", p[0]));
            }
            Ok(InputEvent::MouseButton {
                button: p[0],
                down: flag(p[1])?,
            })
        }
        IN_WHEEL => {
            need(3)?;
            Ok(InputEvent::Wheel {
                delta: i16::from_le_bytes([p[0], p[1]]),
                horizontal: flag(p[2])?,
            })
        }
        IN_UNICODE => {
            need(5)?;
            Ok(InputEvent::Unicode {
                codepoint: u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                down: flag(p[4])?,
            })
        }
        IN_RESIZE => {
            need(6)?;
            Ok(InputEvent::Resize {
                width: u16_at(p, 0),
                height: u16_at(p, 2),
                scale: u16_at(p, 4),
            })
        }
        IN_CLIPBOARD => String::from_utf8(p.to_vec())
            .map(InputEvent::Clipboard)
            .map_err(|_| "urklippstexten är inte giltig UTF-8".to_owned()),
        IN_CLIPBOARD_FILES => std::str::from_utf8(p)
            .map(|s| InputEvent::ClipboardFiles(s.split('\0').filter(|f| !f.is_empty()).map(str::to_owned).collect()))
            .map_err(|_| "sökvägarna i urklippet är inte giltig UTF-8".to_owned()),
        IN_CLOSE => Ok(InputEvent::Close),
        other => Err(format!("okänd indataramtyp {other}")),
    }
}

/// Kodar en indatahändelse (används av tester och för symmetri).
#[cfg(test)]
pub fn encode_input(ev: &InputEvent) -> Vec<u8> {
    let (kind, payload): (u8, Vec<u8>) = match ev.clone() {
        InputEvent::Key {
            scancode,
            extended,
            down,
        } => {
            let mut p = scancode.to_le_bytes().to_vec();
            p.push(u8::from(extended));
            p.push(u8::from(down));
            (IN_KEY, p)
        }
        InputEvent::MouseMove { x, y } => {
            let mut p = x.to_le_bytes().to_vec();
            p.extend_from_slice(&y.to_le_bytes());
            (IN_MOUSE_MOVE, p)
        }
        InputEvent::MouseButton { button, down } => (IN_MOUSE_BUTTON, vec![button, u8::from(down)]),
        InputEvent::Wheel { delta, horizontal } => {
            let mut p = delta.to_le_bytes().to_vec();
            p.push(u8::from(horizontal));
            (IN_WHEEL, p)
        }
        InputEvent::Unicode { codepoint, down } => {
            let mut p = codepoint.to_le_bytes().to_vec();
            p.push(u8::from(down));
            (IN_UNICODE, p)
        }
        InputEvent::Resize { width, height, scale } => {
            let mut p = width.to_le_bytes().to_vec();
            p.extend_from_slice(&height.to_le_bytes());
            p.extend_from_slice(&scale.to_le_bytes());
            (IN_RESIZE, p)
        }
        InputEvent::Clipboard(text) => (IN_CLIPBOARD, text.into_bytes()),
        InputEvent::ClipboardFiles(paths) => (IN_CLIPBOARD_FILES, paths.join("\0").into_bytes()),
        InputEvent::Close => (IN_CLOSE, Vec::new()),
    };
    let mut out = vec![kind];
    // Indataramar är alltid små, så längden ryms i u32.
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

/// Nyttolast för en Rect-ram: x, y, w, h (u16 LE) följt av w*h*4 byte RGBA.
pub fn rect_header(x: u16, y: u16, w: u16, h: u16) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&x.to_le_bytes());
    out[2..4].copy_from_slice(&y.to_le_bytes());
    out[4..6].copy_from_slice(&w.to_le_bytes());
    out[6..8].copy_from_slice(&h.to_le_bytes());
    out
}

/// Nyttolast för Connected/DesktopResize: bredd, höjd (u16 LE).
pub fn size_payload(width: u16, height: u16) -> [u8; 4] {
    let mut out = [0u8; 4];
    out[0..2].copy_from_slice(&width.to_le_bytes());
    out[2..4].copy_from_slice(&height.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let encoded = encode_frame(OUT_STATUS, "Ansluter…".as_bytes()).expect("koda");
        assert_eq!(encoded[0], OUT_STATUS);
        assert_eq!(u32::from_le_bytes([encoded[1], encoded[2], encoded[3], encoded[4]]) as usize, encoded.len() - 5);

        let mut buf = Vec::new();
        write_frame(&mut buf, OUT_STATUS, "Ansluter…".as_bytes()).expect("skriv");
        assert_eq!(buf, encoded);

        let mut cursor = io::Cursor::new([buf.clone(), encode_frame(OUT_CLOSED, b"").expect("koda")].concat());
        let (k, p) = read_frame(&mut cursor, 1024).expect("läs").expect("ram");
        assert_eq!(k, OUT_STATUS);
        assert_eq!(p, "Ansluter…".as_bytes());
        let (k, p) = read_frame(&mut cursor, 1024).expect("läs").expect("ram");
        assert_eq!(k, OUT_CLOSED);
        assert!(p.is_empty());
        assert!(read_frame(&mut cursor, 1024).expect("läs").is_none());
    }

    #[test]
    fn truncated_frame_is_error() {
        let mut cursor = io::Cursor::new(vec![1u8, 10, 0, 0, 0, b'a']);
        assert!(read_frame(&mut cursor, 1024).is_err());
        let mut cursor = io::Cursor::new(vec![1u8, 10]);
        assert!(read_frame(&mut cursor, 1024).is_err());
    }

    #[test]
    fn oversized_frame_is_rejected() {
        let mut cursor = io::Cursor::new(vec![1u8, 0, 0, 0, 1]);
        assert!(read_frame(&mut cursor, 1024).is_err());
    }

    #[test]
    fn input_roundtrip() {
        let events = [
            InputEvent::Key {
                scancode: 0x1C,
                extended: true,
                down: true,
            },
            InputEvent::MouseMove { x: 640, y: 400 },
            InputEvent::MouseButton { button: 1, down: false },
            InputEvent::MouseButton { button: 4, down: true },
            InputEvent::Wheel {
                delta: -120,
                horizontal: true,
            },
            InputEvent::Unicode {
                codepoint: 'å' as u32,
                down: true,
            },
            InputEvent::Resize {
                width: 1600,
                height: 900,
                scale: 150,
            },
            InputEvent::Clipboard(String::from("Hej åäö") + "\r\n€"),
            InputEvent::ClipboardFiles(vec![r"C:\Temp\rapport.pdf".into(), r"\\server\dela\mapp åäö".into()]),
            InputEvent::Close,
        ];
        let mut stream = Vec::new();
        for ev in &events {
            stream.extend(encode_input(ev));
        }
        let mut cursor = io::Cursor::new(stream);
        for ev in &events {
            let (k, p) = read_frame(&mut cursor, MAX_INPUT_PAYLOAD).expect("läs").expect("ram");
            assert_eq!(&decode_input(k, &p).expect("avkoda"), ev);
        }
    }

    #[test]
    fn input_wire_layout() {
        assert_eq!(
            decode_input(IN_WHEEL, &[0x88, 0xFF, 0]).expect("avkoda"),
            InputEvent::Wheel {
                delta: -120,
                horizontal: false
            }
        );
        assert_eq!(
            decode_input(IN_MOUSE_MOVE, &[0x00, 0x05, 0x20, 0x03]).expect("avkoda"),
            InputEvent::MouseMove { x: 1280, y: 800 }
        );
    }

    #[test]
    fn bad_input_is_rejected() {
        assert!(decode_input(IN_KEY, &[1, 2, 3]).is_err());
        assert!(decode_input(IN_MOUSE_BUTTON, &[7, 1]).is_err());
        assert!(decode_input(IN_MOUSE_BUTTON, &[5, 1]).is_err());
        assert!(decode_input(IN_KEY, &[1, 0, 2, 1]).is_err());
        assert!(decode_input(42, &[]).is_err());
        assert!(decode_input(IN_RESIZE, &[1, 2, 3, 4]).is_err());
        assert!(decode_input(IN_CLIPBOARD, &[0xff, 0xfe]).is_err());
    }

    #[test]
    fn rect_and_size_layout() {
        assert_eq!(rect_header(1, 2, 3, 4), [1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(size_payload(1280, 800), [0x00, 0x05, 0x20, 0x03]);
    }

    #[test]
    fn config_parse() {
        let line = br#"{"host":"srv","port":3390,"username":"u","domain":null,"password":"p","width":1280,"height":800,"known_hosts":"C:\\x\\rdp_known_hosts"}"#;
        let c = Config::parse(line).expect("parse");
        assert_eq!(c.port, 3390);
        assert_eq!(c.domain, None);
        assert_eq!(c.known_hosts, "C:\\x\\rdp_known_hosts");
        assert!(Config::parse(b"{").is_err());
        let zero = br#"{"host":"srv","port":1,"username":"u","domain":"D","password":"p","width":0,"height":800,"known_hosts":"k"}"#;
        assert!(Config::parse(zero).is_err());
    }
}
