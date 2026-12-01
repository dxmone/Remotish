//! Upptäckt av ZMODEM-start i en terminalström.
//!
//! * `**\x18B00…` är ZRQINIT: fjärrsidan kör `sz` och vill skicka – vi ska
//!   starta en [`super::ZmodemReceiver`].
//! * `**\x18B01…` är ZRINIT: fjärrsidan kör `rz` och väntar på filer – vi ska
//!   starta en [`super::ZmodemSender`] (oftast efter att användaren valt filer).

/// Vilken roll den lokala sidan ska ta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Fjärrsidan skickar (ZRQINIT från `sz`): starta en mottagare.
    Receive,
    /// Fjärrsidan tar emot (ZRINIT från `rz`): starta en sändare.
    Send,
}

const PREFIX: &[u8] = b"**\x18B0";
const PATTERN_LEN: usize = PREFIX.len() + 1;

/// Letar efter början på en ZMODEM-session i `bytes`. Returnerar positionen
/// för första `*` i headern och riktningen.
pub fn find_zmodem_start(bytes: &[u8]) -> Option<(usize, Direction)> {
    if bytes.len() < PATTERN_LEN {
        return None;
    }
    bytes.windows(PATTERN_LEN).enumerate().find_map(|(i, w)| {
        if &w[..PREFIX.len()] != PREFIX {
            return None;
        }
        match w[PREFIX.len()] {
            b'0' => Some((i, Direction::Receive)),
            b'1' => Some((i, Direction::Send)),
            _ => None,
        }
    })
}

/// Returnerar riktningen om `bytes` innehåller en ZRQINIT (`**\x18B00`) eller
/// ZRINIT (`**\x18B01`).
pub fn detect_zmodem_start(bytes: &[u8]) -> Option<Direction> {
    find_zmodem_start(bytes).map(|(_, d)| d)
}

/// Resultat från [`ZmodemDetector::scan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub direction: Direction,
    /// Bytes från tidigare block som hör till headern. Mata in dessa i
    /// tillståndsmaskinen före `chunk[offset..]`.
    pub replay: Vec<u8>,
    /// Index i aktuellt block där ZMODEM-data börjar. `chunk[..offset]` är
    /// vanlig terminaltext.
    pub offset: usize,
}

/// Tillståndsbärande detektor som även hittar headers som delats mellan block.
#[derive(Debug, Default, Clone)]
pub struct ZmodemDetector {
    tail: Vec<u8>,
}

impl ZmodemDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Skannar nästa block från sessionen.
    pub fn scan(&mut self, chunk: &[u8]) -> Option<Detection> {
        let mut joined = Vec::with_capacity(self.tail.len() + chunk.len());
        joined.extend_from_slice(&self.tail);
        joined.extend_from_slice(chunk);
        let found = find_zmodem_start(&joined);
        let keep = (PATTERN_LEN - 1).min(joined.len());
        self.tail = joined[joined.len() - keep..].to_vec();
        let (pos, direction) = found?;
        self.tail.clear();
        let tail_len = joined.len() - chunk.len();
        if pos >= tail_len {
            Some(Detection {
                direction,
                replay: Vec::new(),
                offset: pos - tail_len,
            })
        } else {
            Some(Detection {
                direction,
                replay: joined[pos..tail_len].to_vec(),
                offset: 0,
            })
        }
    }

    /// Glömmer sparad historik (t.ex. efter avslutad överföring).
    pub fn reset(&mut self) {
        self.tail.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_zrqinit_from_sz() {
        let s = b"rz\r**\x18B00000000000000\r\x8a\x11";
        assert_eq!(detect_zmodem_start(s), Some(Direction::Receive));
        assert_eq!(find_zmodem_start(s), Some((3, Direction::Receive)));
    }

    #[test]
    fn detects_zrinit_from_rz() {
        let s = b"rz waiting to receive.**\x18B0100000023be50\r\x8a\x11";
        assert_eq!(detect_zmodem_start(s), Some(Direction::Send));
    }

    #[test]
    fn ignores_plain_text() {
        assert_eq!(detect_zmodem_start(b"**B00 hello ** \x18B02"), None);
        assert_eq!(detect_zmodem_start(b""), None);
    }

    #[test]
    fn detector_handles_split_header() {
        let mut d = ZmodemDetector::new();
        assert_eq!(d.scan(b"hello *"), None);
        assert_eq!(d.scan(b"*\x18"), None);
        let det = d.scan(b"B00000000000000\r").expect("ska hittas");
        assert_eq!(det.direction, Direction::Receive);
        assert_eq!(det.replay, b"**\x18".to_vec());
        assert_eq!(det.offset, 0);
    }

    #[test]
    fn detector_offset_in_chunk() {
        let mut d = ZmodemDetector::new();
        let det = d.scan(b"abc**\x18B01").expect("ska hittas");
        assert_eq!(det.offset, 3);
        assert!(det.replay.is_empty());
        assert_eq!(det.direction, Direction::Send);
    }
}
