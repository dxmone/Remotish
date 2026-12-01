//! TN3270 och TN3270E (RFC 1576, RFC 2355): Telnet-förhandling, 3270-dataströmmen (IBM GA23-0059)
//! med fält, och tangentbordet med PF/PA-tangenter.
//!
//! Sessionen ([`Tn3270`]) tar emot de råa bytes som servern skickar och ger tillbaka svar till
//! servern och en xterm-ström som ritar 3270-skärmen (24×80, modell 2) i webbvyn. Skärmen
//! redigeras lokalt (som på en riktig 3270): tecken skrivs i oskyddade fält och sätter MDT, och
//! först en AID-tangent (Enter, PF1–PF24, PA1–PA3, Clear) skickar de ändrade fälten (Read
//! Modified). Därefter är tangentbordet låst ("X SYSTEM") tills värden låser upp det (WCC).
//!
//! Tangenterna följer den vanliga TN3270-mappningen: F1–F12 = PF1–PF12, Skift+F1–F12 = PF13–PF24,
//! Alt+F1–F3 = PA1–PA3, Enter = ny rad, Skift+Enter = ENTER, Esc = Reset, Skift+Esc = Clear,
//! End = Erase EOF, Skift+End = Erase Input, Tab/Skift+Tab = nästa/föregående fält,
//! Pause = Attn. Teckentabellen är EBCDIC CP037.

use crate::emulation::{EmuKey, EmuMods};

/// Enhetstypen som Remotish begär (3278 modell 2 med utökade attribut).
pub const DEVICE_TYPE: &str = "IBM-3278-2-E";

/// 3278-modellen: standardstorleken är alltid 24×80 (Erase/Write), modellen anger den alternativa
/// storleken (Erase/Write Alternate): 2 = 24×80, 3 = 32×80, 4 = 43×80, 5 = 27×132.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Model {
    #[default]
    M2,
    M3,
    M4,
    M5,
}

impl Model {
    /// Den alternativa skärmstorleken (rader, kolumner).
    pub fn size(self) -> (usize, usize) {
        match self {
            Model::M2 => (24, 80),
            Model::M3 => (32, 80),
            Model::M4 => (43, 80),
            Model::M5 => (27, 132),
        }
    }

    pub fn number(self) -> u8 {
        match self {
            Model::M2 => 2,
            Model::M3 => 3,
            Model::M4 => 4,
            Model::M5 => 5,
        }
    }

    /// Modellen ur emuleringens namn: `tn3270` (2), `tn3270-4`, `IBM-3278-5-E` …
    pub fn from_name(name: &str) -> Model {
        let digits: String = name.to_ascii_lowercase().replace("tn3270", "").replace("3278", "").chars().filter(char::is_ascii_digit).collect();
        match digits.as_str() {
            "3" => Model::M3,
            "4" => Model::M4,
            "5" => Model::M5,
            _ => Model::M2,
        }
    }

    /// Enhetstypen i Telnet-förhandlingen, t.ex. `IBM-3278-4-E`.
    pub fn device_type(self) -> String {
        format!("IBM-3278-{}-E", self.number())
    }
}

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const IP: u8 = 244;
const SE: u8 = 240;
const EOR: u8 = 239;

const OPT_BINARY: u8 = 0;
const OPT_TTYPE: u8 = 24;
const OPT_EOR: u8 = 25;
const OPT_TN3270E: u8 = 40;

// TN3270E (RFC 2355).
const E_CONNECT: u8 = 1;
const E_DEVICE_TYPE: u8 = 2;
const E_FUNCTIONS: u8 = 3;
const E_IS: u8 = 4;
const E_REJECT: u8 = 6;
const E_REQUEST: u8 = 7;
const E_SEND: u8 = 8;
/// Funktioner som stöds: BIND-IMAGE (0) och RESPONSES (2).
const E_FUNC_BIND_IMAGE: u8 = 0;
const E_FUNC_RESPONSES: u8 = 2;
const E_DT_3270_DATA: u8 = 0;
const E_DT_RESPONSE: u8 = 2;
const E_DT_UNBIND: u8 = 4;
const E_RSF_ALWAYS: u8 = 2;

// Kommandon.
const CMD_W: [u8; 2] = [0xF1, 0x01];
const CMD_EW: [u8; 2] = [0xF5, 0x05];
const CMD_EWA: [u8; 2] = [0x7E, 0x0D];
const CMD_EAU: [u8; 2] = [0x6F, 0x0F];
const CMD_RB: [u8; 2] = [0xF2, 0x02];
const CMD_RM: [u8; 2] = [0xF6, 0x06];
const CMD_RMA: [u8; 2] = [0x6E, 0x0E];
const CMD_WSF: [u8; 2] = [0xF3, 0x11];

// Ordrar.
const ORDER_SF: u8 = 0x1D;
const ORDER_SFE: u8 = 0x29;
const ORDER_SBA: u8 = 0x11;
const ORDER_SA: u8 = 0x28;
const ORDER_MF: u8 = 0x2C;
const ORDER_IC: u8 = 0x13;
const ORDER_PT: u8 = 0x05;
const ORDER_RA: u8 = 0x3C;
const ORDER_EUA: u8 = 0x12;
const ORDER_GE: u8 = 0x08;

// Fältattribut.
const FA_PROTECT: u8 = 0x20;
const FA_NUMERIC: u8 = 0x10;
const FA_INTENSITY: u8 = 0x0C;
const FA_INT_HIGH: u8 = 0x08;
const FA_INT_ZERO: u8 = 0x0C;
const FA_MDT: u8 = 0x01;

/// AID-koder.
pub mod aid {
    pub const NONE: u8 = 0x60;
    pub const ENTER: u8 = 0x7D;
    pub const CLEAR: u8 = 0x6D;
    pub const PA1: u8 = 0x6C;
    pub const PA2: u8 = 0x6E;
    pub const PA3: u8 = 0x6B;
    pub const STRUCTURED_FIELD: u8 = 0x88;

    /// PF1–PF24.
    pub fn pf(n: u8) -> u8 {
        match n {
            1..=9 => 0xF0 + n,
            10 => 0x7A,
            11 => 0x7B,
            12 => 0x7C,
            13..=21 => 0xC1 + (n - 13),
            22 => 0x4A,
            23 => 0x4B,
            _ => 0x4C,
        }
    }
}

/// Bufferadresser med 12 bitar: sex bitar per byte, kodade som skrivbara EBCDIC-tecken.
const ADDR_CODES: [u8; 64] = [
    0x40, 0xC1, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0x4A, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F, 0x50, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0x5A, 0x5B, 0x5C,
    0x5D, 0x5E, 0x5F, 0x60, 0x61, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0x7A, 0x7B, 0x7C, 0x7D, 0x7E, 0x7F,
];

/// Kodar en buffertadress (12 bitar).
pub fn encode_addr(a: usize) -> [u8; 2] {
    [ADDR_CODES[(a >> 6) & 0x3F], ADDR_CODES[a & 0x3F]]
}

/// Avkodar en buffertadress (12 eller 14 bitar).
pub fn decode_addr(b1: u8, b2: u8) -> usize {
    if b1 & 0xC0 == 0 { (((b1 & 0x3F) as usize) << 8) | b2 as usize } else { (((b1 & 0x3F) as usize) << 6) | (b2 & 0x3F) as usize }
}

