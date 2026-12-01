//! ZMODEM-ramar: konstanter, headers (hex/binär CRC-16/binär CRC-32),
//! ZDLE-escaping och datasubpaket.

use super::crc::{Crc16, Crc32, crc16};

/// Utfyllnadstecken som inleder varje header.
pub const ZPAD: u8 = b'*';
/// ZMODEM:s escape-tecken (samma som CAN, Ctrl-X).
pub const ZDLE: u8 = 0x18;
/// Escapad form av ZDLE själv.
pub const ZDLEE: u8 = ZDLE ^ 0x40;
/// Binär header med CRC-16.
pub const ZBIN: u8 = b'A';
/// Hex-header.
pub const ZHEX: u8 = b'B';
/// Binär header med CRC-32.
pub const ZBIN32: u8 = b'C';

/// Subpaket-slut: ramen slutar, header följer.
pub const ZCRCE: u8 = b'h';
/// Subpaket-slut: fler subpaket följer, inget svar förväntas.
pub const ZCRCG: u8 = b'i';
/// Subpaket-slut: fler subpaket följer, ZACK förväntas.
pub const ZCRCQ: u8 = b'j';
/// Subpaket-slut: ramen slutar, ZACK förväntas innan sändaren fortsätter.
pub const ZCRCW: u8 = b'k';
/// Escape för 0x7F.
pub const ZRUB0: u8 = b'l';
/// Escape för 0xFF.
pub const ZRUB1: u8 = b'm';

pub const XON: u8 = 0x11;
pub const XOFF: u8 = 0x13;
pub const CAN: u8 = 0x18;

/// ZRINIT-flaggor (ZF0).
pub const CANFDX: u8 = 0x01;
pub const CANOVIO: u8 = 0x02;
pub const CANBRK: u8 = 0x04;
pub const CANFC32: u8 = 0x20;
pub const ESCCTL: u8 = 0x40;
pub const ESC8: u8 = 0x80;

/// ZFILE ZF0: binär överföring.
pub const ZCBIN: u8 = 1;
/// ZFILE ZF1: skriv över befintlig fil.
pub const ZMCLOB: u8 = 4;

/// Avbrottssekvens (8×CAN följt av 10×backsteg), samma som lrzsz `canit`.
pub const CANCEL_SEQUENCE: [u8; 18] = [
    CAN, CAN, CAN, CAN, CAN, CAN, CAN, CAN, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
];

/// Indexen för header-dataflaggor. ZF0 ligger i byte 3 (motsvarar ZP3).
pub const ZF0: usize = 3;
pub const ZF1: usize = 2;

/// ZMODEM-ramtyper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    ZRQINIT = 0,
    ZRINIT = 1,
    ZSINIT = 2,
    ZACK = 3,
    ZFILE = 4,
    ZSKIP = 5,
    ZNAK = 6,
    ZABORT = 7,
    ZFIN = 8,
    ZRPOS = 9,
    ZDATA = 10,
    ZEOF = 11,
    ZFERR = 12,
    ZCRC = 13,
    ZCHALLENGE = 14,
    ZCOMPL = 15,
    ZCAN = 16,
    ZFREECNT = 17,
    ZCOMMAND = 18,
    ZSTDERR = 19,
}

impl FrameType {
    pub fn from_u8(v: u8) -> Option<Self> {
        use FrameType::*;
        Some(match v {
            0 => ZRQINIT,
            1 => ZRINIT,
            2 => ZSINIT,
            3 => ZACK,
            4 => ZFILE,
            5 => ZSKIP,
            6 => ZNAK,
            7 => ZABORT,
            8 => ZFIN,
            9 => ZRPOS,
            10 => ZDATA,
            11 => ZEOF,
            12 => ZFERR,
            13 => ZCRC,
            14 => ZCHALLENGE,
            15 => ZCOMPL,
            16 => ZCAN,
            17 => ZFREECNT,
            18 => ZCOMMAND,
            19 => ZSTDERR,
            _ => return None,
        })
    }
}

/// Hur en header kodas på linjen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderEncoding {
    /// `**ZDLE B` + hexsiffror, CRC-16.
    Hex,
    /// `*ZDLE A`, binär, CRC-16.
    Bin16,
    /// `*ZDLE C`, binär, CRC-32.
    Bin32,
}

