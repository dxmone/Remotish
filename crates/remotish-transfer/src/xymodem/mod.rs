//! XMODEM, XMODEM-1K och YMODEM (sändning och mottagning) som
//! transportoberoende tillståndsmaskiner, med samma form som [`crate::zmodem`].
//!
//! Appen:
//! 1. anropar `start` (mottagaren skickar då `C`/NAK; sändaren gör inget),
//! 2. matar in mottagna bytes med `feed`,
//! 3. hämtar bytes att skicka med `poll_transmit` och skriver dem till sessionen,
//! 4. hämtar händelser med `poll_event`,
//! 5. anropar `on_timeout` om motparten varit tyst för länge (3–10 s).
//!
//! XMODEM saknar filnamn och storlek: mottagaren får namnet av appen och tar
//! bort avslutande SUB-utfyllnad (0x1A). YMODEM skickar namn, storlek och
//! ändringstid i block 0, så där kapas datat till rätt storlek i stället.

mod receiver;
mod sender;

pub use crate::zmodem::{
    DirectorySink, FileInfo, MemorySink, OutgoingFile, ReceiveSink, ZmodemEvent as TransferEvent,
};
pub use receiver::{ReceiverConfig, XymodemReceiver};
pub use sender::{SenderConfig, XymodemSender};

use crate::zmodem::crc::crc16;

/// Start på 128-bytesblock.
pub const SOH: u8 = 0x01;
/// Start på 1024-bytesblock.
pub const STX: u8 = 0x02;
/// Slut på fil.
pub const EOT: u8 = 0x04;
pub const ACK: u8 = 0x06;
pub const NAK: u8 = 0x15;
/// Avbrott (två i rad avbryter sessionen).
pub const CAN: u8 = 0x18;
/// Utfyllnad i sista blocket (CP/M EOF).
pub const SUB: u8 = 0x1A;
/// Mottagarens begäran om CRC-16-läge.
pub const CRC_REQUEST: u8 = b'C';

/// Avbrottssekvens: CAN ×8 följt av backsteg som städar en eventuell terminal.
pub const CANCEL_SEQUENCE: [u8; 16] = [
    CAN, CAN, CAN, CAN, CAN, CAN, CAN, CAN, 8, 8, 8, 8, 8, 8, 8, 8,
];

/// Vilket protokoll som används.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Protocol {
    /// Klassisk XMODEM med 128-bytesblock (checksumma eller CRC-16).
    #[default]
    Xmodem,
    /// XMODEM-1K: 1024-bytesblock (sista blocket kan vara 128).
    Xmodem1k,
    /// YMODEM batch: block 0 med namn/storlek, 1K-block, CRC-16.
    Ymodem,
}

impl Protocol {
    /// Sant för YMODEM (batch med block 0).
    pub fn is_batch(self) -> bool {
        self == Protocol::Ymodem
    }

    /// Största blockstorlek sändaren använder.
    pub fn block_size(self) -> usize {
        match self {
            Protocol::Xmodem => 128,
            Protocol::Xmodem1k | Protocol::Ymodem => 1024,
        }
    }
}

/// Bygger ett block: `SOH|STX nr ~nr data[128|1024] kontroll`. `data` fylls
/// ut med `pad` om det är kortare än blockstorleken.
pub(crate) fn encode_block(block_no: u8, data: &[u8], size: usize, pad: u8, crc: bool) -> Vec<u8> {
    debug_assert!(data.len() <= size);
    let mut out = Vec::with_capacity(size + 5);
    out.push(if size == 1024 { STX } else { SOH });
    out.push(block_no);
    out.push(!block_no);
    let start = out.len();
    out.extend_from_slice(data);
    out.resize(start + size, pad);
    let payload = &out[start..];
    if crc {
        let c = crc16(payload);
        out.extend_from_slice(&c.to_be_bytes());
    } else {
        let sum = payload.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        out.push(sum);
    }
    out
}

/// Kontrollerar ett blocks kontrollsumma. `trailer` är 1 (checksumma) eller
/// 2 (CRC-16) bytes.
pub(crate) fn verify_block(payload: &[u8], trailer: &[u8]) -> bool {
    match trailer.len() {
        2 => crc16(payload).to_be_bytes() == [trailer[0], trailer[1]],
        1 => payload.iter().fold(0u8, |a, &b| a.wrapping_add(b)) == trailer[0],
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_roundtrip() {
        let b = encode_block(1, b"hej", 128, SUB, true);
        assert_eq!(b.len(), 3 + 128 + 2);
        assert_eq!(&b[..3], &[SOH, 1, 0xFE]);
        assert_eq!(b[3 + 3], SUB);
        assert!(verify_block(&b[3..131], &b[131..]));
        let c = encode_block(7, &[0xFF; 1024], 1024, SUB, false);
        assert_eq!(c[0], STX);
        assert_eq!(c.len(), 3 + 1024 + 1);
        assert!(verify_block(&c[3..1027], &c[1027..]));
        let mut bad = c.clone();
        bad[100] ^= 1;
        assert!(!verify_block(&bad[3..1027], &bad[1027..]));
    }
}