/// EBCDIC CP037 → Unicode (0x40–0xFF; styrtecken under 0x40 visas som blanksteg).
const CP037_HIGH: [char; 192] = [
    // 0x40
    ' ', '\u{a0}', 'â', 'ä', 'à', 'á', 'ã', 'å', 'ç', 'ñ', '¢', '.', '<', '(', '+', '|', // 0x50
    '&', 'é', 'ê', 'ë', 'è', 'í', 'î', 'ï', 'ì', 'ß', '!', '$', '*', ')', ';', '¬', // 0x60
    '-', '/', 'Â', 'Ä', 'À', 'Á', 'Ã', 'Å', 'Ç', 'Ñ', '¦', ',', '%', '_', '>', '?', // 0x70
    'ø', 'É', 'Ê', 'Ë', 'È', 'Í', 'Î', 'Ï', 'Ì', '`', ':', '#', '@', '\'', '=', '"', // 0x80
    'Ø', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', '«', '»', 'ð', 'ý', 'þ', '±', // 0x90
    '°', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 'ª', 'º', 'æ', '¸', 'Æ', '¤', // 0xA0
    'µ', '~', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', '¡', '¿', 'Ð', 'Ý', 'Þ', '®', // 0xB0
    '^', '£', '¥', '·', '©', '§', '¶', '¼', '½', '¾', '[', ']', '¯', '¨', '´', '×', // 0xC0
    '{', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', '\u{ad}', 'ô', 'ö', 'ò', 'ó', 'õ', // 0xD0
    '}', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', '¹', 'û', 'ü', 'ù', 'ú', 'ÿ', // 0xE0
    '\\', '÷', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '²', 'Ô', 'Ö', 'Ò', 'Ó', 'Õ', // 0xF0
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '³', 'Û', 'Ü', 'Ù', 'Ú', ' ',
];

/// EBCDIC (CP037) → Unicode; null och styrtecken blir blanksteg.
pub fn ebcdic_to_char(b: u8) -> char {
    if b < 0x40 { ' ' } else { CP037_HIGH[(b - 0x40) as usize] }
}

/// Unicode → EBCDIC (CP037); tecken som saknas blir `?`.
pub fn char_to_ebcdic(c: char) -> u8 {
    if c == ' ' {
        return 0x40;
    }
    CP037_HIGH.iter().position(|&x| x == c).map(|i| i as u8 + 0x40).unwrap_or(0x6F)
}

/// Utökade attribut för ett fält (SFE/MF: färg och markering).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ext {
    color: u8,
    highlight: u8,
}

/// 3270-skärmens buffert.
#[derive(Debug, Clone)]
pub struct Screen {
    pub rows: usize,
    pub cols: usize,
    /// Tecken (EBCDIC; 0 = null) per position.
    buf: Vec<u8>,
    /// Fältattribut på de positioner som inleder ett fält.
    fa: Vec<Option<u8>>,
    ext: Vec<Ext>,
    pub cursor: usize,
    /// Den alternativa storleken (Erase/Write Alternate) enligt modellen.
    pub alt: (usize, usize),
    /// Tangentbordet är låst (efter en AID, tills värden låser upp det).
    pub locked: bool,
    pub insert: bool,
    /// Värden bad om ljudsignal (WCC).
    pub alarm: bool,
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Screen {
        let n = rows * cols;
        Screen { rows, cols, buf: vec![0; n], fa: vec![None; n], ext: vec![Ext::default(); n], cursor: 0, alt: (rows, cols), locked: false, insert: false, alarm: false }
    }

    fn size(&self) -> usize {
        self.rows * self.cols
    }

    fn inc(&self, a: usize) -> usize {
        (a + 1) % self.size()
    }

    fn dec(&self, a: usize) -> usize {
        (a + self.size() - 1) % self.size()
    }

    fn formatted(&self) -> bool {
        self.fa.iter().any(Option::is_some)
    }

    /// Positionen för fältattributet som gäller för `a` (sökning bakåt, med varv).
    fn field_start(&self, a: usize) -> Option<usize> {
        let n = self.size();
        (0..n).map(|i| (a + n - i) % n).find(|&p| self.fa[p].is_some())
    }

    fn field_attr(&self, a: usize) -> Option<u8> {
        self.field_start(a).and_then(|p| self.fa[p])
    }

    fn is_protected(&self, a: usize) -> bool {
        self.fa[a].is_some() || self.field_attr(a).is_some_and(|f| f & FA_PROTECT != 0)
    }

    /// Första positionen i nästa oskyddade fält efter `a`.
    fn next_unprotected(&self, a: usize) -> Option<usize> {
        let n = self.size();
        (1..=n).map(|i| (a + i) % n).find(|&p| self.fa[p].is_some_and(|f| f & FA_PROTECT == 0) && self.fa[self.inc(p)].is_none()).map(|p| self.inc(p))
    }

    /// Fältets sista position (före nästa attribut).
    fn field_end(&self, a: usize) -> usize {
        let mut p = a;
        loop {
            let q = self.inc(p);
            if self.fa[q].is_some() || q == a {
                return p;
            }
            p = q;
        }
    }

    fn set_mdt(&mut self, a: usize) {
        if let Some(p) = self.field_start(a)
            && let Some(f) = self.fa[p].as_mut()
        {
            *f |= FA_MDT;
        }
    }

    fn clear(&mut self) {
        let n = self.size();
        self.buf = vec![0; n];
        self.fa = vec![None; n];
        self.ext = vec![Ext::default(); n];
        self.cursor = 0;
    }

    /// Byter skärmstorlek (Erase/Write till 24×80, Erase/Write Alternate till modellens storlek).
    fn resize(&mut self, rows: usize, cols: usize) {
        self.rows = rows;
        self.cols = cols;
        self.clear();
    }

    fn put(&mut self, a: usize, c: u8) {
        self.fa[a] = None;
        self.buf[a] = c;
    }

    fn set_field(&mut self, a: usize, attr: u8, ext: Ext) {
        self.fa[a] = Some(attr);
        self.ext[a] = ext;
        self.buf[a] = 0;
    }

    /// Texten på skärmen, en rad per skärmrad (fältattribut och null som blanksteg; dolda fält
    /// som blanksteg).
    pub fn text(&self) -> String {
        let mut s = String::new();
        for r in 0..self.rows {
            let line: String = (0..self.cols).map(|c| self.display_char(r * self.cols + c)).collect();
            s.push_str(line.trim_end());
            s.push('\n');
        }
        s
    }

    fn display_char(&self, a: usize) -> char {
        if self.fa[a].is_some() {
            return ' ';
        }
        if self.field_attr(a).is_some_and(|f| f & FA_INTENSITY == FA_INT_ZERO) {
            return ' ';
        }
        ebcdic_to_char(self.buf[a])
    }

    /// SGR för positionen: grundfärger som en 3279 (oskyddat normalt grönt, oskyddat ljust rött,
    /// skyddat normalt turkos, skyddat ljust vitt), utökad färg/markering (SFE) och understruket
    /// för inmatningsfält.
    fn sgr(&self, a: usize) -> String {
        let Some(p) = self.field_start(a) else { return "\x1b[0m".into() };
        let f = self.fa[p].unwrap_or(0);
        let ext = self.ext[p];
        let protected = f & FA_PROTECT != 0;
        let bright = f & FA_INTENSITY == FA_INT_HIGH;
        let mut s = String::from("\x1b[0");
        let color = match ext.color {
            0xF1 => "34",
            0xF2 => "31",
            0xF3 => "35",
            0xF4 => "32",
            0xF5 => "36",
            0xF6 => "33",
            0xF7 => "97",
            _ => match (protected, bright) {
                (false, false) => "32",
                (false, true) => "91",
                (true, false) => "36",
                (true, true) => "97",
            },
        };
        s.push(';');
        s.push_str(color);
        if bright {
            s.push_str(";1");
        }
        match ext.highlight {
            0xF1 => s.push_str(";5"),
            0xF2 => s.push_str(";7"),
            0xF4 => s.push_str(";4"),
            _ if !protected && self.fa[a].is_none() => s.push_str(";4"),
            _ => {}
        }
        s.push('m');
        s
    }

