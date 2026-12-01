//! Wyse 50/60 och TVI910/925: icke-ANSI-terminaler vars styrsekvenser översätts till xterm-
//! sekvenser innan de når renderaren (webbvyns xterm.js och [`crate::Terminal`]).
//!
//! Efter Wyse 50/60 Programmer's Guide och TeleVideo 910/925 Operator's Manual (samma
//! grunduppsättning; TVI925 har ^V som markör ned):
//!
//! | Wyse/TVI | Betydelse | xterm |
//! |---|---|---|
//! | `^H` `^L` `^K` `^J` (`^V` TVI925) | vänster, höger, upp, ned | `BS`, `CSI C`, `CSI A`, `LF` (`CSI B`) |
//! | `^^` (RS) | hem | `CSI H` |
//! | `^_` (US) | ny rad | `CR LF` |
//! | `^Z`, `ESC *`, `ESC +`, `ESC :`, `ESC ;`, `ESC ,` | töm skärmen och gå hem | `CSI H CSI 2J` |
//! | `ESC = r c` | markör till rad `r-32`, kolumn `c-32` | `CSI r;c H` |
//! | `ESC a rr R ccc C` | markör (decimalt, Wyse) | `CSI r;c H` |
//! | `ESC T` / `ESC t` | radera till radslut | `CSI K` |
//! | `ESC Y` / `ESC y` | radera till skärmslut | `CSI J` |
//! | `ESC E` / `ESC R` | infoga/ta bort rad | `CSI L` / `CSI M` |
//! | `ESC Q` / `ESC W` | infoga/ta bort tecken | `CSI @` / `CSI P` |
//! | `ESC q` / `ESC r` | infogningsläge på/av | `CSI 4 h` / `CSI 4 l` |
//! | `ESC G n` | attribut: 1 osynlig, 2 blink, 4 omvänd, 8 understruken, `p`+ halv ljusstyrka | SGR |
//! | `ESC )` / `ESC (` | halv ljusstyrka (skrivskydd) på/av | `CSI 2m` / `CSI 22m` |
//! | `ESC j` | omvänd radmatning | `ESC M` |
//! | `ESC i` / `ESC I` | tabb / tabb bakåt | `HT` / `CSI Z` |
//! | ``ESC ` 0`` / ``ESC ` 1``, `ESC . n` | dölj/visa markör | `CSI ?25 l/h` |
//! | `ESC H ^B` / `ESC H ^C`, `ESC H x` | grafikläge på/av, ett grafiktecken | Unicode-linjer |
//! | `ESC F … CR`, `ESC f … CR`, `ESC z … DEL` | statusrad, värdmeddelande, programmerbara tangenter | ignoreras |
//! | `ESC SP` | terminal-id (Wyse) | svar `50 CR` / `60 CR` |
//! | `ESC ?` / `ESC b` (Wyse) | läs markören | svar `r c CR` (+0x20) / `lllRcccC` från `Terminal` |
//! | ``ESC ` :`` / ``ESC ` ;`` (Wyse 60) | 80/132 kolumner | töms bara med `ESC e /` |
//! | `ESC K` / `ESC J`, `ESC w C` / `ESC w B`, `ESC w 0–2` (Wyse 60) | nästa/föregående/given sida | sidbyte i `Terminal` |
//! | `ESC w G/H/I/J`, `ESC e F` / `ESC e G` (Wyse 60) | dela in minnet i sidor, economy 80 av/på | alla sidor töms |
//! | ``ESC w ` `` (Wyse 60) | läs sida och markör | svar `page r c CR` från `Terminal` |
//!
//! Wyse 60-delen är kontrollerad mot WY-60 Programmer's Guide (880261-01A, jan 1987,
//! <https://bitsavers.org/pdf/wyse/WY-60/880261-01A_WY-60_Programmers_Guide_Jan87.pdf>):
//! kapitel 4 "Defining the Data Area" (s. 18: ``ESC ` :``/``ESC ` ;``, skärmen töms bara när
//! width-change-clear mode är på, `ESC e /`; economy 80 `ESC e F`/`ESC e G` tömmer allt),
//! "Working in Display Memory" (s. 19–21: `ESC w length`, tabell 4-2 med 2 sidor à 24 rader i 80/132
//! kolumner och 3 i economy 80, `ESC w B`/`ESC w C`/`ESC w page`), "Activating a Window" (s. 25:
//! `ESC J`/`ESC K` visar den andra sidan när skärmen inte är delad), "Reading the Cursor's Address"
//! (s. 33: `ESC ?` ger `line col CR`, ``ESC w ` `` ger `page line col CR`, `ESC b` åtta byte `lll R ccc C`
//! utan CR; guiden skriver grav accent som ‘, som i ``ESC ` :``) och tabell D-2 (s. 60–62: `ESC J` "display previous page", `ESC K` "display next
//! page"). Fyra eller fler sidor (upp till sju) finns bara i lägena med icke-dolda attribut
//! (WY-50+, TVI …, bilaga F tabell F-3), inte i Wyse 60:s eget läge.
//!
//! Wyse 50 och TVI-terminalerna har inbäddade attribut: attributet tar en teckenposition
//! (visas som blanksteg; "nonhidden" i Programmer's Guide bilaga F). Wyse 60 har dolda
//! ("hidden") attribut som standard.

