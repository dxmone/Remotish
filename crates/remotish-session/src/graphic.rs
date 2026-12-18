//! Gemensamt för grafiska sessioner (VNC, RDP): en delad bildbuffert som UI:t ritar och en
//! protokollneutral kanal för tangentbord och mus. Varje protokoll översätter själv:
//! VNC till X11-keysyms och knappmask, RDP till scancodes och Unicode-händelser.

use crate::SessionEvent;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Fjärrskärmens bild i RGBA, 4 byte per pixel.
#[derive(Debug, Clone, Default)]
pub struct Framebuffer {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    /// Ökar vid varje ändring, så att UI:t vet när texturen ska laddas om.
    pub generation: u64,
    pub name: String,
    /// Ändrade områden (x, y, b, h) sedan senaste [`Framebuffer::take_dirty`], så att ett
    /// gränssnitt kan skicka bara det som ändrats. Närliggande områden slås ihop.
    pub dirty: Vec<(u16, u16, u16, u16)>,
    /// Fjärrsidans muspekare, som gränssnittet visar som lokal pekare (RDP). Ritas inte in i
    /// `rgba`.
    pub pointer: RemotePointer,
    /// Ökar när `pointer` ändras.
    pub pointer_generation: u64,
    /// Tråden som skickar bilden vidare (gränssnittets bildflöde). Väcks med [`Framebuffer::wake`]
    /// när en uppdatering är komplett, så att den inte behöver titta efter ändringar med jämna
    /// mellanrum (Windows timer gör korta väntetider till ~16 ms).
    pub waker: Option<std::thread::Thread>,
}

/// Muspekarens utseende enligt fjärrsidan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RemotePointer {
    /// Systemets vanliga pil (även när fjärrsidan inte skickat någon pekare).
    #[default]
    Default,
    /// Ingen pekare.
    Hidden,
    /// Egen bild: RGBA utan förmultiplicerad alfa, `hotspot` är klickpunkten i bilden.
    Bitmap { width: u16, height: u16, hotspot_x: u16, hotspot_y: u16, rgba: Vec<u8> },
}

impl RemotePointer {
    /// Avkodar hjälpprocessens pekarram (`[typ][b, h, hx, hy u16 LE][RGBA]`).
    pub fn decode(data: &[u8]) -> Option<Self> {
        let u16le = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
        match *data.first()? {
            0 => Some(Self::Default),
            1 => Some(Self::Hidden),
            2 if data.len() >= 9 => {
                let (width, height) = (u16le(1), u16le(3));
                let rgba = data[9..].to_vec();
                if width == 0 || height == 0 || rgba.len() != usize::from(width) * usize::from(height) * 4 {
                    return None;
                }
                Some(Self::Bitmap { width, height, hotspot_x: u16le(5).min(width - 1), hotspot_y: u16le(7).min(height - 1), rgba })
            }
            _ => None,
        }
    }
}

/// Högst så många separata ändrade områden; fler slås ihop till ett omslutande.
const MAX_DIRTY: usize = 32;

fn union(a: (u16, u16, u16, u16), b: (u16, u16, u16, u16)) -> (u16, u16, u16, u16) {
    let x0 = a.0.min(b.0);
    let y0 = a.1.min(b.1);
    let x1 = (u32::from(a.0) + u32::from(a.2)).max(u32::from(b.0) + u32::from(b.2));
    let y1 = (u32::from(a.1) + u32::from(a.3)).max(u32::from(b.1) + u32::from(b.3));
    (x0, y0, (x1 - u32::from(x0)) as u16, (y1 - u32::from(y0)) as u16)
}

/// Överlappar eller ligger områdena inom `gap` pixlar från varandra?
fn near(a: (u16, u16, u16, u16), b: (u16, u16, u16, u16), gap: u32) -> bool {
    let (ax0, ay0, ax1, ay1) = (u32::from(a.0), u32::from(a.1), u32::from(a.0) + u32::from(a.2), u32::from(a.1) + u32::from(a.3));
    let (bx0, by0, bx1, by1) = (u32::from(b.0), u32::from(b.1), u32::from(b.0) + u32::from(b.2), u32::from(b.1) + u32::from(b.3));
    ax0 <= bx1 + gap && bx0 <= ax1 + gap && ay0 <= by1 + gap && by0 <= ay1 + gap
}

impl Framebuffer {
    /// En uppdatering från servern är komplett: väck tråden som skickar bilden vidare.
    pub fn wake(&self) {
        if let Some(t) = &self.waker {
            t.unpark();
        }
    }

