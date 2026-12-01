//! Terminalemuleringar: VT100, VT102, VT220,
//! VT320, Linux, ANSI, SCO ANSI, Wyse 50/60, TVI910/925, TN3270 och Xterm.
//!
//! Webbvyn (xterm.js) och [`crate::Terminal`] tolkar xterm-sekvenser. Allt som skiljer en
//! emulering från xterm översätts här, i Rust, innan byteströmmen når någon av dem:
//!
//! - [`StreamFilter`]: data från servern → xterm-kompatibel ström. 8-bitars C1-styrtecken
//!   (VT220/VT320), SCO ANSI:s färgsekvenser (`CSI = n F/G`), svar på DA/DECID per emulering,
//!   S8C1T, lägesväxlingsfiltret ("Mode switching") och "Display tab as".
//!   Wyse 50/60 och TVI910/925 är inte ANSI-terminaler och översätts helt (se [`crate::wyse`]).
//! - [`encode_emu_key`]: tangenter → bytes per emulering (funktionstangenter, tangentbordets
//!   numeriska del och redigeringstangenterna), enligt terminalernas manualer.
//!
//! TN3270 är ett eget protokoll med eget skärmminne, se [`crate::tn3270`].

use crate::wyse::WyseTranslator;

/// En terminalemulering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Emulation {
    #[default]
    Xterm,
    Vt100,
    Vt102,
    Vt220,
    Vt320,
    Linux,
    Ansi,
    ScoAnsi,
    Wyse50,
    Wyse60,
    Tvi910,
    Tvi925,
    Tn3270,
    Dumb,
}

impl Emulation {
    /// Tolkar terminaltypen i anslutningens inställningar (`vt220`, `scoansi`, `wy50`, `tvi925`,
    /// `tn3270` …) eller visningsnamnen (`VT220`, `SCO ANSI`, `WYSE50`, `TVI925`, `TN3270`).
    /// Okända namn räknas som xterm (byteströmmen lämnas orörd).
    pub fn from_name(name: &str) -> Emulation {
        let n: String = name.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        match n.as_str() {
            "vt100" => Emulation::Vt100,
            "vt102" => Emulation::Vt102,
            "vt220" => Emulation::Vt220,
            "vt320" => Emulation::Vt320,
            "linux" => Emulation::Linux,
            "ansi" => Emulation::Ansi,
            "scoansi" => Emulation::ScoAnsi,
            "wy50" | "wyse50" => Emulation::Wyse50,
            "wy60" | "wyse60" => Emulation::Wyse60,
            "tvi910" => Emulation::Tvi910,
            "tvi925" => Emulation::Tvi925,
            n if n.starts_with("tn3270") || n.starts_with("ibm3278") => Emulation::Tn3270,
            "dumb" => Emulation::Dumb,
            _ => Emulation::Xterm,
        }
    }

    /// Kortnamnet som webbvyn och inställningarna använder.
    pub fn name(self) -> &'static str {
        match self {
            Emulation::Xterm => "xterm",
            Emulation::Vt100 => "vt100",
            Emulation::Vt102 => "vt102",
            Emulation::Vt220 => "vt220",
            Emulation::Vt320 => "vt320",
            Emulation::Linux => "linux",
            Emulation::Ansi => "ansi",
            Emulation::ScoAnsi => "scoansi",
            Emulation::Wyse50 => "wy50",
            Emulation::Wyse60 => "wy60",
            Emulation::Tvi910 => "tvi910",
            Emulation::Tvi925 => "tvi925",
            Emulation::Tn3270 => "tn3270",
            Emulation::Dumb => "dumb",
        }
    }

    /// Wyse- och TVI-terminalerna (inte ANSI; strömmen översätts helt).
    pub fn is_wyse_family(self) -> bool {
        matches!(self, Emulation::Wyse50 | Emulation::Wyse60 | Emulation::Tvi910 | Emulation::Tvi925)
    }

    /// VT220 och VT320 tolkar 8-bitars C1-styrtecken (0x80–0x9F) och kan svara med dem (S8C1T).
    pub fn supports_c1(self) -> bool {
        matches!(self, Emulation::Vt220 | Emulation::Vt320)
    }

    /// Svar på primär DA (`CSI c`, `CSI 0 c`) och DECID (`ESC Z`), i 7-bitarsform.
    ///
    /// VT100 med AVO (`?1;2`), VT102 (`?6`), VT220 nivå 2 och VT320 nivå 3 med 132 kolumner,
    /// skrivare, selektiv radering, användardefinierade tangenter och nationella teckensatser
    /// (`;1;2;6;7;8;9`), Linux-konsolen (`?6`, som VT102) och ANSI som VT100. SCO-konsolen och
    /// en dum terminal svarar inte.
    ///
    /// Xterm-emuleringen svarar DA1 `CSI ?62;1;2;6;7;8;9c` (samma som VT220-svaret här) och DA2
    /// `CSI >1;136;0c`, enligt en publicerad vttest-mätning i ncurses `terminfo.src`
    /// (<https://invisible-island.net/datafiles/current/terminfo.src.gz>); filtret besvarar frågan
    /// och släpper den inte vidare till `Terminal`/xterm.js. Svaren för ANSI, SCO ANSI,
    /// VT100/VT102/VT320 och Linux: de följer respektive DEC-terminal och ANSI som VT100;
    /// SCO-konsolen (SCO OpenServer `scoansi`) har ingen DA och svarar inte.
    pub fn primary_da(self) -> Option<&'static [u8]> {
        Some(match self {
            Emulation::Vt100 | Emulation::Ansi => b"\x1b[?1;2c",
            Emulation::Vt102 | Emulation::Linux => b"\x1b[?6c",
            Emulation::Vt220 => b"\x1b[?62;1;2;6;7;8;9c",
            Emulation::Vt320 => b"\x1b[?63;1;2;6;7;8;9c",
            // Xterm-läge (vttest, ncurses terminfo.src): som VT220.
            Emulation::Xterm => b"\x1b[?62;1;2;6;7;8;9c",
            _ => return None,
        })
    }

    /// Svar på sekundär DA (`CSI > c`): terminaltyp och firmwareversion. Bara VT220 (`1`) och
    /// VT320 (`24`) svarar; VT100/VT102, Linux-konsolen och SCO svarar inte.
    pub fn secondary_da(self) -> Option<&'static [u8]> {
        Some(match self {
            Emulation::Vt220 => b"\x1b[>1;10;0c",
            Emulation::Vt320 => b"\x1b[>24;10;0c",
            // Xterm-läge (samma källa).
            Emulation::Xterm => b"\x1b[>1;136;0c",
            _ => return None,
        })
    }
}