    /// Xterm-ström som ritar hela skärmen, en statusrad (OIA) och markören.
    pub fn render(&self, status: &str) -> Vec<u8> {
        // Hela fönstret töms (det kan vara större än 24×80) och radbrytning stängs av.
        let mut s = String::from("\x1b[?7l\x1b[0m\x1b[H\x1b[2J");
        for r in 0..self.rows {
            s.push_str(&format!("\x1b[{};1H", r + 1));
            let mut last = String::new();
            for c in 0..self.cols {
                let a = r * self.cols + c;
                let sgr = self.sgr(a);
                if sgr != last {
                    s.push_str(&sgr);
                    last = sgr;
                }
                s.push(self.display_char(a));
            }
        }
        s.push_str(&format!("\x1b[{};1H\x1b[0;7m", self.rows + 1));
        let line: String = format!("{status:<w$}", w = self.cols).chars().take(self.cols).collect();
        s.push_str(&line);
        s.push_str("\x1b[0m\x1b[J");
        s.push_str(&format!("\x1b[{};{}H", self.cursor / self.cols + 1, self.cursor % self.cols + 1));
        s.into_bytes()
    }

    // ---------------- värdens Write ----------------

    fn write(&mut self, cmd: u8, data: &[u8]) {
        if CMD_EW.contains(&cmd) {
            self.resize(24, 80);
        } else if CMD_EWA.contains(&cmd) {
            self.resize(self.alt.0, self.alt.1);
        }
        let Some((&wcc, data)) = data.split_first() else { return };
        if wcc & 0x01 != 0 {
            for f in self.fa.iter_mut().flatten() {
                *f &= !FA_MDT;
            }
        }
        let n = self.size();
        let mut ba = self.cursor;
        let mut i = 0;
        let byte = |i: usize| data.get(i).copied().unwrap_or(0);
        while i < data.len() {
            match data[i] {
                ORDER_SF => {
                    self.set_field(ba, byte(i + 1), Ext::default());
                    ba = self.inc(ba);
                    i += 2;
                }
                ORDER_SFE => {
                    let count = byte(i + 1) as usize;
                    let (mut attr, mut ext) = (0u8, Ext::default());
                    for k in 0..count {
                        let (t, v) = (byte(i + 2 + 2 * k), byte(i + 3 + 2 * k));
                        match t {
                            0xC0 => attr = v,
                            0x41 => ext.highlight = v,
                            0x42 => ext.color = v,
                            _ => {}
                        }
                    }
                    self.set_field(ba, attr, ext);
                    ba = self.inc(ba);
                    i += 2 + 2 * count;
                }
                ORDER_MF => {
                    let count = byte(i + 1) as usize;
                    if self.fa[ba].is_some() {
                        for k in 0..count {
                            let (t, v) = (byte(i + 2 + 2 * k), byte(i + 3 + 2 * k));
                            match t {
                                0xC0 => self.fa[ba] = Some(v),
                                0x41 => self.ext[ba].highlight = v,
                                0x42 => self.ext[ba].color = v,
                                _ => {}
                            }
                        }
                        ba = self.inc(ba);
                    }
                    i += 2 + 2 * count;
                }
                ORDER_SBA => {
                    ba = decode_addr(byte(i + 1), byte(i + 2)) % n;
                    i += 3;
                }
                ORDER_IC => {
                    self.cursor = ba;
                    i += 1;
                }
                ORDER_PT => {
                    ba = self.next_unprotected(self.dec(ba)).unwrap_or(0);
                    i += 1;
                }
                ORDER_RA => {
                    let to = decode_addr(byte(i + 1), byte(i + 2)) % n;
                    let mut c = byte(i + 3);
                    i += 4;
                    if c == ORDER_GE {
                        c = byte(i);
                        i += 1;
                    }
                    loop {
                        self.put(ba, c);
                        ba = self.inc(ba);
                        if ba == to {
                            break;
                        }
                    }
                }
                ORDER_EUA => {
                    let to = decode_addr(byte(i + 1), byte(i + 2)) % n;
                    i += 3;
                    loop {
                        if self.fa[ba].is_none() && !self.is_protected(ba) {
                            self.buf[ba] = 0;
                        }
                        ba = self.inc(ba);
                        if ba == to {
                            break;
                        }
                    }
                }
                ORDER_SA => i += 3,
                ORDER_GE => {
                    self.put(ba, byte(i + 1));
                    ba = self.inc(ba);
                    i += 2;
                }
                c => {
                    self.put(ba, c);
                    ba = self.inc(ba);
                    i += 1;
                }
            }
        }
        if wcc & 0x04 != 0 {
            self.alarm = true;
        }
        if wcc & 0x02 != 0 {
            self.locked = false;
        }
    }

    /// Erase All Unprotected: töm oskyddade fält, nollställ MDT, lås upp tangentbordet.
    fn erase_all_unprotected(&mut self) {
        for a in 0..self.size() {
            if self.fa[a].is_none() && !self.is_protected(a) {
                self.buf[a] = 0;
            }
        }
        for f in self.fa.iter_mut().flatten() {
            *f &= !FA_MDT;
        }
        self.cursor = self.next_unprotected(self.size() - 1).unwrap_or(0);
        self.locked = false;
    }

    // ---------------- svar till värden ----------------

    /// Read Modified: AID, markör och de ändrade fälten (null utelämnas). PA- och Clear-tangenterna
    /// ger en kort läsning (bara AID) om inte `all` (Read Modified All).
    fn read_modified(&self, aid_code: u8, all: bool) -> Vec<u8> {
        if !all && matches!(aid_code, aid::PA1 | aid::PA2 | aid::PA3 | aid::CLEAR) {
            return vec![aid_code];
        }
        let mut out = vec![aid_code];
        out.extend_from_slice(&encode_addr(self.cursor));
        if !self.formatted() {
            out.extend(self.buf.iter().copied().filter(|&b| b != 0));
            return out;
        }
        let first = self.field_start(0).unwrap_or(0);
        let n = self.size();
        for k in 0..n {
            let p = (first + k) % n;
            let Some(f) = self.fa[p] else { continue };
            if f & FA_MDT == 0 {
                continue;
            }
            let start = self.inc(p);
            out.push(ORDER_SBA);
            out.extend_from_slice(&encode_addr(start));
            let mut a = start;
            while self.fa[a].is_none() {
                if self.buf[a] != 0 {
                    out.push(self.buf[a]);
                }
                a = self.inc(a);
                if a == start {
                    break;
                }
            }
        }
        out
    }

    /// Read Buffer: hela bufferten med SF-ordrar för attributen.
    fn read_buffer(&self, aid_code: u8) -> Vec<u8> {
        let mut out = vec![aid_code];
        out.extend_from_slice(&encode_addr(self.cursor));
        for a in 0..self.size() {
            match self.fa[a] {
                Some(f) => out.extend_from_slice(&[ORDER_SF, f]),
                None => out.push(self.buf[a]),
            }
        }
        out
    }

    // ---------------- tangentbordet ----------------