/// En avkodad eller utgående ZMODEM-header: ramtyp plus fyra databytes
/// (antingen en position, little-endian, eller flaggorna ZF3..ZF0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub frame_type: FrameType,
    pub data: [u8; 4],
}

impl Header {
    pub fn new(frame_type: FrameType, data: [u8; 4]) -> Self {
        Self { frame_type, data }
    }

    /// Header med en position (ZP0..ZP3, little-endian).
    pub fn with_position(frame_type: FrameType, pos: u32) -> Self {
        Self {
            frame_type,
            data: pos.to_le_bytes(),
        }
    }

    /// Header med flaggor ZF0..ZF3.
    pub fn with_flags(frame_type: FrameType, zf0: u8, zf1: u8, zf2: u8, zf3: u8) -> Self {
        Self {
            frame_type,
            data: [zf3, zf2, zf1, zf0],
        }
    }

    pub fn position(&self) -> u32 {
        u32::from_le_bytes(self.data)
    }

    pub fn zf0(&self) -> u8 {
        self.data[ZF0]
    }

    pub fn zf1(&self) -> u8 {
        self.data[ZF1]
    }

    /// Kodar headern till bytes redo att skickas.
    pub fn encode(&self, encoding: HeaderEncoding, escape_ctl: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        self.encode_into(encoding, escape_ctl, &mut out);
        out
    }

    pub fn encode_into(&self, encoding: HeaderEncoding, escape_ctl: bool, out: &mut Vec<u8>) {
        let mut raw = [0u8; 5];
        raw[0] = self.frame_type as u8;
        raw[1..].copy_from_slice(&self.data);
        match encoding {
            HeaderEncoding::Hex => {
                out.extend_from_slice(&[ZPAD, ZPAD, ZDLE, ZHEX]);
                for b in raw {
                    push_hex(out, b);
                }
                let crc = crc16(&raw);
                push_hex(out, (crc >> 8) as u8);
                push_hex(out, crc as u8);
                out.push(b'\r');
                out.push(b'\n' | 0x80);
                // Som lrzsz: XON efter alla hex-headers utom ZACK och ZFIN.
                if self.frame_type != FrameType::ZACK && self.frame_type != FrameType::ZFIN {
                    out.push(XON);
                }
            }
            HeaderEncoding::Bin16 => {
                out.extend_from_slice(&[ZPAD, ZDLE, ZBIN]);
                escape_into(&raw, escape_ctl, out);
                let crc = crc16(&raw);
                escape_into(&crc.to_be_bytes(), escape_ctl, out);
            }
            HeaderEncoding::Bin32 => {
                out.extend_from_slice(&[ZPAD, ZDLE, ZBIN32]);
                escape_into(&raw, escape_ctl, out);
                let mut c = Crc32::new();
                c.update(&raw);
                escape_into(&c.finish().to_le_bytes(), escape_ctl, out);
            }
        }
    }
}

fn push_hex(out: &mut Vec<u8>, b: u8) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    out.push(DIGITS[(b >> 4) as usize]);
    out.push(DIGITS[(b & 0x0F) as usize]);
}

/// Avgör om en byte måste ZDLE-escapas.
///
/// Vi escapar alltid ZDLE, DLE, XON, XOFF (även med högsta biten satt) och CR
/// (skyddar mot Telnet/terminaler som översätter CR). Med `escape_ctl` escapas
/// dessutom alla styrtecken (0x00-0x1F och 0x80-0x9F).
#[inline]
pub fn needs_escape(b: u8, escape_ctl: bool) -> bool {
    match b {
        ZDLE | 0x10 | 0x90 | XON | 0x91 | XOFF | 0x93 | 0x0D | 0x8D => true,
        _ => escape_ctl && (b & 0x60) == 0,
    }
}

/// ZDLE-escapar `data` och lägger till resultatet i `out`.
pub fn escape_into(data: &[u8], escape_ctl: bool, out: &mut Vec<u8>) {
    for &b in data {
        if needs_escape(b, escape_ctl) {
            out.push(ZDLE);
            out.push(b ^ 0x40);
        } else {
            out.push(b);
        }
    }
}

/// ZDLE-escapar `data` och returnerar en ny buffert.
pub fn escape(data: &[u8], escape_ctl: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 8 + 4);
    escape_into(data, escape_ctl, &mut out);
    out
}