/// Byter `ESC [` mot 8-bitars CSI (0x9B) och `ESC O` mot SS3 (0x8F) när S8C1T är på.
pub fn to_c1(seq: &[u8], c1_8bit: bool) -> Vec<u8> {
    if !c1_8bit {
        return seq.to_vec();
    }
    let mut out = Vec::with_capacity(seq.len());
    let mut i = 0;
    while i < seq.len() {
        if seq[i] == 0x1b && i + 1 < seq.len() && (0x40..=0x5f).contains(&seq[i + 1]) {
            out.push(seq[i + 1] + 0x40);
            i += 2;
        } else {
            out.push(seq[i]);
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Data från servern
// ---------------------------------------------------------------------------

/// Alternativ för hur mottagen data tolkas (emuleringens avancerade alternativ och lägen).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterOptions {
    /// "Display tab as": text som visas i stället för ett tabbtecken.
    pub tab_as: Option<String>,
    /// "Enable 80/132 column switching" (DECCOLM, `CSI ? 3 h/l`).
    pub allow_132_columns: bool,
    /// "Enable cursor key mode switching" (DECCKM, `CSI ? 1 h/l`).
    pub allow_cursor_keys: bool,
    /// "Enable keypad mode switching" (DECKPAM/DECKPNM `ESC =`/`ESC >`, DECNKM `CSI ? 66 h/l`).
    pub allow_keypad: bool,
    /// "Enable line wrap mode switching" (DECAWM, `CSI ? 7 h/l`).
    pub allow_line_wrap: bool,
    /// "Enable alternate screen switching" (`CSI ? 47/1047/1049 h/l`).
    pub allow_alt_screen: bool,
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self { tab_as: None, allow_132_columns: true, allow_cursor_keys: true, allow_keypad: true, allow_line_wrap: true, allow_alt_screen: true }
    }
}

impl FilterOptions {
    fn mode_allowed(&self, mode: u32) -> bool {
        match mode {
            1 => self.allow_cursor_keys,
            3 => self.allow_132_columns,
            7 => self.allow_line_wrap,
            66 => self.allow_keypad,
            47 | 1047 | 1049 => self.allow_alt_screen,
            _ => true,
        }
    }
}

/// Resultatet av [`StreamFilter::feed`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Filtered {
    /// Xterm-kompatibel ström till webbvyn och [`crate::Terminal`].
    pub display: Vec<u8>,
    /// Svar till servern (DA, DECID, Wyse-identifiering).
    pub reply: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AState {
    Ground,
    Esc,
    Csi,
    /// OSC, DCS, APC, PM, SOS: skickas vidare orörda till ST/BEL.
    Str,
    StrEsc,
}

/// Översätter data från servern till en xterm-kompatibel ström enligt emuleringen.
#[derive(Debug)]
pub struct StreamFilter {
    emu: Emulation,
    opts: FilterOptions,
    state: AState,
    seq: Vec<u8>,
    /// Fortsättningsbytes som återstår i ett UTF-8-tecken (C1 känns bara igen mellan tecken).
    utf8_need: u8,
    /// Ett `0xC2` väntar: `C2 80`–`C2 9F` är ett C1-tecken i UTF-8 (U+0080–U+009F).
    pending_c2: bool,
    c1_8bit: bool,
    wyse: Option<WyseTranslator>,
}

impl StreamFilter {
    pub fn new(emu: Emulation, opts: FilterOptions) -> StreamFilter {
        let wyse = emu.is_wyse_family().then(|| WyseTranslator::new(emu));
        StreamFilter { emu, opts, state: AState::Ground, seq: Vec::new(), utf8_need: 0, pending_c2: false, c1_8bit: false, wyse }
    }

    pub fn emulation(&self) -> Emulation {
        self.emu
    }

    /// S8C1T är på (`ESC SP G`): svar och tangenter skickas med 8-bitars C1.
    pub fn c1_8bit(&self) -> bool {
        self.c1_8bit
    }

    /// Översätter mottagen data (efter teckenkodningen, alltså UTF-8).
    pub fn feed(&mut self, data: &[u8]) -> Filtered {
        let mut out = Filtered::default();
        if let Some(w) = self.wyse.as_mut() {
            w.feed(data, &mut out, self.opts.tab_as.as_deref());
            return out;
        }
        for &b in data {
            self.step(b, &mut out);
        }
        out
    }

    fn step(&mut self, b: u8, out: &mut Filtered) {
        match self.state {
            AState::Ground => self.ground(b, out),
            AState::Esc => match b {
                0x20..=0x2f => self.seq.push(b),
                b'[' if self.seq.len() == 1 => {
                    self.seq.push(b);
                    self.state = AState::Csi;
                }
                b']' | b'P' | b'_' | b'^' | b'X' if self.seq.len() == 1 => {
                    out.display.extend_from_slice(&[0x1b, b]);
                    self.seq.clear();
                    self.state = AState::Str;
                }
                0x30..=0x7e => {
                    self.seq.push(b);
                    self.state = AState::Ground;
                    self.esc_done(out);
                }
                0x1b => {
                    out.display.append(&mut self.seq);
                    self.seq.push(0x1b);
                }
                0x18 | 0x1a => {
                    out.display.append(&mut self.seq);
                    out.display.push(b);
                    self.state = AState::Ground;
                }
                // C0 inuti en sekvens utförs direkt (som i en riktig VT).
                _ => out.display.push(b),
            },
            AState::Csi => match b {
                0x20..=0x3f => {
                    self.seq.push(b);
                    if self.seq.len() > 256 {
                        out.display.append(&mut self.seq);
                        self.state = AState::Ground;
                    }
                }
                0x40..=0x7e => {
                    self.seq.push(b);
                    self.state = AState::Ground;
                    self.csi_done(out);
                }
                0x1b => {
                    out.display.append(&mut self.seq);
                    self.seq.push(0x1b);
                    self.state = AState::Esc;
                }
                0x18 | 0x1a => {
                    out.display.append(&mut self.seq);
                    out.display.push(b);
                    self.state = AState::Ground;
                }
                _ => out.display.push(b),
            },
            AState::Str => match b {
                0x07 => {
                    out.display.push(b);
                    self.state = AState::Ground;
                }
                0x1b => self.state = AState::StrEsc,
                0x9c if self.emu.supports_c1() && self.utf8_need == 0 => {
                    out.display.extend_from_slice(b"\x1b\\");
                    self.state = AState::Ground;
                }
                _ => {
                    self.track_utf8(b);
                    out.display.push(b);
                }
            },
            AState::StrEsc => {
                if b == b'\\' {
                    out.display.extend_from_slice(b"\x1b\\");
                    self.state = AState::Ground;
                } else {
                    // ESC avbryter strängen och inleder en ny sekvens.
                    out.display.extend_from_slice(b"\x1b\\");
                    self.seq.clear();
                    self.seq.push(0x1b);
                    self.state = AState::Esc;
                    self.step(b, out);
                }
            }
        }
    }

    fn track_utf8(&mut self, b: u8) {
        self.utf8_need = match b {
            0xc0..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf7 => 3,
            0x80..=0xbf => self.utf8_need.saturating_sub(1),
            _ => 0,
        };
    }

    fn ground(&mut self, b: u8, out: &mut Filtered) {
        if self.emu.supports_c1() {
            if self.pending_c2 {
                self.pending_c2 = false;
                if (0x80..=0x9f).contains(&b) {
                    self.utf8_need = 0;
                    self.c1(b, out);
                    return;
                }
                out.display.push(0xc2);
                self.utf8_need = 1;
            }
            if self.utf8_need == 0 && b == 0xc2 {
                self.pending_c2 = true;
                return;
            }
            if self.utf8_need == 0 && (0x80..=0x9f).contains(&b) {
                self.c1(b, out);
                return;
            }
        }
        self.track_utf8(b);
        match b {
            0x1b => {
                self.seq.clear();
                self.seq.push(0x1b);
                self.state = AState::Esc;
            }
            0x09 if self.opts.tab_as.is_some() => out.display.extend_from_slice(self.opts.tab_as.as_deref().unwrap_or("").as_bytes()),
            // SCO-konsolen har inga teckensatsbyten: SO/SI ignoreras.
            0x0e | 0x0f if self.emu == Emulation::ScoAnsi => {}
            _ => out.display.push(b),
        }
    }

    /// Ett 8-bitars C1-styrtecken blir motsvarande 7-bitars `ESC Fe`.
    fn c1(&mut self, b: u8, out: &mut Filtered) {
        let fe = b - 0x40;
        match b {
            0x9b => {
                self.seq.clear();
                self.seq.extend_from_slice(b"\x1b[");
                self.state = AState::Csi;
            }
            0x90 | 0x98 | 0x9d | 0x9e | 0x9f => {
                out.display.extend_from_slice(&[0x1b, fe]);
                self.state = AState::Str;
            }
            _ => out.display.extend_from_slice(&[0x1b, fe]),
        }
    }

    fn reply(&self, seq: &[u8], out: &mut Filtered) {
        out.reply.extend_from_slice(&to_c1(seq, self.c1_8bit));
    }

    fn esc_done(&mut self, out: &mut Filtered) {
        let seq = std::mem::take(&mut self.seq);
        match &seq[1..] {
            // S8C1T/S7C1T: svaren skickas med 8- respektive 7-bitars C1.
            b" G" if self.emu.supports_c1() => self.c1_8bit = true,
            b" F" if self.emu.supports_c1() => self.c1_8bit = false,
            // DECID svarar som primär DA.
            b"Z" if self.emu != Emulation::Xterm => {
                if let Some(da) = self.emu.primary_da() {
                    self.reply(da, out);
                }
            }
            b"=" | b">" if !self.opts.allow_keypad => {}
            _ => out.display.extend_from_slice(&seq),
        }
    }

    fn csi_done(&mut self, out: &mut Filtered) {
        let seq = std::mem::take(&mut self.seq);
        let body = &seq[2..seq.len() - 1];
        let fin = seq[seq.len() - 1];
        let (prefix, rest) = match body.first() {
            Some(&p @ (b'<' | b'=' | b'>' | b'?')) => (Some(p), &body[1..]),
            _ => (None, body),
        };
        let split = rest.iter().position(|b| (0x20..=0x2f).contains(b)).unwrap_or(rest.len());
        let (params, inter) = rest.split_at(split);
        let params = std::str::from_utf8(params).unwrap_or("");
        // Primär och sekundär DA besvaras per emulering, även Xterm (med det publicerade svaret), och
        // frågan når inte renderaren: varken Terminal eller xterm.js svarar då en gång till.
        if fin == b'c' && inter.is_empty() && matches!(params, "" | "0") {
            match prefix {
                None => {
                    if let Some(da) = self.emu.primary_da() {
                        self.reply(da, out);
                    }
                    return;
                }
                Some(b'>') => {
                    if let Some(da) = self.emu.secondary_da() {
                        self.reply(da, out);
                    }
                    return;
                }
                _ => {}
            }
        }
        // Lägesväxlingsfiltret ("Mode switching").
        if prefix == Some(b'?') && inter.is_empty() && (fin == b'h' || fin == b'l') {
            let modes: Vec<&str> = params.split(';').collect();
            let kept: Vec<&str> = modes.iter().copied().filter(|m| self.opts.mode_allowed(m.parse().unwrap_or(0))).collect();
            if kept.len() == modes.len() {
                out.display.extend_from_slice(&seq);
            } else if !kept.is_empty() {
                out.display.extend_from_slice(format!("\x1b[?{}{}", kept.join(";"), fin as char).as_bytes());
            }
            return;
        }
        // SCO ANSI: `CSI = n F` förgrund, `CSI = n G` bakgrund (PC-färgordning); övriga
        // `CSI =`-sekvenser (ram, ljud, markörtyp) har ingen motsvarighet och ignoreras.
        if self.emu == Emulation::ScoAnsi && prefix == Some(b'=') {
            let n: u8 = params.split(';').next().and_then(|p| p.parse().ok()).unwrap_or(0);
            const PC_TO_ANSI: [u8; 8] = [0, 4, 2, 6, 1, 5, 3, 7];
            let idx = PC_TO_ANSI[(n & 7) as usize];
            let bright = n & 8 != 0;
            match fin {
                b'F' => out.display.extend_from_slice(format!("\x1b[{}m", if bright { 90 } else { 30 } + idx).as_bytes()),
                b'G' => out.display.extend_from_slice(format!("\x1b[{}m", if bright { 100 } else { 40 } + idx).as_bytes()),
                _ => {}
            }
            return;
        }
        out.display.extend_from_slice(&seq);
    }
}

// ---------------------------------------------------------------------------
// Tangenter
// ---------------------------------------------------------------------------

/// En tangent från webbvyn (KeyboardEvent.key, eller .code för tangentbordets numeriska del).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmuKey {
    F(u8),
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
    Enter,
    Backspace,
    Tab,
    Escape,
    Pause,
    /// Siffra 0–9 på den numeriska delen.
    KpDigit(u8),
    KpDecimal,
    KpEnter,
    KpAdd,
    KpSubtract,
    KpMultiply,
    KpDivide,
    NumLock,
}