    /// Byter muspekare (räknar upp `pointer_generation` bara vid faktisk ändring).
    pub fn set_pointer(&mut self, pointer: RemotePointer) {
        if self.pointer != pointer {
            self.pointer = pointer;
            self.pointer_generation += 1;
        }
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        self.rgba = vec![0; width as usize * height as usize * 4];
        self.generation += 1;
        self.dirty.clear();
        self.mark_dirty(0, 0, width, height);
    }

    /// Markerar ett område som ändrat (klipps mot bilden) och räknar upp `generation`.
    pub fn mark_dirty(&mut self, x: u16, y: u16, w: u16, h: u16) {
        if x >= self.width || y >= self.height || w == 0 || h == 0 {
            return;
        }
        let mut r = (x, y, w.min(self.width - x), h.min(self.height - y));
        // Slå ihop med närliggande områden tills inget mer överlappar.
        let mut i = 0;
        while i < self.dirty.len() {
            if near(self.dirty[i], r, 16) {
                r = union(self.dirty.swap_remove(i), r);
                i = 0;
            } else {
                i += 1;
            }
        }
        self.dirty.push(r);
        if self.dirty.len() > MAX_DIRTY {
            let all = self.dirty.drain(..).reduce(union).unwrap_or(r);
            self.dirty.push(all);
        }
    }

    /// Tar ut de ändrade områdena sedan förra anropet.
    pub fn take_dirty(&mut self) -> Vec<(u16, u16, u16, u16)> {
        std::mem::take(&mut self.dirty)
    }

    /// Kopierar in en RGBA-rektangel. Delar utanför bilden klipps bort.
    pub fn blit(&mut self, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        let (fw, fh) = (self.width as usize, self.height as usize);
        let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
        if x >= fw || y >= fh || rgba.len() < w * h * 4 {
            return;
        }
        let cw = w.min(fw - x);
        for row in 0..h.min(fh - y) {
            let s = row * w * 4;
            let d = ((y + row) * fw + x) * 4;
            self.rgba[d..d + cw * 4].copy_from_slice(&rgba[s..s + cw * 4]);
        }
        self.generation += 1;
        self.mark_dirty(x as u16, y as u16, w as u16, h as u16);
    }

    /// Antal pixlar som inte är svarta (används av tester för att se att något ritats).
    pub fn non_black_pixels(&self) -> usize {
        self.rgba.as_chunks::<4>().0.iter().filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0).count()
    }
}

/// Tangenter som inte motsvaras av ett tecken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
    Shift,
    Ctrl,
    Alt,
    Meta,
}

impl NamedKey {
    /// X11-keysym (VNC).
    pub fn keysym(self) -> u32 {
        match self {
            NamedKey::Enter => 0xff0d,
            NamedKey::Backspace => 0xff08,
            NamedKey::Tab => 0xff09,
            NamedKey::Escape => 0xff1b,
            NamedKey::Up => 0xff52,
            NamedKey::Down => 0xff54,
            NamedKey::Left => 0xff51,
            NamedKey::Right => 0xff53,
            NamedKey::Home => 0xff50,
            NamedKey::End => 0xff57,
            NamedKey::PageUp => 0xff55,
            NamedKey::PageDown => 0xff56,
            NamedKey::Insert => 0xff63,
            NamedKey::Delete => 0xffff,
            NamedKey::F(n) => 0xffbe + u32::from(n.clamp(1, 12)) - 1,
            NamedKey::Shift => 0xffe1,
            NamedKey::Ctrl => 0xffe3,
            NamedKey::Alt => 0xffe9,
            NamedKey::Meta => 0xffeb,
        }
    }