/// Tolkar tecknet efter en ZDLE. Returnerar den avkodade byten, eller `None`
/// om sekvensen är ogiltig (eller är ett subpaket-slut).
#[inline]
pub fn unescape_byte(c: u8) -> Option<u8> {
    match c {
        ZRUB0 => Some(0x7F),
        ZRUB1 => Some(0xFF),
        _ if (c & 0x60) == 0x40 => Some(c ^ 0x40),
        _ => None,
    }
}

/// Avkodar en komplett escapad buffert (utan subpaket-slut). Används främst i
/// tester; strömmande avkodning görs av [`super::decoder::Decoder`].
pub fn unescape(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let mut it = data.iter();
    while let Some(&b) = it.next() {
        if b == ZDLE {
            let &n = it.next()?;
            out.push(unescape_byte(n)?);
        } else {
            out.push(b);
        }
    }
    Some(out)
}

/// Kodar ett datasubpaket: escapad data, ZDLE + `frame_end`, och CRC
/// (CRC-16 big-endian eller CRC-32 little-endian), även den escapad.
pub fn encode_subpacket(
    data: &[u8],
    frame_end: u8,
    use_crc32: bool,
    escape_ctl: bool,
    out: &mut Vec<u8>,
) {
    escape_into(data, escape_ctl, out);
    out.push(ZDLE);
    out.push(frame_end);
    if use_crc32 {
        let mut c = Crc32::new();
        c.update(data);
        c.update(&[frame_end]);
        escape_into(&c.finish().to_le_bytes(), escape_ctl, out);
    } else {
        let mut c = Crc16::new();
        c.update(data);
        c.update(&[frame_end]);
        escape_into(&c.finish().to_be_bytes(), escape_ctl, out);
    }
    if frame_end == ZCRCW {
        out.push(XON);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_zrinit_matches_lrzsz_bytes() {
        let h = Header::with_flags(FrameType::ZRINIT, CANFDX | CANOVIO | CANFC32, 0, 0, 0);
        let enc = h.encode(HeaderEncoding::Hex, false);
        assert_eq!(enc, b"**\x18B0100000023be50\r\x8a\x11".to_vec());
    }

    #[test]
    fn hex_zrqinit_bytes() {
        let h = Header::with_position(FrameType::ZRQINIT, 0);
        let enc = h.encode(HeaderEncoding::Hex, false);
        assert_eq!(enc, b"**\x18B00000000000000\r\x8a\x11".to_vec());
    }

    #[test]
    fn hex_zfin_has_no_xon() {
        let enc = Header::with_position(FrameType::ZFIN, 0).encode(HeaderEncoding::Hex, false);
        assert_eq!(enc.last(), Some(&0x8a));
    }

    #[test]
    fn escape_roundtrip_all_bytes() {
        let data: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        for ctl in [false, true] {
            let esc = escape(&data, ctl);
            // Inga oescapade känsliga tecken får finnas kvar.
            let mut i = 0;
            while i < esc.len() {
                if esc[i] == ZDLE {
                    i += 2;
                    continue;
                }
                assert!(
                    !needs_escape(esc[i], ctl),
                    "byte {:#x} borde escapas",
                    esc[i]
                );
                i += 1;
            }
            assert_eq!(unescape(&esc).as_deref(), Some(&data[..]));
        }
    }

    #[test]
    fn rub_escapes() {
        assert_eq!(
            unescape(&[ZDLE, ZRUB0, ZDLE, ZRUB1]),
            Some(vec![0x7F, 0xFF])
        );
        assert_eq!(unescape(&[ZDLE, ZDLEE]), Some(vec![ZDLE]));
        assert_eq!(unescape(&[ZDLE]), None);
    }

    #[test]
    fn position_and_flags_layout() {
        let h = Header::with_position(FrameType::ZRPOS, 0x0102_0304);
        assert_eq!(h.data, [4, 3, 2, 1]);
        assert_eq!(h.position(), 0x0102_0304);
        let f = Header::with_flags(FrameType::ZFILE, ZCBIN, ZMCLOB, 0, 0);
        assert_eq!(f.zf0(), ZCBIN);
        assert_eq!(f.zf1(), ZMCLOB);
    }
}