impl EmuKey {
    /// Tolkar webbvyns namn: `F1`–`F24`, `ArrowUp`, `Home`, `PageUp`, `Insert`, `Delete`,
    /// `Enter`, `Backspace`, `Tab`, `Escape`, `Pause`, `Numpad0`–`Numpad9`, `NumpadDecimal`,
    /// `NumpadEnter`, `NumpadAdd`, `NumpadSubtract`, `NumpadMultiply`, `NumpadDivide`, `NumLock`.
    pub fn from_name(name: &str) -> Option<EmuKey> {
        if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
            return (1..=24).contains(&n).then_some(EmuKey::F(n));
        }
        if let Some(d) = name.strip_prefix("Numpad").and_then(|d| d.parse::<u8>().ok()) {
            return (d <= 9).then_some(EmuKey::KpDigit(d));
        }
        Some(match name {
            "ArrowUp" | "Up" => EmuKey::Up,
            "ArrowDown" | "Down" => EmuKey::Down,
            "ArrowLeft" | "Left" => EmuKey::Left,
            "ArrowRight" | "Right" => EmuKey::Right,
            "Home" => EmuKey::Home,
            "End" => EmuKey::End,
            "PageUp" => EmuKey::PageUp,
            "PageDown" => EmuKey::PageDown,
            "Insert" => EmuKey::Insert,
            "Delete" => EmuKey::Delete,
            "Enter" => EmuKey::Enter,
            "Backspace" => EmuKey::Backspace,
            "Tab" => EmuKey::Tab,
            "Escape" => EmuKey::Escape,
            "Pause" => EmuKey::Pause,
            "NumpadDecimal" => EmuKey::KpDecimal,
            "NumpadEnter" => EmuKey::KpEnter,
            "NumpadAdd" => EmuKey::KpAdd,
            "NumpadSubtract" => EmuKey::KpSubtract,
            "NumpadMultiply" => EmuKey::KpMultiply,
            "NumpadDivide" => EmuKey::KpDivide,
            "NumLock" => EmuKey::NumLock,
            _ => return None,
        })
    }
}