    fn type_char(&mut self, c: char) -> Result<(), &'static str> {
        if self.locked {
            return Err("X SYSTEM");
        }
        let a = self.cursor;
        let formatted = self.formatted();
        if formatted {
            if self.is_protected(a) {
                return Err("X PROT");
            }
            if self.field_attr(a).is_some_and(|f| f & FA_NUMERIC != 0) && !(c.is_ascii_digit() || matches!(c, '.' | '-' | ',')) {
                return Err("X NUM");
            }
        }
        let e = char_to_ebcdic(c);
        if self.insert && formatted {
            let end = self.field_end(a);
            if self.buf[end] != 0 && self.buf[end] != 0x40 {
                return Err("X OVERFLOW");
            }
            let mut p = end;
            while p != a {
                let q = self.dec(p);
                self.buf[p] = self.buf[q];
                p = q;
            }
        }
        self.buf[a] = e;
        self.set_mdt(a);
        self.cursor = self.inc(a);
        if formatted && self.fa[self.cursor].is_some() {
            self.cursor = self.next_unprotected(self.cursor).unwrap_or(self.cursor);
        }
        Ok(())
    }

    fn delete_char(&mut self) {
        let a = self.cursor;
        if self.formatted() && self.is_protected(a) {
            return;
        }
        let end = if self.formatted() { self.field_end(a) } else { self.size() - 1 };
        let mut p = a;
        while p != end {
            let q = self.inc(p);
            self.buf[p] = self.buf[q];
            p = q;
        }
        self.buf[end] = 0;
        self.set_mdt(a);
    }

    fn erase_eof(&mut self) {
        let a = self.cursor;
        if self.formatted() && self.is_protected(a) {
            return;
        }
        let end = if self.formatted() { self.field_end(a) } else { self.size() - 1 };
        let mut p = a;
        loop {
            self.buf[p] = 0;
            if p == end {
                break;
            }
            p = self.inc(p);
        }
        self.set_mdt(a);
    }

    fn erase_input(&mut self) {
        for a in 0..self.size() {
            if self.fa[a].is_none() && !self.is_protected(a) {
                self.buf[a] = 0;
            }
        }
        for f in self.fa.iter_mut().flatten() {
            if *f & FA_PROTECT == 0 {
                *f &= !FA_MDT;
            }
        }
        self.cursor = self.next_unprotected(self.size() - 1).unwrap_or(0);
    }

    fn tab(&mut self) {
        self.cursor = self.next_unprotected(self.cursor).unwrap_or(0);
    }

    fn backtab(&mut self) {
        let n = self.size();
        // Början av nuvarande fält om markören står efter den, annars föregående fält.
        let starts: Vec<usize> = (0..n).filter(|&p| self.fa[p].is_some_and(|f| f & FA_PROTECT == 0) && self.fa[self.inc(p)].is_none()).map(|p| self.inc(p)).collect();
        if starts.is_empty() {
            self.cursor = 0;
            return;
        }
        let c = self.cursor;
        self.cursor = (1..=n).map(|i| (c + n - i) % n).find(|p| starts.contains(p)).unwrap_or(starts[0]);
    }

    fn newline(&mut self) {
        let next_row = (self.cursor / self.cols + 1) % self.rows * self.cols;
        self.cursor = if self.formatted() { self.next_unprotected(self.dec(next_row)).unwrap_or(next_row) } else { next_row };
    }
}

/// En 3270-tangentfunktion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Enter,
    Pf(u8),
    Pa(u8),
    Clear,
    Attn,
    Reset,
    Tab,
    BackTab,
    Newline,
    Home,
    Up,
    Down,
    Left,
    Right,
    Backspace,
    Delete,
    EraseEof,
    EraseInput,
    Insert,
}