    /// PC/AT set 1-scancode och om den är "extended" (RDP).
    pub fn scancode(self) -> (u16, bool) {
        match self {
            NamedKey::Enter => (0x1c, false),
            NamedKey::Backspace => (0x0e, false),
            NamedKey::Tab => (0x0f, false),
            NamedKey::Escape => (0x01, false),
            NamedKey::Up => (0x48, true),
            NamedKey::Down => (0x50, true),
            NamedKey::Left => (0x4b, true),
            NamedKey::Right => (0x4d, true),
            NamedKey::Home => (0x47, true),
            NamedKey::End => (0x4f, true),
            NamedKey::PageUp => (0x49, true),
            NamedKey::PageDown => (0x51, true),
            NamedKey::Insert => (0x52, true),
            NamedKey::Delete => (0x53, true),
            NamedKey::F(n) => match n.clamp(1, 12) {
                n @ 1..=10 => (0x3a + u16::from(n), false),
                11 => (0x57, false),
                _ => (0x58, false),
            },
            NamedKey::Shift => (0x2a, false),
            NamedKey::Ctrl => (0x1d, false),
            NamedKey::Alt => (0x38, false),
            NamedKey::Meta => (0x5b, true),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteInput {
    /// Ett skrivet tecken (tryck och släpp).
    Text(char),
    Key { key: NamedKey, down: bool },
    /// Fysisk tangent som PC/AT set 1-scancode (RDP; tolkas av servern med klientens layout,
    /// som i mstsc). VNC har inga scancodes och ignorerar händelsen.
    Scancode { code: u16, extended: bool, down: bool },
    /// Begär ny skrivbordsstorlek under sessionen (RDP: Display Control, VNC: SetDesktopSize).
    /// `scale` är skalningen i procent (100 = ingen), som RDP-servern kan använda.
    Resize { width: u16, height: u16, scale: u16 },
    MouseMove { x: u16, y: u16 },
    /// 0 vänster, 1 höger, 2 mitten, 3 bakåt (X1), 4 framåt (X2).
    MouseButton { button: u8, down: bool },
    /// Positivt = upp.
    Wheel { delta: i16 },
    /// Urklippstext till fjärrsidan.
    Clipboard(String),
    /// Kopierade filer och mappar (fullständiga lokala sökvägar) som erbjuds fjärrsidan att
    /// klistra in. Bara RDP; andra protokoll hoppar över dem.
    ClipboardFiles(Vec<String>),
    Close,
}

pub struct GraphicHandle {
    pub framebuffer: Arc<Mutex<Framebuffer>>,
    pub input: UnboundedSender<RemoteInput>,
    pub events: UnboundedReceiver<SessionEvent>,
}

impl GraphicHandle {
    pub fn send(&self, input: RemoteInput) {
        let _ = self.input.send(input);
    }
    pub fn close(&self) {
        let _ = self.input.send(RemoteInput::Close);
    }
}

/// X11-keysym för ett tecken (Latin-1 direkt, annars Unicode-keysym).
pub fn keysym_for_char(c: char) -> u32 {
    let code = c as u32;
    if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) { code } else { 0x0100_0000 | code }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_clips_to_framebuffer() {
        let mut f = Framebuffer::default();
        f.resize(4, 3);
        f.blit(2, 1, 3, 3, &[255; 3 * 3 * 4]);
        assert_eq!(f.non_black_pixels(), 2 * 2);
        f.blit(9, 9, 1, 1, &[255; 4]);
        assert_eq!(f.non_black_pixels(), 4);
    }

    #[test]
    fn dirty_regions_merge_and_clip() {
        let mut f = Framebuffer::default();
        f.resize(100, 100);
        assert_eq!(f.take_dirty(), vec![(0, 0, 100, 100)]);
        assert!(f.take_dirty().is_empty());
        f.blit(0, 0, 2, 2, &[1; 16]);
        f.blit(10, 0, 2, 2, &[1; 16]); // inom 16 px: slås ihop
        f.blit(80, 80, 30, 30, &[1; 30 * 30 * 4]); // klipps mot kanten
        let mut d = f.take_dirty();
        d.sort();
        assert_eq!(d, vec![(0, 0, 12, 2), (80, 80, 20, 20)]);
        for i in 0..40u16 {
            f.mark_dirty((i % 5) * 20, (i / 5) * 12, 1, 1);
        }
        let d = f.take_dirty();
        assert!(d.len() <= MAX_DIRTY, "{d:?}");
        f.mark_dirty(200, 0, 5, 5); // utanför
        assert!(f.take_dirty().is_empty());
    }

    #[test]
    fn key_tables() {
        assert_eq!(NamedKey::F(1).keysym(), 0xffbe);
        assert_eq!(NamedKey::F(12).keysym(), 0xffc9);
        assert_eq!(NamedKey::F(10).scancode(), (0x44, false));
        assert_eq!(NamedKey::F(12).scancode(), (0x58, false));
        assert_eq!(NamedKey::Up.scancode(), (0x48, true));
        assert_eq!(keysym_for_char('a'), 0x61);
        assert_eq!(keysym_for_char('å'), 0xe5);
        assert_eq!(keysym_for_char('€'), 0x0100_20ac);
    }
}