use crate::emulation::{Emulation, Filtered};

/// Remotish-intern OSC för "läs markören" (`ESC ?`, `ESC b`): [`crate::Terminal`] svarar i
/// Wyse-format när den kommit så långt i strömmen; xterm.js ignorerar okända OSC.
pub const CURSOR_QUERY_OSC: &[u8] = b"7770";

/// Remotish-intern OSC för Wyse 60:s sidor (`next`, `prev`, `goto;n`, `define;antal`):
/// [`crate::Terminal`] sparar sidorna och webbvyn ritas om från dess rutnät.
pub const PAGE_OSC: &[u8] = b"7771";

/// Flest skärmsidor i Wyse 60:s eget läge: 3 à 24 rader i economy 80-column mode
/// (Programmer's Guide tabell 4-2).
pub const PAGES: usize = 3;

/// Sidor vid start: 2 à 24 rader i 80/132 kolumner (tabell 4-2, `ESC w G` är standard).
pub const DEFAULT_PAGES: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
enum WState {
    Ground,
    Esc,
    /// Samlar `n` argumentbytes för kommandot.
    Args { cmd: u8, need: usize },
    /// Samlar till och med slutbyten (statusrad, värdmeddelande, tangentprogrammering, `ESC a`).
    Until { cmd: u8, end: u8 },
}

/// Översätter en Wyse- eller TVI-ström till xterm-sekvenser.
#[derive(Debug)]
pub struct WyseTranslator {
    emu: Emulation,
    state: WState,
    args: Vec<u8>,
    graphics: bool,
    /// Wyse 60: width-change-clear mode (`ESC e /` på, `ESC e .` av).
    width_clear: bool,
    /// Wyse 60: economy 80-column mode (`ESC e G` på, `ESC e F` av) och sidlängden (`ESC w length`).
    economy: bool,
    page_length: u8,
}

/// Wyse-grafiktecken (`ESC H`) → Unicode (enligt terminfo `wy50` acsc: `a;j5k3l2m1n8q:t4u9v=w0x6`).
fn wyse_graphic(c: u8) -> char {
    match c {
        b'0' => '┬',
        b'1' => '└',
        b'2' => '┌',
        b'3' => '┐',
        b'4' => '├',
        b'5' => '┘',
        b'6' => '│',
        b'7' => '█',
        b'8' => '┼',
        b'9' => '┤',
        b':' => '─',
        b';' => '▒',
        b'<' => '═',
        b'=' => '┴',
        b'>' => '║',
        b'?' => '▓',
        c => c as char,
    }
}

/// `ESC G n`: Wyse/TVI-attribut → SGR.
fn attribute_sgr(n: u8) -> String {
    let (bits, dim) = match n {
        0x30..=0x3f => (n - 0x30, false),
        0x70..=0x7f => (n - 0x70, true),
        _ => (0, false),
    };
    let mut s = String::from("\x1b[0");
    for (bit, code) in [(1, ";8"), (2, ";5"), (4, ";7"), (8, ";4")] {
        if bits & bit != 0 {
            s.push_str(code);
        }
    }
    if dim {
        s.push_str(";2");
    }
    s.push('m');
    s
}

impl WyseTranslator {
    pub fn new(emu: Emulation) -> WyseTranslator {
        WyseTranslator { emu, state: WState::Ground, args: Vec::new(), graphics: false, width_clear: false, economy: false, page_length: b'G' }
    }