/// Modifierare för [`encode_emu_key`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmuMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Terminalens lägen som påverkar tangenterna.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECCKM: piltangenterna skickar `SS3 A` i stället för `CSI A`.
    pub app_cursor: bool,
    /// DECKPAM: den numeriska delen skickar `SS3 p`–`SS3 y` i stället för siffror.
    pub app_keypad: bool,
    /// S8C1T: 8-bitars CSI/SS3.
    pub c1_8bit: bool,
}

/// Lokala tangentåtgärder (`SB_PAGE_UP`, `SB_END`, `TN_BREAK` …).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalAction {
    ScrollPageUp,
    ScrollPageDown,
    ScrollLineUp,
    ScrollLineDown,
    ScrollEnd,
    /// Telnet Break (VT220 F5, Wyse Ctrl+Pause).
    Break,
    /// Tangenten gör inget (VT220 F1 Hold Screen, F2 Print Screen …).
    Nothing,
}

impl LocalAction {
    pub fn name(self) -> &'static str {
        match self {
            LocalAction::ScrollPageUp => "scrollPageUp",
            LocalAction::ScrollPageDown => "scrollPageDown",
            LocalAction::ScrollLineUp => "scrollLineUp",
            LocalAction::ScrollLineDown => "scrollLineDown",
            LocalAction::ScrollEnd => "scrollEnd",
            LocalAction::Break => "break",
            LocalAction::Nothing => "nothing",
        }
    }
}

/// Vad en tangent ger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOutput {
    Send(Vec<u8>),
    Local(LocalAction),
}

fn csi(s: &str, m: KeyModes) -> KeyOutput {
    KeyOutput::Send(to_c1(format!("\x1b[{s}").as_bytes(), m.c1_8bit))
}

fn ss3(c: char, m: KeyModes) -> KeyOutput {
    KeyOutput::Send(to_c1(format!("\x1bO{c}").as_bytes(), m.c1_8bit))
}

fn send(b: &[u8]) -> KeyOutput {
    KeyOutput::Send(b.to_vec())
}

/// VT220-funktionstangenternas koder (F6–F20; F1–F5 finns inte på en VT220).
fn vt_fkey_code(n: u8) -> Option<u8> {
    Some(match n {
        1..=5 => 10 + n,
        6..=10 => 11 + n,
        11..=14 => 12 + n,
        15 | 16 => 13 + n,
        17..=20 => 14 + n,
        _ => return None,
    })
}

fn cursor_key(key: EmuKey, m: KeyModes) -> Option<KeyOutput> {
    let c = match key {
        EmuKey::Up => 'A',
        EmuKey::Down => 'B',
        EmuKey::Right => 'C',
        EmuKey::Left => 'D',
        _ => return None,
    };
    Some(if m.app_cursor { ss3(c, m) } else { csi(&c.to_string(), m) })
}

/// Den numeriska delen på en VT100/VT220: PF1–PF4 (NumLock, /, *, -), komma (+), minus
/// (Ctrl++), Enter, punkt och siffror – numeriskt eller i applikationsläge (DECKPAM).
fn vt_keypad(key: EmuKey, mods: EmuMods, m: KeyModes) -> Option<KeyOutput> {
    let kp = |num: &str, app: char| if m.app_keypad { ss3(app, m) } else { send(num.as_bytes()) };
    Some(match key {
        EmuKey::NumLock => ss3('P', m),
        EmuKey::KpDivide => ss3('Q', m),
        EmuKey::KpMultiply => ss3('R', m),
        EmuKey::KpSubtract => ss3('S', m),
        EmuKey::KpAdd if mods.ctrl => kp("-", 'm'),
        EmuKey::KpAdd => kp(",", 'l'),
        EmuKey::KpEnter => kp("\r", 'M'),
        EmuKey::KpDecimal => kp(".", 'n'),
        EmuKey::KpDigit(d) => kp(&d.to_string(), (b'p' + d) as char),
        _ => return None,
    })
}

/// xterm-kodning (för tangenter som emuleringen inte definierar).
fn xterm_key(key: EmuKey, mods: EmuMods, m: KeyModes) -> KeyOutput {
    let p = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let tilde = |n: u8| if p > 1 { csi(&format!("{n};{p}~"), m) } else { csi(&format!("{n}~"), m) };
    let letter = |c: char| if p > 1 { csi(&format!("1;{p}{c}"), m) } else if m.app_cursor { ss3(c, m) } else { csi(&c.to_string(), m) };
    match key {
        EmuKey::Up => letter('A'),
        EmuKey::Down => letter('B'),
        EmuKey::Right => letter('C'),
        EmuKey::Left => letter('D'),
        EmuKey::Home => letter('H'),
        EmuKey::End => letter('F'),
        EmuKey::Insert => tilde(2),
        EmuKey::Delete => tilde(3),
        EmuKey::PageUp => tilde(5),
        EmuKey::PageDown => tilde(6),
        EmuKey::F(n @ 1..=4) => {
            let c = (b'P' + n - 1) as char;
            if p > 1 { csi(&format!("1;{p}{c}"), m) } else { ss3(c, m) }
        }
        EmuKey::F(n) => match vt_fkey_code(n.min(20)) {
            Some(code) if n <= 12 => tilde(code),
            _ => KeyOutput::Local(LocalAction::Nothing),
        },
        EmuKey::Enter | EmuKey::KpEnter => send(b"\r"),
        EmuKey::Backspace => send(if mods.ctrl { b"\x08" } else { b"\x7f" }),
        EmuKey::Tab if mods.shift => csi("Z", m),
        EmuKey::Tab => send(b"\t"),
        EmuKey::Escape => send(b"\x1b"),
        EmuKey::Pause => KeyOutput::Local(LocalAction::Nothing),
        EmuKey::KpDigit(d) => send(&[b'0' + d]),
        EmuKey::KpDecimal => send(b"."),
        EmuKey::KpAdd => send(b"+"),
        EmuKey::KpSubtract => send(b"-"),
        EmuKey::KpMultiply => send(b"*"),
        EmuKey::KpDivide => send(b"/"),
        EmuKey::NumLock => KeyOutput::Local(LocalAction::Nothing),
    }
}