/// TN3270-tangentmappningen (se modulens dokumentation).
pub fn key_action(key: EmuKey, m: EmuMods) -> Option<Action> {
    Some(match (key, m.shift, m.ctrl, m.alt) {
        (EmuKey::F(n @ 1..=3), _, _, true) | (EmuKey::F(n @ 1..=3), true, true, false) => Action::Pa(n),
        (EmuKey::F(n @ 1..=12), true, false, false) => Action::Pf(n + 12),
        (EmuKey::F(n @ 1..=24), false, false, false) => Action::Pf(n),
        (EmuKey::Escape, true, _, _) => Action::Clear,
        (EmuKey::Escape, ..) => Action::Reset,
        (EmuKey::Enter, true, _, _) | (EmuKey::KpEnter, ..) => Action::Enter,
        (EmuKey::Enter, ..) => Action::Newline,
        (EmuKey::Tab, true, _, _) => Action::BackTab,
        (EmuKey::Tab, ..) => Action::Tab,
        (EmuKey::Backspace, true, true, _) => Action::EraseInput,
        (EmuKey::Backspace, true, _, _) => Action::EraseEof,
        (EmuKey::Backspace, _, _, true) => Action::Delete,
        (EmuKey::Backspace, ..) => Action::Backspace,
        (EmuKey::End, true, _, _) => Action::EraseInput,
        (EmuKey::End, ..) => Action::EraseEof,
        (EmuKey::Up, true, _, _) => Action::Insert,
        (EmuKey::Up, ..) => Action::Up,
        (EmuKey::Down, ..) => Action::Down,
        (EmuKey::Left, ..) => Action::Left,
        (EmuKey::Right, ..) => Action::Right,
        (EmuKey::Home, ..) => Action::Home,
        (EmuKey::Insert, ..) => Action::Insert,
        (EmuKey::Delete, ..) => Action::Delete,
        (EmuKey::Pause, ..) => Action::Attn,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tel {
    Data,
    Iac,
    Opt(u8),
    Sb,
    SbIac,
}

/// Utdata från [`Tn3270`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Output {
    /// Till servern (Telnet-svar, 3270-poster).
    pub to_host: Vec<u8>,
    /// Xterm-ström som ritar skärmen (tom om inget ändrats).
    pub display: Vec<u8>,
}

/// En TN3270(E)-session på klientsidan.
#[derive(Debug)]
pub struct Tn3270 {
    tel: Tel,
    sb: Vec<u8>,
    record: Vec<u8>,
    we_will: Vec<u8>,
    they_will: Vec<u8>,
    refused: Vec<u8>,
    /// TN3270E-läge (RFC 2355) är förhandlat.
    pub tn3270e: bool,
    functions: Vec<u8>,
    /// LU-namnet servern gav (DEVICE-TYPE IS … CONNECT lu).
    pub lu: Option<String>,
    pub screen: Screen,
    seq: u16,
    message: &'static str,
    /// NVT-text innan 3270-läget är förhandlat (t.ex. en inloggningsbanner).
    nvt: Vec<u8>,
    model: Model,
}

impl Default for Tn3270 {
    fn default() -> Self {
        Tn3270::new()
    }
}

impl Tn3270 {
    pub fn new() -> Tn3270 {
        Tn3270::with_model(Model::M2)
    }

    /// En session med en annan 3278-modell (alternativ skärmstorlek).
    pub fn with_model(model: Model) -> Tn3270 {
        let mut screen = Screen::new(24, 80);
        screen.alt = model.size();
        Tn3270 {
            tel: Tel::Data,
            sb: Vec::new(),
            record: Vec::new(),
            we_will: Vec::new(),
            they_will: Vec::new(),
            refused: Vec::new(),
            tn3270e: false,
            functions: Vec::new(),
            lu: None,
            screen,
            seq: 0,
            message: "",
            nvt: Vec::new(),
            model,
        }
    }

    /// 3270-läge: TN3270E, eller binärt läge med EOR (RFC 1576).
    pub fn in_3270_mode(&self) -> bool {
        self.tn3270e || (self.we_will.contains(&OPT_EOR) && self.we_will.contains(&OPT_BINARY))
    }

    /// Statusraden (som 3270:s OIA): läge, LU, låst tangentbord och infogningsläge.
    pub fn status(&self) -> String {
        let mode = if self.tn3270e {
            "TN3270E"
        } else if self.in_3270_mode() {
            "TN3270"
        } else {
            "Ansluter"
        };
        let mut s = format!(" 4B {mode} {}", self.model.device_type());
        if let Some(lu) = &self.lu {
            s.push_str(&format!(" LU={lu}"));
        }
        if self.screen.locked {
            s.push_str("   X SYSTEM");
        } else if !self.message.is_empty() {
            s.push_str("   ");
            s.push_str(self.message);
        }
        if self.screen.insert {
            s.push_str("   ^ INS");
        }
        let c = self.screen.cursor;
        let pos = format!("{:03}/{:03} ", c / self.screen.cols + 1, c % self.screen.cols + 1);
        let width = self.screen.cols.saturating_sub(pos.len());
        format!("{s:<width$}{pos}")
    }

    fn render(&self) -> Vec<u8> {
        self.screen.render(&self.status())
    }

    /// Bytes från servern.
    pub fn feed(&mut self, data: &[u8]) -> Output {
        let mut out = Output::default();
        let mut changed = false;
        for &b in data {
            match self.tel {
                Tel::Data => {
                    if b == IAC {
                        self.tel = Tel::Iac;
                    } else if self.in_3270_mode() {
                        self.record.push(b);
                    } else {
                        self.nvt.push(b);
                    }
                }
                Tel::Iac => {
                    self.tel = Tel::Data;
                    match b {
                        IAC if self.in_3270_mode() => self.record.push(IAC),
                        IAC => self.nvt.push(IAC),
                        EOR => {
                            let rec = std::mem::take(&mut self.record);
                            self.process_record(&rec, &mut out);
                            changed = true;
                        }
                        DO | DONT | WILL | WONT => self.tel = Tel::Opt(b),
                        SB => {
                            self.sb.clear();
                            self.tel = Tel::Sb;
                        }
                        _ => {}
                    }
                }
                Tel::Opt(cmd) => {
                    self.tel = Tel::Data;
                    self.negotiate(cmd, b, &mut out);
                }
                Tel::Sb => {
                    if b == IAC {
                        self.tel = Tel::SbIac;
                    } else {
                        self.sb.push(b);
                    }
                }
                Tel::SbIac => match b {
                    SE => {
                        self.tel = Tel::Data;
                        let sb = std::mem::take(&mut self.sb);
                        self.subnegotiation(&sb, &mut out);
                        changed = true;
                    }
                    IAC => {
                        self.sb.push(IAC);
                        self.tel = Tel::Sb;
                    }
                    _ => self.tel = Tel::Sb,
                },
            }
        }
        if !self.nvt.is_empty() {
            // Text före 3270-läget (NVT) visas som den är.
            out.display.append(&mut self.nvt);
        }
        if changed && self.in_3270_mode() {
            out.display.extend(self.render());
        }
        out
    }

    fn send_cmd(out: &mut Output, cmd: u8, opt: u8) {
        out.to_host.extend_from_slice(&[IAC, cmd, opt]);
    }

    fn negotiate(&mut self, cmd: u8, opt: u8, out: &mut Output) {
        let ours = matches!(opt, OPT_BINARY | OPT_TTYPE | OPT_EOR | OPT_TN3270E);
        match cmd {
            DO if ours => {
                if !self.we_will.contains(&opt) {
                    self.we_will.push(opt);
                    Self::send_cmd(out, WILL, opt);
                }
            }
            DO => {
                if !self.refused.contains(&opt) {
                    self.refused.push(opt);
                    Self::send_cmd(out, WONT, opt);
                }
            }
            DONT => {
                if let Some(i) = self.we_will.iter().position(|&o| o == opt) {
                    self.we_will.remove(i);
                    Self::send_cmd(out, WONT, opt);
                }
                if opt == OPT_TN3270E {
                    self.tn3270e = false;
                }
            }
            WILL if matches!(opt, OPT_BINARY | OPT_EOR) => {
                if !self.they_will.contains(&opt) {
                    self.they_will.push(opt);
                    Self::send_cmd(out, DO, opt);
                }
            }
            WILL => {
                if !self.refused.contains(&(opt | 0x80)) {
                    self.refused.push(opt | 0x80);
                    Self::send_cmd(out, DONT, opt);
                }
            }
            WONT => self.they_will.retain(|&o| o != opt),
            _ => {}
        }
    }

    fn subneg(out: &mut Output, body: &[u8]) {
        out.to_host.extend_from_slice(&[IAC, SB]);
        for &b in body {
            out.to_host.push(b);
            if b == IAC {
                out.to_host.push(IAC);
            }
        }
        out.to_host.extend_from_slice(&[IAC, SE]);
    }

    fn subnegotiation(&mut self, sb: &[u8], out: &mut Output) {
        match sb {
            // TERMINAL-TYPE SEND → IS IBM-3278-2-E.
            [OPT_TTYPE, 1, ..] => {
                let mut body = vec![OPT_TTYPE, 0];
                body.extend_from_slice(self.model.device_type().as_bytes());
                Self::subneg(out, &body);
            }
            [OPT_TN3270E, E_SEND, E_DEVICE_TYPE, ..] => {
                let mut body = vec![OPT_TN3270E, E_DEVICE_TYPE, E_REQUEST];
                body.extend_from_slice(self.model.device_type().as_bytes());
                Self::subneg(out, &body);
            }
            [OPT_TN3270E, E_DEVICE_TYPE, E_IS, rest @ ..] => {
                if let Some(i) = rest.iter().position(|&b| b == E_CONNECT) {
                    self.lu = Some(String::from_utf8_lossy(&rest[i + 1..]).into_owned());
                }
                // Klienten begär funktionerna efter DEVICE-TYPE IS (RFC 2355 7.2).
                Self::subneg(out, &[OPT_TN3270E, E_FUNCTIONS, E_REQUEST, E_FUNC_RESPONSES]);
            }
            [OPT_TN3270E, E_DEVICE_TYPE, E_REJECT, ..] => {
                // Servern faller tillbaka till TN3270 (RFC 1576) när vi avböjer TN3270E.
                self.we_will.retain(|&o| o != OPT_TN3270E);
                self.tn3270e = false;
                Self::send_cmd(out, WONT, OPT_TN3270E);
            }
            [OPT_TN3270E, E_FUNCTIONS, E_REQUEST, list @ ..] => {
                let ok: Vec<u8> = list.iter().copied().filter(|f| matches!(*f, E_FUNC_BIND_IMAGE | E_FUNC_RESPONSES)).collect();
                if ok.len() == list.len() {
                    let mut body = vec![OPT_TN3270E, E_FUNCTIONS, E_IS];
                    body.extend_from_slice(list);
                    Self::subneg(out, &body);
                    self.functions = list.to_vec();
                    self.tn3270e = true;
                } else {
                    let mut body = vec![OPT_TN3270E, E_FUNCTIONS, E_REQUEST];
                    body.extend_from_slice(&ok);
                    Self::subneg(out, &body);
                }
            }
            [OPT_TN3270E, E_FUNCTIONS, E_IS, list @ ..] => {
                self.functions = list.to_vec();
                self.tn3270e = true;
            }
            _ => {}
        }
    }

    fn process_record(&mut self, rec: &[u8], out: &mut Output) {
        let data = if self.tn3270e {
            if rec.len() < 5 {
                return;
            }
            let (dt, rsf, seq) = (rec[0], rec[2], [rec[3], rec[4]]);
            match dt {
                E_DT_3270_DATA => {
                    if rsf == E_RSF_ALWAYS && self.functions.contains(&E_FUNC_RESPONSES) {
                        // Positivt svar: Device End.
                        let mut r = vec![E_DT_RESPONSE, 0, 0, seq[0], seq[1], 0x00];
                        Self::escape_into(&mut r, out);
                    }
                }
                E_DT_UNBIND => {
                    self.screen.clear();
                    return;
                }
                _ => return,
            }
            &rec[5..]
        } else {
            rec
        };
        self.process_3270(data, out);
    }

    fn escape_into(rec: &mut Vec<u8>, out: &mut Output) {
        for &b in rec.iter() {
            out.to_host.push(b);
            if b == IAC {
                out.to_host.push(IAC);
            }
        }
        out.to_host.extend_from_slice(&[IAC, EOR]);
        rec.clear();
    }

    /// Skickar 3270-data till värden (med TN3270E-huvud i TN3270E-läge).
    fn send_record(&mut self, data: &[u8], out: &mut Output) {
        let mut rec = Vec::with_capacity(data.len() + 5);
        if self.tn3270e {
            rec.extend_from_slice(&[E_DT_3270_DATA, 0, 0]);
            rec.extend_from_slice(&self.seq.to_be_bytes());
            self.seq = self.seq.wrapping_add(1);
        }
        rec.extend_from_slice(data);
        Self::escape_into(&mut rec, out);
    }

    fn process_3270(&mut self, data: &[u8], out: &mut Output) {
        let Some(&cmd) = data.first() else { return };
        let rest = &data[1..];
        if CMD_W.contains(&cmd) || CMD_EW.contains(&cmd) || CMD_EWA.contains(&cmd) {
            self.screen.write(cmd, rest);
        } else if CMD_EAU.contains(&cmd) {
            self.screen.erase_all_unprotected();
        } else if CMD_RB.contains(&cmd) {
            let r = self.screen.read_buffer(aid::NONE);
            self.send_record(&r, out);
        } else if CMD_RM.contains(&cmd) || CMD_RMA.contains(&cmd) {
            let r = self.screen.read_modified(aid::NONE, CMD_RMA.contains(&cmd));
            self.send_record(&r, out);
        } else if CMD_WSF.contains(&cmd) {
            self.structured_fields(rest, out);
        }
    }

    fn structured_fields(&mut self, mut data: &[u8], out: &mut Output) {
        while data.len() >= 3 {
            let len = match u16::from_be_bytes([data[0], data[1]]) as usize {
                0 => data.len(),
                l => l.min(data.len()),
            };
            if len < 3 {
                return;
            }
            let sf = &data[2..len];
            match sf {
                // Read Partition Query / Query List.
                [0x01, 0xFF, 0x02 | 0x03, ..] => {
                    let r = query_reply(&self.screen);
                    self.send_record(&r, out);
                }
                // Outbound 3270DS: partition, kommando, WCC och data.
                [0x40, _pid, cmd, rest @ ..] => {
                    let mut d = vec![*cmd];
                    d.extend_from_slice(rest);
                    self.process_3270(&d, out);
                }
                _ => {}
            }
            data = &data[len..];
        }
    }

    /// En tangentfunktion. Ger svar till värden och en ny skärm.
    pub fn action(&mut self, a: Action) -> Output {
        let mut out = Output::default();
        self.message = "";
        let aid_code = match a {
            Action::Enter => Some(aid::ENTER),
            Action::Pf(k) => Some(aid::pf(k)),
            Action::Pa(1) => Some(aid::PA1),
            Action::Pa(2) => Some(aid::PA2),
            Action::Pa(_) => Some(aid::PA3),
            Action::Clear => Some(aid::CLEAR),
            _ => None,
        };
        if let Some(code) = aid_code {
            if self.screen.locked {
                self.message = "X SYSTEM";
            } else {
                if code == aid::CLEAR {
                    self.screen.clear();
                }
                let r = self.screen.read_modified(code, false);
                self.screen.locked = true;
                self.screen.insert = false;
                self.send_record(&r, &mut out);
            }
        } else {
            let s = &mut self.screen;
            let n = s.rows * s.cols;
            match a {
                Action::Attn => out.to_host.extend_from_slice(&[IAC, IP]),
                Action::Reset => {
                    s.locked = false;
                    s.insert = false;
                }
                Action::Tab => s.tab(),
                Action::BackTab => s.backtab(),
                Action::Newline => s.newline(),
                Action::Home => s.cursor = if s.formatted() { s.next_unprotected(n - 1).unwrap_or(0) } else { 0 },
                Action::Up => s.cursor = (s.cursor + n - s.cols) % n,
                Action::Down => s.cursor = (s.cursor + s.cols) % n,
                Action::Left => s.cursor = s.dec(s.cursor),
                Action::Right => s.cursor = s.inc(s.cursor),
                Action::Backspace => {
                    let prev = s.dec(s.cursor);
                    if !s.locked && !(s.formatted() && s.is_protected(prev)) {
                        s.cursor = prev;
                        s.delete_char();
                    }
                }
                Action::Delete if !s.locked => s.delete_char(),
                Action::EraseEof if !s.locked => s.erase_eof(),
                Action::EraseInput if !s.locked => s.erase_input(),
                Action::Insert => s.insert = !s.insert,
                _ => {}
            }
        }
        out.display = self.render();
        out
    }

    /// Text från tangentbordet (eller ett skript): skrivbara tecken redigerar skärmen; CR = Enter
    /// (skicka), TAB = nästa fält, BS/DEL = backsteg, ESC = Reset, ^C = Attn.
    pub fn type_text(&mut self, text: &str) -> Output {
        let mut out = Output::default();
        for c in text.chars() {
            let o = match c {
                '\r' | '\n' => self.action(Action::Enter),
                '\t' => self.action(Action::Tab),
                '\x7f' | '\x08' => self.action(Action::Backspace),
                '\x1b' => self.action(Action::Reset),
                '\x03' => self.action(Action::Attn),
                c if (c as u32) < 0x20 => continue,
                c => {
                    self.message = "";
                    if let Err(e) = self.screen.type_char(c) {
                        self.message = e;
                    }
                    Output::default()
                }
            };
            out.to_host.extend(o.to_host);
        }
        out.display = self.render();
        out
    }
}

/// Query Reply (svar på Read Partition Query): Summary, Usable Area och Implicit Partition.
fn query_reply(s: &Screen) -> Vec<u8> {
    // Usable Area = den största (alternativa) storleken; Implicit Partition = standard och alternativ.
    let (w, h) = (s.alt.1 as u16, s.alt.0 as u16);
    let mut out = vec![aid::STRUCTURED_FIELD];
    let mut field = |code: u8, body: &[u8]| {
        let len = (body.len() + 4) as u16;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&[0x81, code]);
        out.extend_from_slice(body);
    };
    field(0x80, &[0x80, 0x81, 0xA6]);
    let mut ua = vec![0x01, 0x00];
    ua.extend_from_slice(&w.to_be_bytes());
    ua.extend_from_slice(&h.to_be_bytes());
    ua.extend_from_slice(&[0x00, 0x00, 0x0A, 0x02, 0xE5, 0x00, 0x02, 0x00, 0x6F, 0x09, 0x0C]);
    ua.extend_from_slice(&(w * h).to_be_bytes());
    field(0x81, &ua);
    let mut ip = vec![0x00, 0x00, 0x0B, 0x01, 0x00];
    for v in [80, 24, w, h] {
        ip.extend_from_slice(&v.to_be_bytes());
    }
    field(0xA6, &ip);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ebcdic(s: &str) -> Vec<u8> {
        s.chars().map(char_to_ebcdic).collect()
    }

    /// Förhandlar TN3270E som en server (RFC 2355) och returnerar sessionen.
    fn negotiated() -> Tn3270 {
        let mut t = Tn3270::new();
        let o = t.feed(&[IAC, DO, OPT_TN3270E]);
        assert_eq!(o.to_host, [IAC, WILL, OPT_TN3270E]);
        let o = t.feed(&[IAC, SB, OPT_TN3270E, E_SEND, E_DEVICE_TYPE, IAC, SE]);
        let mut want = vec![IAC, SB, OPT_TN3270E, E_DEVICE_TYPE, E_REQUEST];
        want.extend_from_slice(b"IBM-3278-2-E");
        want.extend_from_slice(&[IAC, SE]);
        assert_eq!(o.to_host, want);
        let mut is = vec![IAC, SB, OPT_TN3270E, E_DEVICE_TYPE, E_IS];
        is.extend_from_slice(b"IBM-3278-2-E");
        is.push(E_CONNECT);
        is.extend_from_slice(b"LU0042");
        is.extend_from_slice(&[IAC, SE]);
        let o = t.feed(&is);
        assert_eq!(o.to_host, [IAC, SB, OPT_TN3270E, E_FUNCTIONS, E_REQUEST, E_FUNC_RESPONSES, IAC, SE]);
        let o = t.feed(&[IAC, SB, OPT_TN3270E, E_FUNCTIONS, E_IS, E_FUNC_RESPONSES, IAC, SE]);
        assert!(o.to_host.is_empty());
        assert!(t.tn3270e);
        assert_eq!(t.lu.as_deref(), Some("LU0042"));
        t
    }

    /// En inloggningsbild: skyddad rubrik, oskyddat fält för användare, dolt lösenordsfält och ett
    /// numeriskt fält.
    fn logon_screen() -> Vec<u8> {
        let mut d = vec![E_DT_3270_DATA, 0, E_RSF_ALWAYS, 0, 7, CMD_EW[0], 0xC3];
        d.extend_from_slice(&[ORDER_SBA]);
        d.extend_from_slice(&encode_addr(0));
        d.extend_from_slice(&[ORDER_SF, 0xE8]); // skyddat, ljust
        d.extend(ebcdic("REMOTISH TEST"));
        d.extend_from_slice(&[ORDER_SBA]);
        d.extend_from_slice(&encode_addr(80));
        d.extend_from_slice(&[ORDER_SF, 0x60]);
        d.extend(ebcdic("USERID ===>"));
        d.extend_from_slice(&[ORDER_SF, 0x40, ORDER_IC]);
        d.extend_from_slice(&[ORDER_RA]);
        d.extend_from_slice(&encode_addr(100));
        d.push(0);
        d.extend_from_slice(&[ORDER_SF, 0x60]);
        d.extend_from_slice(&[ORDER_SBA]);
        d.extend_from_slice(&encode_addr(160));
        d.extend_from_slice(&[ORDER_SF, 0x60]);
        d.extend(ebcdic("PASSWORD ==>"));
        d.extend_from_slice(&[ORDER_SF, 0x4C]); // oskyddat, dolt
        d.extend_from_slice(&[ORDER_SBA]);
        d.extend_from_slice(&encode_addr(190));
        d.extend_from_slice(&[ORDER_SF, 0x60]);
        d.extend(ebcdic("ANTAL"));
        d.extend_from_slice(&[ORDER_SF, 0x50]); // numeriskt
        d.extend_from_slice(&[ORDER_SBA]);
        d.extend_from_slice(&encode_addr(200));
        d.extend_from_slice(&[ORDER_SF, 0xF0]); // autoskip
        d.extend_from_slice(&[ORDER_SBA]);
        d.extend_from_slice(&encode_addr(23 * 80));
        d.extend_from_slice(&[ORDER_SFE, 2, 0xC0, 0x60, 0x42, 0xF6]);
        d.extend(ebcdic("PF3=SLUT"));
        let mut rec = Vec::new();
        for b in d {
            rec.push(b);
            if b == IAC {
                rec.push(IAC);
            }
        }
        rec.extend_from_slice(&[IAC, EOR]);
        rec
    }

    #[test]
    fn ebcdic_table_round_trips() {
        assert_eq!(ebcdic("ABC xyz 0129"), [0xC1, 0xC2, 0xC3, 0x40, 0xA7, 0xA8, 0xA9, 0x40, 0xF0, 0xF1, 0xF2, 0xF9]);
        for b in 0x41..=0xFEu8 {
            let c = ebcdic_to_char(b);
            assert_eq!(char_to_ebcdic(c), b, "0x{b:02X} = {c:?}");
        }
        assert_eq!(ebcdic_to_char(0x5B), '$');
        assert_eq!(ebcdic_to_char(0x7C), '@');
        assert_eq!(decode_addr(0x40, 0x40), 0);
        assert_eq!(decode_addr(encode_addr(1919)[0], encode_addr(1919)[1]), 1919);
        assert_eq!(decode_addr(0x07, 0x7F), 0x77F, "14-bitarsadress");
        assert_eq!(aid::pf(1), 0xF1);
        assert_eq!(aid::pf(12), 0x7C);
        assert_eq!(aid::pf(13), 0xC1);
        assert_eq!(aid::pf(24), 0x4C);
    }

    #[test]
    fn tn3270e_negotiation_write_and_read_modified() {
        let mut t = negotiated();
        let o = t.feed(&logon_screen());
        // Positivt svar (RESPONSES, ALWAYS-RESPONSE) med samma sekvensnummer.
        assert_eq!(o.to_host, [E_DT_RESPONSE, 0, 0, 0, 7, 0, IAC, EOR]);
        let text = t.screen.text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], " REMOTISH TEST");
        assert_eq!(lines[1], " USERID ===>");
        assert!(lines[2].starts_with(" PASSWORD ==> ") && lines[2].ends_with(" ANTAL"), "{:?}", lines[2]);
        assert_eq!(lines[23], " PF3=SLUT");
        assert_eq!(t.screen.cursor, 93, "IC efter USERID-fältets attribut");
        assert!(!t.screen.locked, "WCC låste upp tangentbordet");
        let disp = String::from_utf8(o.display).unwrap();
        assert!(disp.contains("USERID ===>"), "{disp}");
        assert!(disp.contains("X SYSTEM") || disp.contains("LU=LU0042"));
        assert!(disp.contains("\x1b[0;33m"), "SFE-färg gul");

        // Skriv användare, tabba till det dolda lösenordsfältet och det numeriska fältet.
        t.type_text("alice");
        t.action(Action::Tab);
        assert_eq!(t.screen.cursor, 174);
        t.type_text("hemligt");
        assert!(!t.screen.text().contains("hemligt"), "dolt fält visas inte");
        t.action(Action::Tab);
        assert_eq!(t.screen.cursor, 197);
        let o = t.type_text("x");
        assert!(o.to_host.is_empty());
        assert!(String::from_utf8_lossy(&o.display).contains("X NUM"));
        t.type_text("42");
        // Skyddat fält: inget skrivs.
        t.screen.cursor = 5;
        t.type_text("Z");
        assert!(!t.screen.text().contains('Z'));
        t.screen.cursor = 197;

        // Enter: AID, markör, ändrade fält (SBA + data, null utelämnas), TN3270E-huvud, EOR.
        let o = t.action(Action::Enter);
        let mut want = vec![E_DT_3270_DATA, 0, 0, 0, 0, aid::ENTER];
        want.extend_from_slice(&encode_addr(197));
        want.push(ORDER_SBA);
        want.extend_from_slice(&encode_addr(93));
        want.extend(ebcdic("alice"));
        want.push(ORDER_SBA);
        want.extend_from_slice(&encode_addr(174));
        want.extend(ebcdic("hemligt"));
        want.push(ORDER_SBA);
        want.extend_from_slice(&encode_addr(197));
        want.extend(ebcdic("42"));
        want.extend_from_slice(&[IAC, EOR]);
        assert_eq!(o.to_host, want);
        assert!(t.screen.locked);
        assert!(String::from_utf8_lossy(&o.display).contains("X SYSTEM"));
        // Låst: inget skickas förrän Reset eller värden låser upp.
        assert!(t.action(Action::Pf(3)).to_host.is_empty());
        t.action(Action::Reset);
        // PF3 och PA1 (kort läsning: bara AID).
        let o = t.action(Action::Pf(3));
        assert_eq!(&o.to_host[5..8], &[aid::pf(3), encode_addr(197)[0], encode_addr(197)[1]]);
        t.action(Action::Reset);
        let o = t.action(Action::Pa(1));
        assert_eq!(o.to_host, [E_DT_3270_DATA, 0, 0, 0, 2, aid::PA1, IAC, EOR]);
    }

    #[test]
    fn editing_keys() {
        let mut t = negotiated();
        t.feed(&logon_screen());
        t.type_text("abcdef");
        t.screen.cursor = 95;
        t.action(Action::Delete);
        assert!(t.screen.text().contains("USERID ===> abdef"));
        t.action(Action::Insert);
        t.type_text("X");
        assert!(t.screen.text().contains("USERID ===> abXdef"));
        t.action(Action::Insert);
        t.action(Action::Backspace);
        assert!(t.screen.text().contains("USERID ===> abdef"));
        t.action(Action::EraseEof);
        assert!(t.screen.text().contains("USERID ===> ab\n"));
        t.action(Action::Tab);
        t.type_text("pw");
        t.action(Action::BackTab);
        assert_eq!(t.screen.cursor, 174, "Backtab till början av nuvarande fält");
        t.action(Action::BackTab);
        assert_eq!(t.screen.cursor, 93);
        t.action(Action::EraseInput);
        assert!(!t.screen.text().contains("USERID ===> ab"));
        assert_eq!(t.screen.cursor, 93);
        t.action(Action::Newline);
        assert_eq!(t.screen.cursor, 174);
        // Clear: tom skärm och kort läsning.
        let o = t.action(Action::Clear);
        assert_eq!(&o.to_host[5..], &[aid::CLEAR, IAC, EOR]);
        assert!(t.screen.text().trim().is_empty());
        // Tangentmappningen enligt modulens dokumentation.
        let m = |shift, ctrl, alt| EmuMods { shift, ctrl, alt };
        assert_eq!(key_action(EmuKey::F(5), m(false, false, false)), Some(Action::Pf(5)));
        assert_eq!(key_action(EmuKey::F(5), m(true, false, false)), Some(Action::Pf(17)));
        assert_eq!(key_action(EmuKey::F(2), m(false, false, true)), Some(Action::Pa(2)));
        assert_eq!(key_action(EmuKey::Enter, m(false, false, false)), Some(Action::Newline));
        assert_eq!(key_action(EmuKey::Enter, m(true, false, false)), Some(Action::Enter));
        assert_eq!(key_action(EmuKey::Escape, m(true, false, false)), Some(Action::Clear));
        assert_eq!(key_action(EmuKey::End, m(false, false, false)), Some(Action::EraseEof));
        assert_eq!(key_action(EmuKey::Pause, m(false, false, false)), Some(Action::Attn));
    }

    #[test]
    fn models_and_alternate_size() {
        assert_eq!(Model::from_name("tn3270"), Model::M2);
        assert_eq!(Model::from_name("tn3270-4"), Model::M4);
        assert_eq!(Model::from_name("IBM-3278-5-E"), Model::M5);
        assert_eq!(Model::M3.size(), (32, 80));
        let mut t = Tn3270::with_model(Model::M4);
        let o = t.feed(&[IAC, DO, OPT_TTYPE, IAC, SB, OPT_TTYPE, 1, IAC, SE, IAC, DO, OPT_EOR, IAC, DO, OPT_BINARY]);
        assert!(String::from_utf8_lossy(&o.to_host).contains("IBM-3278-4-E"));
        // Erase/Write Alternate: 43×80; adress 42*80 = sista raden.
        let mut rec = vec![CMD_EWA[0], 0x02, ORDER_SBA];
        rec.extend_from_slice(&encode_addr(42 * 80));
        rec.extend(ebcdic("SISTA"));
        rec.extend_from_slice(&[IAC, EOR]);
        let o = t.feed(&rec);
        assert_eq!((t.screen.rows, t.screen.cols), (43, 80));
        assert_eq!(t.screen.text().lines().nth(42), Some("SISTA"));
        assert!(String::from_utf8_lossy(&o.display).contains("\x1b[44;1H"), "statusraden under rad 43");
        // Erase/Write: tillbaka till 24×80.
        t.feed(&[CMD_EW[0], 0x02, IAC, EOR]);
        assert_eq!((t.screen.rows, t.screen.cols), (24, 80));
        // Query Reply: Usable Area 80×43.
        let o = t.feed(&[CMD_WSF[0], 0x00, 0x05, 0x01, IAC, IAC, 0x02, IAC, EOR]);
        let ua = o.to_host.windows(2).position(|w| w == [0x81, 0x81]).unwrap();
        assert_eq!(&o.to_host[ua + 4..ua + 8], &[0, 80, 0, 43]);
        let mut m5 = Tn3270::with_model(Model::M5);
        m5.feed(&[IAC, DO, OPT_EOR, IAC, DO, OPT_BINARY, CMD_EWA[0], 0x02, IAC, EOR]);
        assert_eq!((m5.screen.rows, m5.screen.cols), (27, 132));
    }

    #[test]
    fn tn3270_fallback_without_tn3270e() {
        // RFC 1576: TERMINAL-TYPE, EOR och BINARY; inga TN3270E-huvuden.
        let mut t = Tn3270::new();
        let o = t.feed(&[IAC, DO, OPT_TTYPE, IAC, SB, OPT_TTYPE, 1, IAC, SE, IAC, DO, OPT_EOR, IAC, WILL, OPT_EOR, IAC, DO, OPT_BINARY, IAC, WILL, OPT_BINARY, IAC, DO, 1]);
        let mut want = vec![IAC, WILL, OPT_TTYPE, IAC, SB, OPT_TTYPE, 0];
        want.extend_from_slice(b"IBM-3278-2-E");
        want.extend_from_slice(&[IAC, SE, IAC, WILL, OPT_EOR, IAC, DO, OPT_EOR, IAC, WILL, OPT_BINARY, IAC, DO, OPT_BINARY, IAC, WONT, 1]);
        assert_eq!(o.to_host, want);
        assert!(t.in_3270_mode() && !t.tn3270e);
        let mut rec = vec![CMD_W[0], 0x02, ORDER_SBA];
        rec.extend_from_slice(&encode_addr(0));
        rec.extend(ebcdic("HEJ"));
        rec.extend_from_slice(&[IAC, EOR]);
        t.feed(&rec);
        assert!(t.screen.text().starts_with("HEJ"));
        // Oformaterad skärm: allt kan skrivas; Enter skickar texten utan huvud.
        t.screen.cursor = 80;
        t.type_text("ok");
        let o = t.action(Action::Enter);
        let mut want = vec![aid::ENTER];
        want.extend_from_slice(&encode_addr(82));
        want.extend(ebcdic("HEJok"));
        want.extend_from_slice(&[IAC, EOR]);
        assert_eq!(o.to_host, want);
        // Read Partition Query → Query Reply (AID 0x88).
        t.action(Action::Reset);
        // 0xFF i posten dubblas (IAC IAC).
        let o = t.feed(&[CMD_WSF[0], 0x00, 0x05, 0x01, IAC, IAC, 0x02, IAC, EOR]);
        assert_eq!(o.to_host[0], aid::STRUCTURED_FIELD);
        assert_eq!(&o.to_host[1..5], &[0x00, 0x07, 0x81, 0x80]);
        assert_eq!(&o.to_host[o.to_host.len() - 2..], &[IAC, EOR]);
        // Read Buffer.
        let o = t.feed(&[CMD_RB[0], IAC, EOR]);
        assert_eq!(o.to_host[0], aid::NONE);
        assert_eq!(o.to_host.len(), 1 + 2 + 1920 + 2);
        // DEVICE-TYPE REJECT → WONT TN3270E.
        let mut t = Tn3270::new();
        t.feed(&[IAC, DO, OPT_TN3270E]);
        let o = t.feed(&[IAC, SB, OPT_TN3270E, E_DEVICE_TYPE, E_REJECT, 5, 1, IAC, SE]);
        assert_eq!(o.to_host, [IAC, WONT, OPT_TN3270E]);
    }
}