    fn tvi(&self) -> bool {
        matches!(self.emu, Emulation::Tvi910 | Emulation::Tvi925)
    }

    pub fn feed(&mut self, data: &[u8], out: &mut Filtered, tab_as: Option<&str>) {
        for &b in data {
            self.step(b, out, tab_as);
        }
    }

    fn put(out: &mut Filtered, s: &str) {
        out.display.extend_from_slice(s.as_bytes());
    }

    fn step(&mut self, b: u8, out: &mut Filtered, tab_as: Option<&str>) {
        match self.state.clone() {
            WState::Ground => self.ground(b, out, tab_as),
            WState::Esc => {
                self.state = WState::Ground;
                self.esc(b, out);
            }
            WState::Args { cmd, need } => {
                self.args.push(b);
                if self.args.len() >= need {
                    self.state = WState::Ground;
                    let args = std::mem::take(&mut self.args);
                    self.command(cmd, &args, out);
                }
            }
            WState::Until { cmd, end } => {
                // ESC a avslutas av 'C'; strängar av CR eller DEL. Skydd mot oändliga strängar.
                let done = b == end || (end == b'\r' && b == 0x7f) || self.args.len() > 512;
                if done {
                    self.state = WState::Ground;
                    let args = std::mem::take(&mut self.args);
                    self.command(cmd, &args, out);
                } else {
                    self.args.push(b);
                }
            }
        }
    }

    fn ground(&mut self, b: u8, out: &mut Filtered, tab_as: Option<&str>) {
        match b {
            0x1b => self.state = WState::Esc,
            0x07 | 0x08 | 0x0d => out.display.push(b),
            0x09 => match tab_as {
                Some(t) => Self::put(out, t),
                None => out.display.push(b),
            },
            0x0a => out.display.push(b),
            0x0b => Self::put(out, "\x1b[A"),
            0x0c => Self::put(out, "\x1b[C"),
            0x16 if self.emu == Emulation::Tvi925 => Self::put(out, "\x1b[B"),
            0x1a => Self::put(out, "\x1b[H\x1b[2J"),
            0x1e => Self::put(out, "\x1b[H"),
            0x1f => Self::put(out, "\r\n"),
            // Övriga styrtecken (NUL, SO/SI = lås/lås upp tangentbordet …) visas inte.
            0x00..=0x1f | 0x7f => {}
            0x20..=0x7e if self.graphics => {
                let mut buf = [0u8; 4];
                Self::put(out, wyse_graphic(b).encode_utf8(&mut buf));
            }
            _ => out.display.push(b),
        }
    }

    fn esc(&mut self, b: u8, out: &mut Filtered) {
        let args = |n| WState::Args { cmd: b, need: n };
        match b {
            b'=' => self.state = args(2),
            b'G' | b'`' | b'.' | b'H' | b'e' | b'c' | b'x' | b'~' => self.state = args(1),
            b'A' => self.state = args(2),
            // Wyse 60 `ESC w`: ett tecken, `ESC w @ page line col` tre till.
            b'w' if self.emu == Emulation::Wyse60 => self.state = args(1),
            b'a' => self.state = WState::Until { cmd: b, end: b'C' },
            b'F' | b'f' => self.state = WState::Until { cmd: b, end: b'\r' },
            b'z' => self.state = WState::Until { cmd: b, end: 0x7f },
            b'*' | b'+' | b':' | b';' | b',' => {
                self.graphics = false;
                Self::put(out, "\x1b[0m\x1b[H\x1b[2J");
            }
            b'T' | b't' => Self::put(out, "\x1b[K"),
            b'Y' | b'y' => Self::put(out, "\x1b[J"),
            b'E' => Self::put(out, "\x1b[L"),
            b'R' => Self::put(out, "\x1b[M"),
            b'Q' => Self::put(out, "\x1b[@"),
            b'W' => Self::put(out, "\x1b[P"),
            b'q' => Self::put(out, "\x1b[4h"),
            b'r' => Self::put(out, "\x1b[4l"),
            b')' => Self::put(out, "\x1b[2m"),
            b'(' => Self::put(out, "\x1b[22m"),
            b'j' => Self::put(out, "\x1bM"),
            b'i' => out.display.push(b'\t'),
            b'I' => Self::put(out, "\x1b[Z"),
            // TVI925 grafikläge.
            b'$' if self.tvi() => self.graphics = true,
            b'%' if self.tvi() => self.graphics = false,
            // Wyse: läs terminal-id.
            b' ' if matches!(self.emu, Emulation::Wyse50 | Emulation::Wyse60) => {
                out.reply.extend_from_slice(if self.emu == Emulation::Wyse60 { b"60\r" } else { b"50\r" });
            }
            // Läs markören: svaret byggs av Terminal när strömmen fram hit är ritad (en
            // Remotish-intern OSC som xterm.js ignorerar).
            b'?' => Self::put(out, &format!("\x1b]{};esc\x07", std::str::from_utf8(CURSOR_QUERY_OSC).unwrap_or(""))),
            b'b' if !self.tvi() => Self::put(out, &format!("\x1b]{};dec\x07", std::str::from_utf8(CURSOR_QUERY_OSC).unwrap_or(""))),
            // Wyse 60: "Activate other window/display next (previous) page" (tabell D-2).
            b'K' if self.emu == Emulation::Wyse60 => Self::page(out, "next"),
            b'J' if self.emu == Emulation::Wyse60 => Self::page(out, "prev"),
            // Lås tangentbordet, tangentklick m.m.: inget att visa.
            _ => {}
        }
    }