/// Scrollning i den lokala historiken (`SB_*`-åtgärderna).
fn scroll_key(key: EmuKey, mods: EmuMods) -> Option<KeyOutput> {
    Some(KeyOutput::Local(match (key, mods.ctrl) {
        (EmuKey::PageUp, false) => LocalAction::ScrollPageUp,
        (EmuKey::PageDown, false) => LocalAction::ScrollPageDown,
        (EmuKey::PageUp, true) => LocalAction::ScrollLineUp,
        (EmuKey::PageDown, true) => LocalAction::ScrollLineDown,
        (EmuKey::End, false) => LocalAction::ScrollEnd,
        _ => return None,
    }))
}

/// Kodar en tangent för emuleringen.
///
/// - VT100/VT102 (`vt100.key`): F1–F4 = PF1–PF4, Delete = DEL, PageUp/PageDown/End rullar
///   historiken, numeriska delen som en VT100 (NumLock / * - = PF1–PF4, + = komma).
/// - VT220/VT320 (`vt220.key`): F6–F12 och Skift+F1–F10 = F11–F20 (`CSI 17~` …), F1/F2
///   lokala (Hold Screen/Print Screen), F3/F4 = PF3/PF4, F5 = Break, redigeringsblocket i VT220-läget
///   (Insert = Find, Home = Insert Here, PageUp = Remove, Delete = Select, End = Prev Screen,
///   PageDown = Next Screen), numeriska delen som VT100, 8-bitars CSI/SS3 efter S8C1T.
/// - Linux (Linux-konsolen): F1–F5 = `CSI [ A`–`CSI [ E`, F6–F12 och Skift+F som VT220,
///   Home/End = `CSI 1~`/`CSI 4~`.
/// - ANSI och SCO ANSI (SCO-konsolen): F1–F12 = `CSI M`–`CSI X`, Skift = `CSI Y`–`CSI j`,
///   Ctrl = `CSI k`–`CSI v`, Ctrl+Skift = `CSI w`–`CSI {`, Home `CSI H`, End `CSI F`,
///   PageUp `CSI I`, PageDown `CSI G`, Insert `CSI L`, Delete DEL.
/// - Wyse 50/60 (`wyse50.key`): pilar ^K ^J ^H ^L, Home ^^, F1–F16 = `^A @ CR`…, Skift =
///   `^A \` CR`…, Ctrl/Ctrl+Skift = 0x80/0x90 + n, Insert `ESC Q`, Delete `ESC W`.
/// - TVI910/925: som Wyse men nedåtpilen är ^V (925) respektive ^J (910).
pub fn encode_emu_key(emu: Emulation, key: EmuKey, mods: EmuMods, m: KeyModes) -> KeyOutput {
    match emu {
        Emulation::Vt100 | Emulation::Vt102 => {
            if let Some(o) = cursor_key(key, m).or_else(|| vt_keypad(key, mods, m)).or_else(|| scroll_key(key, mods)) {
                return o;
            }
            match key {
                EmuKey::F(n @ 1..=4) if !mods.shift && !mods.ctrl && !mods.alt => ss3((b'P' + n - 1) as char, m),
                EmuKey::Delete => send(b"\x7f"),
                _ => xterm_key(key, mods, m),
            }
        }
        Emulation::Vt220 | Emulation::Vt320 => {
            if let Some(o) = cursor_key(key, m).or_else(|| vt_keypad(key, mods, m)) {
                return o;
            }
            match key {
                EmuKey::F(n) if mods.shift && n <= 10 => csi(&format!("{}~", vt_fkey_code(n + 10).unwrap_or(23)), m),
                EmuKey::F(n @ (11 | 12)) => csi(&format!("{}~", vt_fkey_code(n).unwrap_or(23)), m),
                EmuKey::F(1 | 2) => KeyOutput::Local(LocalAction::Nothing),
                // F3/F4 = PF3/PF4 (hjälpfilen "Emulation-Specific Keymappings").
                EmuKey::F(n @ (3 | 4)) => ss3((b'P' + n - 1) as char, m),
                EmuKey::F(5) => KeyOutput::Local(LocalAction::Break),
                EmuKey::F(n @ 6..=20) => csi(&format!("{}~", vt_fkey_code(n).unwrap_or(23)), m),
                EmuKey::PageUp | EmuKey::PageDown if mods.ctrl => scroll_key(key, mods).unwrap_or(KeyOutput::Local(LocalAction::Nothing)),
                EmuKey::Insert => csi("1~", m),
                EmuKey::Home => csi("2~", m),
                EmuKey::PageUp => csi("3~", m),
                EmuKey::Delete => csi("4~", m),
                EmuKey::End => csi("5~", m),
                EmuKey::PageDown => csi("6~", m),
                _ => xterm_key(key, mods, m),
            }
        }
        Emulation::Linux => {
            if let Some(o) = cursor_key(key, m).or_else(|| vt_keypad(key, mods, m)) {
                return o;
            }
            match key {
                EmuKey::F(n) if mods.shift && n <= 10 => csi(&format!("{}~", vt_fkey_code(n + 10).unwrap_or(23)), m),
                EmuKey::F(n @ 1..=5) => csi(&format!("[{}", (b'A' + n - 1) as char), m),
                EmuKey::F(n @ 6..=20) => csi(&format!("{}~", vt_fkey_code(n).unwrap_or(23)), m),
                EmuKey::Home => csi("1~", m),
                EmuKey::Insert => csi("2~", m),
                EmuKey::Delete => csi("3~", m),
                EmuKey::End => csi("4~", m),
                EmuKey::PageUp => csi("5~", m),
                EmuKey::PageDown => csi("6~", m),
                _ => xterm_key(key, mods, m),
            }
        }
        Emulation::Ansi | Emulation::ScoAnsi => match key {
            EmuKey::F(n @ 1..=12) => {
                // 48 tangenter i följd: F1–F12, Skift, Ctrl, Ctrl+Skift.
                const SCO: &[u8; 48] = b"MNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz@[\\]^_`{";
                let group = match (mods.shift, mods.ctrl) {
                    (false, false) => 0,
                    (true, false) => 1,
                    (false, true) => 2,
                    (true, true) => 3,
                };
                send(&[0x1b, b'[', SCO[group * 12 + n as usize - 1]])
            }
            EmuKey::Up => send(b"\x1b[A"),
            EmuKey::Down => send(b"\x1b[B"),
            EmuKey::Right => send(b"\x1b[C"),
            EmuKey::Left => send(b"\x1b[D"),
            EmuKey::Home => send(b"\x1b[H"),
            EmuKey::End => send(b"\x1b[F"),
            EmuKey::PageUp => send(b"\x1b[I"),
            EmuKey::PageDown => send(b"\x1b[G"),
            EmuKey::Insert => send(b"\x1b[L"),
            EmuKey::Delete => send(b"\x7f"),
            EmuKey::Tab if mods.shift => send(b"\x1b[Z"),
            _ => xterm_key(key, mods, KeyModes { app_cursor: false, ..m }),
        },
        Emulation::Wyse50 | Emulation::Wyse60 | Emulation::Tvi910 | Emulation::Tvi925 => wyse_key(emu, key, mods),
        Emulation::Xterm | Emulation::Dumb | Emulation::Tn3270 => xterm_key(key, mods, m),
    }
}

