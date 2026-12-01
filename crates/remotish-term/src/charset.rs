//! Teckenkodning mot fjärrsidan:
//! UTF-8 eller en åttabitarskodning (ISO-8859-1, ISO-8859-15, Windows-1252, CP437).
//! Terminalen och webbvyn arbetar alltid i UTF-8; data från och till servern omkodas.

/// En teckenkodning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Charset {
    #[default]
    Utf8,
    Latin1,
    Latin9,
    Windows1252,
    Cp437,
}

/// Windows-1252: 0x80–0x9F (övriga som ISO-8859-1). `\u{FFFD}` = odefinierad.
const CP1252_HIGH: [char; 32] = [
    '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}', 'Ž', '\u{FFFD}', '\u{FFFD}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š',
    '›', 'œ', '\u{FFFD}', 'ž', 'Ÿ',
];

/// CP437 (IBM PC): 0x80–0xFF.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ',
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐',
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀',
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// ISO-8859-15 skiljer sig från ISO-8859-1 på åtta positioner.
const LATIN9_DIFF: [(u8, char); 8] = [(0xA4, '€'), (0xA6, 'Š'), (0xA8, 'š'), (0xB4, 'Ž'), (0xB8, 'ž'), (0xBC, 'Œ'), (0xBD, 'œ'), (0xBE, 'Ÿ')];

impl Charset {
    /// Tolkar ett kodningsnamn (skiftlägesokänsligt; `None` för okända).
    pub fn from_name(name: &str) -> Option<Charset> {
        let n: String = name.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        Some(match n.as_str() {
            "" | "utf8" | "default" => Charset::Utf8,
            "iso88591" | "latin1" | "westerneuropeaniso" => Charset::Latin1,
            "iso885915" | "latin9" => Charset::Latin9,
            "windows1252" | "cp1252" | "westerneuropeanwindows" => Charset::Windows1252,
            "cp437" | "ibm437" | "oemunitedstates" | "dos" => Charset::Cp437,
            _ => return None,
        })
    }

    pub fn is_utf8(self) -> bool {
        self == Charset::Utf8
    }

    fn decode_byte(self, b: u8) -> char {
        if b < 0x80 {
            return b as char;
        }
        match self {
            Charset::Utf8 | Charset::Latin1 => b as char,
            Charset::Latin9 => LATIN9_DIFF.iter().find(|(x, _)| *x == b).map(|(_, c)| *c).unwrap_or(b as char),
            Charset::Windows1252 if b < 0xA0 => CP1252_HIGH[(b - 0x80) as usize],
            Charset::Windows1252 => b as char,
            Charset::Cp437 => CP437_HIGH[(b - 0x80) as usize],
        }
    }

    /// Data från servern → UTF-8 (UTF-8 lämnas orört).
    pub fn decode(self, data: &[u8]) -> Vec<u8> {
        if self.is_utf8() || data.is_ascii() {
            return data.to_vec();
        }
        data.iter().map(|b| self.decode_byte(*b)).collect::<String>().into_bytes()
    }

    /// Text från tangentbordet (UTF-8) → bytes till servern. Tecken som saknas blir `?`.
    pub fn encode(self, data: &[u8]) -> Vec<u8> {
        if self.is_utf8() || data.is_ascii() {
            return data.to_vec();
        }
        let text = String::from_utf8_lossy(data);
        text.chars()
            .map(|c| {
                if (c as u32) < 0x80 {
                    return c as u8;
                }
                (0x80u8..=0xFF).find(|b| self.decode_byte(*b) == c).unwrap_or(b'?')
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(Charset::from_name("UTF-8"), Some(Charset::Utf8));
        assert_eq!(Charset::from_name("ISO-8859-1"), Some(Charset::Latin1));
        assert_eq!(Charset::from_name("iso-8859-15"), Some(Charset::Latin9));
        assert_eq!(Charset::from_name("Windows-1252"), Some(Charset::Windows1252));
        assert_eq!(Charset::from_name("CP437"), Some(Charset::Cp437));
        assert_eq!(Charset::from_name("EBCDIC"), None);
    }

    #[test]
    fn round_trips() {
        assert_eq!(Charset::Latin1.decode(b"r\xE4ksm\xF6rg\xE5s"), "räksmörgås".as_bytes());
        assert_eq!(Charset::Latin1.encode("räksmörgås".as_bytes()), b"r\xE4ksm\xF6rg\xE5s");
        assert_eq!(Charset::Windows1252.decode(b"\x80 \x93x\x94"), "€ “x”".as_bytes());
        assert_eq!(Charset::Latin9.decode(b"\xA4"), "€".as_bytes());
        assert_eq!(Charset::Cp437.decode(b"\xC9\xCD\xBB \x84"), "╔═╗ ä".as_bytes());
        assert_eq!(Charset::Cp437.encode("╔═╗ ä".as_bytes()), b"\xC9\xCD\xBB \x84");
        assert_eq!(Charset::Latin1.encode("€".as_bytes()), b"?", "saknas i Latin-1");
        assert_eq!(Charset::Utf8.decode(b"\xE4"), b"\xE4", "UTF-8 lämnas orört");
    }
}