    /// Sidkommando till `Terminal` (se [`PAGE_OSC`]).
    fn page(out: &mut Filtered, what: &str) {
        Self::put(out, &format!("\x1b]{};{what}\x07", std::str::from_utf8(PAGE_OSC).unwrap_or("")));
    }

    /// Antalet sidor för sidlängden och economy-läget (tabell 4-2, 24 datarader).
    fn page_count(&self) -> usize {
        match (self.page_length, self.economy) {
            // 2 x lines: en sida på 48 rader (visas som en sida).
            (b'H', _) => 1,
            // `*`: en skärmsida och resten av minnet.
            (b'J', _) => 2,
            // 1 x lines (och `I`, som bara finns i WY-50+, blir 1 x lines).
            (_, true) => 3,
            (_, false) => DEFAULT_PAGES,
        }
    }

    fn command(&mut self, cmd: u8, args: &[u8], out: &mut Filtered) {
        match cmd {
            b'w' => match args {
                [b'B'] => Self::page(out, "prev"),
                [b'C'] => Self::page(out, "next"),
                [p @ b'0'..=b'6'] => Self::page(out, &format!("goto;{}", p - b'0')),
                [l @ (b'G' | b'H' | b'I' | b'J')] => {
                    self.page_length = if *l == b'I' { b'G' } else { *l };
                    Self::page(out, &format!("define;{}", self.page_count()));
                }
                // ESC w @ page line col: adressering på en sida som kanske inte visas; läses bort.
                [b'@'] => {
                    self.state = WState::Args { cmd: b'@', need: 3 };
                }
                [b'`'] => Self::put(out, &format!("\x1b]{};page\x07", std::str::from_utf8(CURSOR_QUERY_OSC).unwrap_or(""))),
                // ESC w E/F: rulla fönstret i sidan (delad skärm finns inte).
                _ => {}
            },
            b'e' if self.emu == Emulation::Wyse60 => match args[0] {
                b'/' => self.width_clear = true,
                b'.' => self.width_clear = false,
                // Economy 80 av/på tömmer hela minnet (s. 18) och ändrar antalet sidor.
                b'F' | b'G' => {
                    self.economy = args[0] == b'G';
                    Self::page(out, &format!("define;{}", self.page_count()));
                }
                _ => {}
            },
            b'=' => {
                let row = args[0].saturating_sub(0x1f).max(1);
                let col = args[1].saturating_sub(0x1f).max(1);
                Self::put(out, &format!("\x1b[{row};{col}H"));
            }
            b'a' => {
                // rrRcccC (decimalt, 1-baserat).
                let s = String::from_utf8_lossy(args);
                if let Some((r, c)) = s.split_once('R') {
                    let row: u32 = r.trim().parse().unwrap_or(1);
                    let col: u32 = c.trim().parse().unwrap_or(1);
                    Self::put(out, &format!("\x1b[{};{}H", row.max(1), col.max(1)));
                }
            }
            b'G' => {
                Self::put(out, &attribute_sgr(args[0]));
                // Inbäddat attribut tar en position (Wyse 50, TVI); Wyse 60 har icke-inbäddade.
                if self.emu != Emulation::Wyse60 {
                    out.display.push(b' ');
                }
            }
            b'`' => match args[0] {
                b'0' => Self::put(out, "\x1b[?25l"),
                b'1'..=b'5' => Self::put(out, "\x1b[?25h"),
                // Wyse 60: 80 (`:`) eller 132 (`;`) kolumner. Skärmen töms bara i width-change-
                // clear mode (s. 18); antalet kolumner följer fönstret (webbvyn anpassar storleken).
                b':' | b';' if self.width_clear => Self::put(out, "\x1b[0m\x1b[H\x1b[2J"),
                _ => {}
            },
            b'.' => match args[0] {
                b'0' => Self::put(out, "\x1b[?25l"),
                b'1' | b'3' => Self::put(out, "\x1b[?25h\x1b[1 q"),
                b'2' | b'4' => Self::put(out, "\x1b[?25h\x1b[2 q"),
                _ => {}
            },
            b'H' => match args[0] {
                0x02 => self.graphics = true,
                0x03 => self.graphics = false,
                c => {
                    let mut buf = [0u8; 4];
                    Self::put(out, wyse_graphic(c).encode_utf8(&mut buf));
                }
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Terminal;
    use crate::emulation::{Emulation, FilterOptions, StreamFilter};

    /// Matar en Wyse/TVI-ström genom översättningen till en Terminal och ger skärmens rader.
    fn screen(emu: Emulation, data: &[u8]) -> (Terminal, Vec<u8>) {
        let mut f = StreamFilter::new(emu, FilterOptions::default());
        let out = f.feed(data);
        let mut t = Terminal::new(80, 24);
        t.feed(&out.display);
        (t, out.reply)
    }

    #[test]
    fn wyse50_cursor_addressing_and_clear() {
        // ESC = rad kolumn (+32), ESC a decimalt, ^^ hem, ^Z töm.
        let (t, _) = screen(Emulation::Wyse50, b"skrap\x1a\x1b=%*TOPP\x1b=7 VANSTER\x1ea\x1e\x1b=\"(MITT\x1ba10R40CDEC");
        assert_eq!(t.row_text(5).trim_end(), format!("{}TOPP", " ".repeat(10)));
        assert_eq!(t.row_text(23).trim_end(), "VANSTER");
        assert!(t.row_text(0).starts_with('a'), "hem efter ^^");
        assert_eq!(t.row_text(2).trim_end(), format!("{}MITT", " ".repeat(8)));
        assert_eq!(t.row_text(9).trim_end(), format!("{}DEC", " ".repeat(39)));
        assert!(!t.screen_text().contains("skrap"), "^Z tömde skärmen");
    }

    #[test]
    fn wyse_cursor_movement_and_editing() {
        // ^K upp, ^L höger, ^H vänster, ^J ned; ESC T raderar radslut; ESC W tar bort tecken.
        let (t, _) = screen(Emulation::Wyse60, b"\x1b=\" ABCDEFG\x08\x08\x08\x1bT\x0b\x0c\x0cX\x0a\x08\x08Y\x1b=$ 12345\x1b=$!\x1bW");
        assert_eq!(t.row_text(1).trim_end(), "      X");
        assert_eq!(t.row_text(2).trim_end(), "ABCD Y");
        assert_eq!(&t.row_text(4)[..4], "1345");
        let (t, _) = screen(Emulation::Wyse50, b"rad1\r\nrad2\r\nrad3\x1b=  \x1bR\x1b=! \x1bEny");
        assert_eq!(t.row_text(0).trim_end(), "rad2");
        assert_eq!(t.row_text(1).trim_end(), "ny");
        assert_eq!(t.row_text(2).trim_end(), "rad3");
    }

    #[test]
    fn wyse_attributes_graphics_and_status_line() {
        // ESC G 4 = omvänd (inbäddat: tar en position), ESC G 0 = normal.
        let (t, _) = screen(Emulation::Wyse50, b"A\x1bG4INV\x1bG0B");
        assert_eq!(t.row_text(0).trim_end(), "A INV B");
        assert!(t.cell(0, 2).style.inverse && !t.cell(0, 6).style.inverse);
        assert!(t.cell(0, 1).style.inverse, "attributpositionen har det nya attributet");
        // Wyse 60: icke-inbäddade attribut, understrykning + halv ljusstyrka (`x` = 8 + p).
        let (t, _) = screen(Emulation::Wyse60, b"A\x1bGxU\x1bG0B");
        assert_eq!(t.row_text(0).trim_end(), "AUB");
        assert!(t.cell(0, 1).style.underline && t.cell(0, 1).style.dim);
        // Grafikläge: ESC H ^B … ESC H ^C.
        let (t, _) = screen(Emulation::Wyse50, b"\x1bH\x022::3\x1bH\x03\r\n\x1bH6x\x1bH6");
        assert_eq!(t.row_text(0).trim_end(), "┌──┐");
        assert_eq!(t.row_text(1).trim_end(), "│x│");
        // Statusrad och programmerbara tangenter visas inte.
        let (t, _) = screen(Emulation::Wyse50, b"\x1bFSTATUSRAD\r\x1bz@TEXT\x7fOK");
        assert_eq!(t.row_text(0).trim_end(), "OK");
        // Markören dold och visad.
        let (t, _) = screen(Emulation::Wyse50, b"\x1b`0");
        assert!(!t.cursor_visible());
    }

    #[test]
    fn wyse_identification() {
        assert_eq!(screen(Emulation::Wyse50, b"\x1b ").1, b"50\r");
        assert_eq!(screen(Emulation::Wyse60, b"\x1b ").1, b"60\r");
        assert!(screen(Emulation::Tvi925, b"\x1b ").1.is_empty());
    }

    #[test]
    fn read_cursor_answered_by_terminal() {
        // ESC ? efter adressering: rad 6, kolumn 11 (+0x20 = '%', '*'); svaret kommer från
        // Terminal, med positionen där frågan står i strömmen.
        let (mut t, reply) = screen(Emulation::Wyse50, b"\x1b=%*\x1b?ABC");
        assert!(reply.is_empty());
        assert_eq!(t.take_responses(), b"%*\r");
        assert_eq!(t.row_text(5).trim_end(), format!("{}ABC", " ".repeat(10)), "frågan syns inte");
        // ESC b: åtta byte "lllRcccC" utan CR (Programmer's Guide s. 33).
        let (mut t, _) = screen(Emulation::Wyse60, b"\x1ba10R40C\x1bb");
        assert_eq!(t.take_responses(), b"010R040C");
        let (mut t, _) = screen(Emulation::Tvi925, b"\x1b=\"#\x1b?");
        assert_eq!(t.take_responses(), b"\"#\r");
        // Wyse 60: byte till 132/80 kolumner tömmer skärmen bara i width-change-clear mode (s. 18).
        let (t, _) = screen(Emulation::Wyse60, b"gammalt\x1b`;ny");
        assert_eq!(t.row_text(0).trim_end(), "gammaltny");
        let (t, _) = screen(Emulation::Wyse60, b"gammalt\x1be/\x1b`;ny\x1be.\x1b`:!");
        assert_eq!(t.row_text(0).trim_end(), "ny!");
    }

    #[test]
    fn wyse60_pages() {
        // Två sidor à 24 rader (tabell 4-2). Sida 0, ESC K till sida 1 (tom), ESC J tillbaka:
        // sida 0 med sin markör och färg.
        let mut f = StreamFilter::new(Emulation::Wyse60, FilterOptions::default());
        let mut t = Terminal::new(80, 24);
        t.feed(&f.feed(b"\x1b=  SIDA0 \x1bG4INV\x1bG0").display);
        assert!(!t.take_page_switched());
        t.feed(&f.feed(b"\x1bK\x1b=! SIDA1").display);
        assert!(t.take_page_switched());
        assert_eq!(t.page(), 1);
        assert!(!t.screen_text().contains("SIDA0"));
        assert_eq!(t.row_text(1).trim_end(), "SIDA1");
        t.feed(&f.feed(b"\x1bJ").display);
        assert!(t.take_page_switched());
        assert_eq!(t.row_text(0).trim_end(), "SIDA0 INV");
        assert!(!t.screen_text().contains("SIDA1"));
        assert_eq!((t.cursor_row(), t.cursor_col()), (0, 9), "sidans egen markör");
        // Omritningen till webbvyn ger samma bild i en ny terminal.
        let mut v = Terminal::new(80, 24);
        v.feed(&t.repaint());
        assert_eq!(v.screen_text(), t.screen_text());
        assert!(v.cell(0, 6).style.inverse && !v.cell(0, 0).style.inverse);
        assert_eq!((v.cursor_row(), v.cursor_col()), (0, 9));
        // Med två sidor visar ESC J och ESC K "the other page" (s. 25): ESC J på sida 0 ger sida 1,
        // ESC K på sida 1 ger sida 0.
        t.feed(&f.feed(b"\x1bJ").display);
        assert!(t.take_page_switched());
        assert_eq!(t.page(), 1);
        t.feed(&f.feed(b"\x1bK").display);
        assert_eq!(t.page(), 0);
        // ESC w C / ESC w B (nästa/föregående) och ESC w page; sida 2 finns bara i economy-läget.
        t.feed(&f.feed(b"\x1bwC").display);
        assert_eq!(t.page(), 1);
        t.feed(&f.feed(b"\x1bwB").display);
        assert_eq!(t.page(), 0);
        t.feed(&f.feed(b"\x1bw1").display);
        assert_eq!(t.page(), 1);
        t.feed(&f.feed(b"\x1bw2").display);
        assert_eq!(t.page(), 1, "ingen sida 2 utan economy 80");
        // ESC w `: sidnummer, rad och kolumn (+0x20), CR. Kommandot syns inte.
        t.feed(&f.feed(b"\x1bw`X").display);
        assert_eq!(t.take_responses(), b"1!%\r");
        assert_eq!(t.row_text(1).trim_end(), "SIDA1X");
        // Economy 80 (ESC e G) tömmer minnet och ger tre sidor.
        t.feed(&f.feed(b"\x1beG").display);
        assert_eq!((t.page(), t.cursor_row(), t.cursor_col()), (0, 0, 0));
        assert!(!t.screen_text().contains("SIDA"), "minnet tömt");
        t.feed(&f.feed(b"\x1bw2TRE\x1bK").display);
        assert_eq!(t.page(), 0, "från sida 2 runt till sida 0");
        t.feed(&f.feed(b"\x1bJ").display);
        assert_eq!((t.page(), t.row_text(0).trim_end()), (2, "TRE"));
        // ESC w H: en sida på 2 x 24 rader, sidbyten gör inget; ESC w G tillbaka till 1 x lines.
        t.feed(&f.feed(b"\x1beF\x1bwH").display);
        assert_eq!(t.page(), 0);
        t.take_page_switched();
        t.feed(&f.feed(b"\x1bK\x1bwC").display);
        assert!(!t.take_page_switched());
        t.feed(&f.feed(b"\x1bwG\x1bK").display);
        assert_eq!(t.page(), 1);
        // ESC w @ page line col läses bort utan att synas.
        t.feed(&f.feed(b"\x1bw@0  ok").display);
        assert!(t.screen_text().contains("ok") && !t.screen_text().contains('@'));
        // Wyse 50 har inga sidor.
        let mut f50 = StreamFilter::new(Emulation::Wyse50, FilterOptions::default());
        t.take_page_switched();
        t.feed(&f50.feed(b"\x1bK").display);
        assert!(!t.take_page_switched());
    }

    #[test]
    fn tvi925_and_tvi910() {
        // TVI925: ^V = ned, ESC Y radera till skärmslut, ESC j omvänd radmatning.
        let (t, _) = screen(Emulation::Tvi925, b"\x1b=  X\x16\x08Y\x1b=\" Z\x1bj\x1bjW\x1b=$ kvar\x1b=$ \x1bY");
        assert_eq!(t.row_text(0).trim_end(), "XW");
        assert_eq!(t.row_text(1).trim_end(), "Y");
        assert_eq!(t.row_text(2).trim_end(), "Z");
        assert!(!t.screen_text().contains("kvar"));
        // TVI910: ^V gör inget; ESC ) halv ljusstyrka.
        let (t, _) = screen(Emulation::Tvi910, b"a\x16b\x1b)c\x1b(d");
        assert_eq!(t.row_text(0).trim_end(), "abcd");
        assert!(t.cell(0, 2).style.dim && !t.cell(0, 3).style.dim);
        // ESC sekvens delad mellan två anrop.
        let mut f = StreamFilter::new(Emulation::Tvi925, FilterOptions::default());
        let mut d = f.feed(b"\x1b=").display;
        d.extend(f.feed(b"\"#Q").display);
        assert_eq!(d, b"\x1b[3;4HQ");
    }
}