fn wyse_key(emu: Emulation, key: EmuKey, mods: EmuMods) -> KeyOutput {
    if let Some(o) = scroll_key(key, mods) {
        return o;
    }
    match key {
        EmuKey::Up => send(b"\x0b"),
        EmuKey::Down if emu == Emulation::Tvi925 => send(b"\x16"),
        EmuKey::Down => send(b"\x0a"),
        EmuKey::Left | EmuKey::Backspace => send(b"\x08"),
        EmuKey::Right => send(b"\x0c"),
        EmuKey::Home => send(b"\x1e"),
        EmuKey::Insert if mods.shift => send(b"\x1bE"),
        EmuKey::Insert => send(b"\x1bQ"),
        EmuKey::Delete if mods.shift => send(b"\x7f"),
        EmuKey::Delete => send(b"\x1bW"),
        EmuKey::Enter | EmuKey::KpEnter => send(b"\r"),
        EmuKey::Tab if mods.shift => send(b"\x1bI"),
        EmuKey::Tab => send(b"\t"),
        EmuKey::Escape => send(b"\x1b"),
        EmuKey::Pause if mods.ctrl => KeyOutput::Local(LocalAction::Break),
        EmuKey::F(n @ 1..=16) => {
            let i = n - 1;
            match (mods.shift, mods.ctrl) {
                (false, false) => send(&[0x01, 0x40 + i, b'\r']),
                (true, false) => send(&[0x01, 0x60 + i, b'\r']),
                (false, true) => send(&[0x80 + i]),
                (true, true) => send(&[0x90 + i]),
            }
        }
        _ => xterm_key(key, mods, KeyModes::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(emu: Emulation, data: &[u8]) -> Filtered {
        StreamFilter::new(emu, FilterOptions::default()).feed(data)
    }

    fn key(emu: Emulation, k: &str) -> KeyOutput {
        encode_emu_key(emu, EmuKey::from_name(k).unwrap(), EmuMods::default(), KeyModes::default())
    }

    fn key_m(emu: Emulation, k: &str, mods: EmuMods, m: KeyModes) -> KeyOutput {
        encode_emu_key(emu, EmuKey::from_name(k).unwrap(), mods, m)
    }

    const SHIFT: EmuMods = EmuMods { shift: true, ctrl: false, alt: false };
    const CTRL: EmuMods = EmuMods { shift: false, ctrl: true, alt: false };

    #[test]
    fn emulation_names() {
        assert_eq!(Emulation::from_name("VT220"), Emulation::Vt220);
        assert_eq!(Emulation::from_name("SCO ANSI"), Emulation::ScoAnsi);
        assert_eq!(Emulation::from_name("scoansi"), Emulation::ScoAnsi);
        assert_eq!(Emulation::from_name("WYSE50"), Emulation::Wyse50);
        assert_eq!(Emulation::from_name("wy60"), Emulation::Wyse60);
        assert_eq!(Emulation::from_name("TVI925"), Emulation::Tvi925);
        assert_eq!(Emulation::from_name("IBM-3278-2-E"), Emulation::Tn3270);
        assert_eq!(Emulation::from_name("tn3270-4"), Emulation::Tn3270);
        assert_eq!(Emulation::from_name("xterm-256color"), Emulation::Xterm);
        assert_eq!(Emulation::from_name("okänd"), Emulation::Xterm);
        for e in [Emulation::Vt100, Emulation::Linux, Emulation::Wyse50, Emulation::Tvi910, Emulation::Tn3270] {
            assert_eq!(Emulation::from_name(e.name()), e);
        }
    }

    #[test]
    fn device_attributes_per_emulation() {
        let da = |e| feed(e, b"\x1b[c").reply;
        assert_eq!(da(Emulation::Vt100), b"\x1b[?1;2c");
        assert_eq!(da(Emulation::Vt102), b"\x1b[?6c");
        // DA1 som VT220 nivå 2.
        assert_eq!(da(Emulation::Vt220), b"\x1b[?62;1;2;6;7;8;9c");
        assert_eq!(da(Emulation::Vt320), b"\x1b[?63;1;2;6;7;8;9c");
        assert_eq!(da(Emulation::Linux), b"\x1b[?6c");
        assert_eq!(da(Emulation::Ansi), b"\x1b[?1;2c");
        assert!(da(Emulation::ScoAnsi).is_empty(), "SCO-konsolen svarar inte på DA");
        // Sekundär DA: bara VT220/VT320.
        assert_eq!(feed(Emulation::Vt220, b"\x1b[>c").reply, b"\x1b[>1;10;0c");
        assert_eq!(feed(Emulation::Vt320, b"\x1b[>0c").reply, b"\x1b[>24;10;0c");
        assert!(feed(Emulation::Vt100, b"\x1b[>c").reply.is_empty());
        // DECID (ESC Z) svarar som DA; frågan når inte renderaren.
        let f = feed(Emulation::Vt102, b"a\x1bZb");
        assert_eq!((f.display.as_slice(), f.reply.as_slice()), (&b"ab"[..], &b"\x1b[?6c"[..]));
        // Xterm: det publicerade svaret (vttest, ncurses terminfo.src
        // https://invisible-island.net/datafiles/current/terminfo.src.gz); frågan når inte
        // renderaren, så Terminal svarar inte också.
        let f = feed(Emulation::Xterm, b"a\x1b[cb\x1b[>c\x1b[0c");
        assert_eq!(f.display, b"ab");
        assert_eq!(f.reply, b"\x1b[?62;1;2;6;7;8;9c\x1b[>1;136;0c\x1b[?62;1;2;6;7;8;9c");
        let mut t = crate::Terminal::new(80, 24);
        t.feed(&f.display);
        assert!(t.take_responses().is_empty(), "inget dubbelsvar från Terminal");
    }

    #[test]
    fn vt220_eight_bit_controls() {
        // 8-bitars CSI (0x9B), som rå byte och som UTF-8 (C2 9B), blir ESC [.
        assert_eq!(feed(Emulation::Vt220, b"\x9b1;31mR\x9b0m").display, b"\x1b[1;31mR\x1b[0m");
        assert_eq!(feed(Emulation::Vt220, "\u{9b}2J".as_bytes()).display, b"\x1b[2J");
        // IND, NEL, RI, OSC … ST.
        assert_eq!(feed(Emulation::Vt320, b"\x84\x85\x8d\x9d0;titel\x9c").display, b"\x1bD\x1bE\x1bM\x1b]0;titel\x1b\\");
        // UTF-8-tecken med fortsättningsbytes 0x80–0x9F tolkas inte som C1.
        assert_eq!(feed(Emulation::Vt220, "räksmörgås €".as_bytes()).display, "räksmörgås €".as_bytes());
        // VT100 känner inte till C1.
        assert_eq!(feed(Emulation::Vt100, b"\x9b").display, b"\x9b");
        // Delad sekvens över två anrop.
        let mut f = StreamFilter::new(Emulation::Vt220, FilterOptions::default());
        let mut d = f.feed(b"x\xc2").display;
        d.extend(f.feed(b"\x9bH").display);
        assert_eq!(d, b"x\x1b[H");
        // S8C1T: svaren skickas med 8-bitars CSI; S7C1T tillbaka.
        let mut f = StreamFilter::new(Emulation::Vt220, FilterOptions::default());
        let o = f.feed(b"\x1b G\x9bc");
        assert!(o.display.is_empty());
        assert_eq!(o.reply, b"\x9b?62;1;2;6;7;8;9c");
        assert!(f.c1_8bit());
        assert_eq!(f.feed(b"\x1b F\x1b[c").reply, b"\x1b[?62;1;2;6;7;8;9c");
        // DECSCA och DECSED går vidare till renderaren (xterm.js och Terminal stöder dem).
        assert_eq!(feed(Emulation::Vt220, b"\x9b1\"q\x9b?2J").display, b"\x1b[1\"q\x1b[?2J");
    }

    #[test]
    fn vt220_selective_erase_in_terminal() {
        // DECSCA skyddar "SKYDDAT"; DECSED/DECSEL raderar bara oskyddade tecken, ED allt.
        let mut f = StreamFilter::new(Emulation::Vt220, FilterOptions::default());
        let mut t = crate::Terminal::new(40, 5);
        t.feed(&f.feed(b"\x9b1\"qSKYDDAT\x9b0m\x9b0\"q fritt\r\nrad2\x9b1;1H\x9b?2J").display);
        assert_eq!(t.row_text(0).trim_end(), "SKYDDAT");
        assert_eq!(t.row_text(1).trim_end(), "");
        assert!(t.cell(0, 0).style.protected && !t.cell(0, 8).style.protected);
        t.feed(&f.feed(b"\x9b1;1H\x9b?2K").display);
        assert_eq!(t.row_text(0).trim_end(), "SKYDDAT");
        t.feed(b"\x1b[2K");
        assert_eq!(t.row_text(0).trim_end(), "", "EL raderar även skyddade tecken");
        // S8C1T: Terminalens svar (DSR) med 8-bitars CSI.
        t.set_c1_8bit(true);
        t.feed(b"\x1b[6n");
        assert_eq!(t.take_responses(), b"\x9b1;1R");
    }

    #[test]
    fn sco_ansi_colors() {
        // CSI = n F/G i PC-ordning (1 = blå, 4 = röd, 14 = gul).
        assert_eq!(feed(Emulation::ScoAnsi, b"\x1b[=1F\x1b[=4G\x1b[=14F").display, b"\x1b[34m\x1b[41m\x1b[93m");
        // Övriga CSI =-sekvenser ignoreras; vanliga SGR går igenom.
        assert_eq!(feed(Emulation::ScoAnsi, b"\x1b[=3C\x1b[1;5mX").display, b"\x1b[1;5mX");
        // I andra emuleringar lämnas de orörda.
        assert_eq!(feed(Emulation::Vt100, b"\x1b[=1F").display, b"\x1b[=1F");
    }

    #[test]
    fn mode_switch_filter_and_tab_display() {
        let opts = FilterOptions { allow_132_columns: false, allow_alt_screen: false, allow_cursor_keys: false, allow_keypad: false, allow_line_wrap: false, tab_as: Some(",".into()) };
        let mut f = StreamFilter::new(Emulation::Xterm, opts);
        let out = f.feed(b"\x1b[?3h\x1b[?1049h\x1b[?1;25h\x1b[?7l\x1b=\x1b>a\tb\x1b[?2004h");
        assert_eq!(out.display, b"\x1b[?25ha,b\x1b[?2004h");
        // Allt tillåtet: orört.
        let raw = b"\x1b[?3h\x1b[?1049h\x1b=a\tb";
        assert_eq!(feed(Emulation::Xterm, raw).display, raw);
        // OSC-strängar tolkas inte.
        assert_eq!(feed(Emulation::Vt220, b"\x1b]0;a[c\t\x07").display, b"\x1b]0;a[c\t\x07");
        // ESC inuti en OSC avslutar strängen (som i xterm) och inleder en ny sekvens.
        assert_eq!(feed(Emulation::Vt220, b"\x1b]0;a\x1b[1m").display, b"\x1b]0;a\x1b\\\x1b[1m");
    }

    #[test]
    fn vt_keys() {
        let s = |b: &[u8]| KeyOutput::Send(b.to_vec());
        // VT100: PF1–PF4, DEL, lokal scrollning.
        assert_eq!(key(Emulation::Vt100, "F1"), s(b"\x1bOP"));
        assert_eq!(key(Emulation::Vt100, "F4"), s(b"\x1bOS"));
        assert_eq!(key(Emulation::Vt100, "Delete"), s(b"\x7f"));
        assert_eq!(key(Emulation::Vt100, "PageUp"), KeyOutput::Local(LocalAction::ScrollPageUp));
        assert_eq!(key(Emulation::Vt100, "ArrowUp"), s(b"\x1b[A"));
        assert_eq!(key_m(Emulation::Vt100, "ArrowUp", EmuMods::default(), KeyModes { app_cursor: true, ..Default::default() }), s(b"\x1bOA"));
        // Numeriska delen: siffror, eller SS3 i applikationsläge; NumLock = PF1, + = komma.
        assert_eq!(key(Emulation::Vt102, "Numpad7"), s(b"7"));
        let app = KeyModes { app_keypad: true, ..Default::default() };
        assert_eq!(key_m(Emulation::Vt102, "Numpad7", EmuMods::default(), app), s(b"\x1bOw"));
        assert_eq!(key_m(Emulation::Vt220, "NumpadEnter", EmuMods::default(), app), s(b"\x1bOM"));
        assert_eq!(key_m(Emulation::Vt220, "NumpadAdd", EmuMods::default(), app), s(b"\x1bOl"));
        assert_eq!(key_m(Emulation::Vt220, "NumpadAdd", CTRL, app), s(b"\x1bOm"));
        assert_eq!(key(Emulation::Vt220, "NumLock"), s(b"\x1bOP"));
        assert_eq!(key(Emulation::Vt220, "NumpadSubtract"), s(b"\x1bOS"));
        // VT220: F6–F12, Skift+F1–F10 = F11–F20, redigeringsblocket.
        assert_eq!(key(Emulation::Vt220, "F6"), s(b"\x1b[17~"));
        assert_eq!(key(Emulation::Vt220, "F10"), s(b"\x1b[21~"));
        assert_eq!(key(Emulation::Vt220, "F11"), s(b"\x1b[23~"));
        assert_eq!(key_m(Emulation::Vt220, "F3", SHIFT, KeyModes::default()), s(b"\x1b[25~"));
        assert_eq!(key_m(Emulation::Vt220, "F10", SHIFT, KeyModes::default()), s(b"\x1b[34~"));
        assert_eq!(key(Emulation::Vt220, "F5"), KeyOutput::Local(LocalAction::Break));
        assert_eq!(key(Emulation::Vt220, "F1"), KeyOutput::Local(LocalAction::Nothing));
        assert_eq!(key(Emulation::Vt220, "F3"), s(b"\x1bOR"));
        assert_eq!(key(Emulation::Vt220, "F4"), s(b"\x1bOS"));
        assert_eq!(key(Emulation::Vt220, "Insert"), s(b"\x1b[1~"));
        assert_eq!(key(Emulation::Vt220, "Home"), s(b"\x1b[2~"));
        assert_eq!(key(Emulation::Vt220, "PageUp"), s(b"\x1b[3~"));
        assert_eq!(key(Emulation::Vt220, "Delete"), s(b"\x1b[4~"));
        assert_eq!(key(Emulation::Vt220, "End"), s(b"\x1b[5~"));
        assert_eq!(key(Emulation::Vt220, "PageDown"), s(b"\x1b[6~"));
        // 8-bitars C1 efter S8C1T.
        let c1 = KeyModes { c1_8bit: true, ..Default::default() };
        assert_eq!(key_m(Emulation::Vt220, "F6", EmuMods::default(), c1), s(b"\x9b17~"));
        assert_eq!(key_m(Emulation::Vt320, "NumLock", EmuMods::default(), c1), s(b"\x8fP"));
        // Linux-konsolen.
        assert_eq!(key(Emulation::Linux, "F1"), s(b"\x1b[[A"));
        assert_eq!(key(Emulation::Linux, "F5"), s(b"\x1b[[E"));
        assert_eq!(key(Emulation::Linux, "F6"), s(b"\x1b[17~"));
        assert_eq!(key(Emulation::Linux, "Home"), s(b"\x1b[1~"));
        assert_eq!(key(Emulation::Linux, "End"), s(b"\x1b[4~"));
        assert_eq!(key(Emulation::Linux, "Delete"), s(b"\x1b[3~"));
    }

    #[test]
    fn sco_and_ansi_keys() {
        let s = |b: &[u8]| KeyOutput::Send(b.to_vec());
        assert_eq!(key(Emulation::ScoAnsi, "F1"), s(b"\x1b[M"));
        assert_eq!(key(Emulation::ScoAnsi, "F12"), s(b"\x1b[X"));
        assert_eq!(key_m(Emulation::ScoAnsi, "F1", SHIFT, KeyModes::default()), s(b"\x1b[Y"));
        assert_eq!(key_m(Emulation::ScoAnsi, "F12", SHIFT, KeyModes::default()), s(b"\x1b[j"));
        assert_eq!(key_m(Emulation::ScoAnsi, "F1", CTRL, KeyModes::default()), s(b"\x1b[k"));
        assert_eq!(key_m(Emulation::ScoAnsi, "F12", EmuMods { shift: true, ctrl: true, alt: false }, KeyModes::default()), s(b"\x1b[{"));
        assert_eq!(key(Emulation::ScoAnsi, "Home"), s(b"\x1b[H"));
        assert_eq!(key(Emulation::ScoAnsi, "End"), s(b"\x1b[F"));
        assert_eq!(key(Emulation::ScoAnsi, "PageUp"), s(b"\x1b[I"));
        assert_eq!(key(Emulation::ScoAnsi, "PageDown"), s(b"\x1b[G"));
        assert_eq!(key(Emulation::ScoAnsi, "Insert"), s(b"\x1b[L"));
        assert_eq!(key(Emulation::Ansi, "F10"), s(b"\x1b[V"));
        // Piltangenterna är alltid CSI (ingen DECCKM i SCO-konsolen).
        assert_eq!(key_m(Emulation::ScoAnsi, "ArrowLeft", EmuMods::default(), KeyModes { app_cursor: true, ..Default::default() }), s(b"\x1b[D"));
    }

    #[test]
    fn wyse_and_tvi_keys() {
        let s = |b: &[u8]| KeyOutput::Send(b.to_vec());
        assert_eq!(key(Emulation::Wyse50, "F1"), s(b"\x01@\r"));
        assert_eq!(key(Emulation::Wyse50, "F12"), s(b"\x01K\r"));
        assert_eq!(key_m(Emulation::Wyse60, "F2", SHIFT, KeyModes::default()), s(b"\x01a\r"));
        assert_eq!(key_m(Emulation::Wyse50, "F1", CTRL, KeyModes::default()), s(b"\x80"));
        assert_eq!(key(Emulation::Wyse50, "ArrowUp"), s(b"\x0b"));
        assert_eq!(key(Emulation::Wyse50, "ArrowDown"), s(b"\x0a"));
        assert_eq!(key(Emulation::Wyse50, "ArrowLeft"), s(b"\x08"));
        assert_eq!(key(Emulation::Wyse50, "ArrowRight"), s(b"\x0c"));
        assert_eq!(key(Emulation::Wyse50, "Home"), s(b"\x1e"));
        assert_eq!(key(Emulation::Wyse50, "Delete"), s(b"\x1bW"));
        assert_eq!(key(Emulation::Wyse50, "Insert"), s(b"\x1bQ"));
        assert_eq!(key(Emulation::Wyse50, "Backspace"), s(b"\x08"));
        assert_eq!(key(Emulation::Wyse50, "PageDown"), KeyOutput::Local(LocalAction::ScrollPageDown));
        assert_eq!(key(Emulation::Tvi925, "ArrowDown"), s(b"\x16"));
        assert_eq!(key(Emulation::Tvi910, "ArrowDown"), s(b"\x0a"));
        assert_eq!(key(Emulation::Tvi925, "F3"), s(b"\x01B\r"));
    }
}
