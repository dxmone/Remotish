//! Strömmande avkodare för ZMODEM-headers och datasubpaket.
//!
//! Avkodaren matas en byte i taget och returnerar [`Token`] när en hel header
//! eller ett helt subpaket har tagits emot. Den vet inte själv när ett
//! subpaket följer – det avgör protokollnivån genom att anropa
//! [`Decoder::expect_subpacket`] direkt efter en header som har data.

use super::crc::{Crc16, Crc32, crc16};
use super::frame::{
    CAN, FrameType, Header, HeaderEncoding, XOFF, XON, ZBIN, ZBIN32, ZCRCE, ZCRCG, ZCRCQ, ZCRCW,
    ZDLE, ZHEX, ZPAD, unescape_byte,
};

/// Största tillåtna subpaketlängd innan vi betraktar strömmen som skräp.
pub const MAX_SUBPACKET: usize = 16 * 1024;

/// Resultat från avkodaren.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// En header med korrekt CRC.
    Header(Header, HeaderEncoding),
    /// En header med fel CRC eller ogiltigt innehåll.
    HeaderError,
    /// Ett subpaket med korrekt CRC. `end` är ZCRCE/ZCRCG/ZCRCQ/ZCRCW.
    Subpacket { data: Vec<u8>, end: u8 },
    /// Ett subpaket med fel CRC, ogiltig escape eller för stor längd.
    SubpacketError,
    /// Motparten skickade avbrottssekvensen (minst fem CAN i rad).
    Cancelled,
}

#[derive(Debug)]
enum State {
    Idle,
    Pad,
    PadZdle,
    Hex {
        buf: [u8; 14],
        n: usize,
    },
    HexTrailer {
        left: u8,
    },
    Bin {
        encoding: HeaderEncoding,
        buf: [u8; 9],
        n: usize,
        need: usize,
        escaped: bool,
    },
    Subpacket {
        crc32: bool,
        data: Vec<u8>,
        escaped: bool,
        end: Option<u8>,
        crc: [u8; 4],
        crc_n: usize,
    },
}

/// Strömmande ZMODEM-avkodare.
#[derive(Debug)]
pub struct Decoder {
    state: State,
    can_run: u8,
    last_crc32: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

fn is_flow_control(b: u8) -> bool {
    matches!(b, XON | XOFF | 0x91 | 0x93)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            can_run: 0,
            last_crc32: false,
        }
    }

    /// Anger att nästa bytes är ett datasubpaket (efter t.ex. ZFILE/ZDATA).
    pub fn expect_subpacket(&mut self, crc32: bool) {
        self.last_crc32 = crc32;
        self.state = State::Subpacket {
            crc32,
            data: Vec::with_capacity(1024),
            escaped: false,
            end: None,
            crc: [0; 4],
            crc_n: 0,
        };
    }

    /// Förväntar ytterligare ett subpaket med samma CRC-typ som förra.
    pub fn expect_subpacket_same(&mut self) {
        self.expect_subpacket(self.last_crc32);
    }

    /// Återgår till att leta efter nästa header.
    pub fn reset(&mut self) {
        self.state = State::Idle;
    }

    /// Sant om avkodaren just nu läser ett subpaket.
    pub fn in_subpacket(&self) -> bool {
        matches!(self.state, State::Subpacket { .. })
    }

    /// Matar in en byte. Returnerar en token när något komplett har tagits emot.
    pub fn push(&mut self, b: u8) -> Option<Token> {
        if b == CAN {
            self.can_run += 1;
            if self.can_run >= 5 {
                self.can_run = 0;
                self.state = State::Idle;
                return Some(Token::Cancelled);
            }
        } else {
            self.can_run = 0;
        }

        match &mut self.state {
            State::Idle => {
                if b == ZPAD {
                    self.state = State::Pad;
                }
                None
            }
            State::Pad => {
                match b {
                    ZPAD => {}
                    ZDLE => self.state = State::PadZdle,
                    _ => self.state = State::Idle,
                }
                None
            }
            State::PadZdle => {
                self.state = match b {
                    ZHEX => State::Hex { buf: [0; 14], n: 0 },
                    ZBIN => State::Bin {
                        encoding: HeaderEncoding::Bin16,
                        buf: [0; 9],
                        n: 0,
                        need: 7,
                        escaped: false,
                    },
                    ZBIN32 => State::Bin {
                        encoding: HeaderEncoding::Bin32,
                        buf: [0; 9],
                        n: 0,
                        need: 9,
                        escaped: false,
                    },
                    ZPAD => State::Pad,
                    _ => State::Idle,
                };
                None
            }
            State::Hex { buf, n } => {
                if hex_val(b).is_none() {
                    self.state = State::Idle;
                    return Some(Token::HeaderError);
                }
                buf[*n] = b;
                *n += 1;
                if *n < 14 {
                    return None;
                }
                let mut raw = [0u8; 7];
                for (i, r) in raw.iter_mut().enumerate() {
                    let hi = hex_val(buf[2 * i]).unwrap_or(0);
                    let lo = hex_val(buf[2 * i + 1]).unwrap_or(0);
                    *r = (hi << 4) | lo;
                }
                self.state = State::HexTrailer { left: 3 };
                let crc = u16::from_be_bytes([raw[5], raw[6]]);
                Some(make_header(
                    &raw[..5],
                    crc16(&raw[..5]) == crc,
                    HeaderEncoding::Hex,
                ))
            }
            State::HexTrailer { left } => {
                // Hoppa över CR, LF (ev. med bit 7) och XON efter en hex-header.
                if matches!(b, b'\r' | 0x8D | b'\n' | 0x8A | XON) && *left > 0 {
                    *left -= 1;
                    if *left == 0 {
                        self.state = State::Idle;
                    }
                    None
                } else {
                    self.state = State::Idle;
                    self.push_again(b)
                }
            }
            State::Bin {
                encoding,
                buf,
                n,
                need,
                escaped,
            } => {
                let byte = if *escaped {
                    if b == CAN {
                        // ZDLE följt av CAN: möjlig avbrottssekvens, vänta vidare.
                        return None;
                    }
                    *escaped = false;
                    match unescape_byte(b) {
                        Some(v) => v,
                        None => {
                            self.state = State::Idle;
                            return Some(Token::HeaderError);
                        }
                    }
                } else if b == ZDLE {
                    *escaped = true;
                    return None;
                } else if is_flow_control(b) {
                    return None;
                } else {
                    b
                };
                buf[*n] = byte;
                *n += 1;
                if *n < *need {
                    return None;
                }
                let encoding = *encoding;
                let raw = *buf;
                self.state = State::Idle;
                let ok = match encoding {
                    HeaderEncoding::Bin32 => {
                        let mut c = Crc32::new();
                        c.update(&raw[..5]);
                        c.finish() == u32::from_le_bytes([raw[5], raw[6], raw[7], raw[8]])
                    }
                    _ => crc16(&raw[..5]) == u16::from_be_bytes([raw[5], raw[6]]),
                };
                Some(make_header(&raw[..5], ok, encoding))
            }
            State::Subpacket {
                crc32,
                data,
                escaped,
                end,
                crc,
                crc_n,
            } => {
                let byte = if *escaped {
                    if b == CAN {
                        // ZDLE följt av CAN: möjlig avbrottssekvens, vänta vidare.
                        return None;
                    }
                    *escaped = false;
                    if end.is_none() && matches!(b, ZCRCE | ZCRCG | ZCRCQ | ZCRCW) {
                        *end = Some(b);
                        return None;
                    }
                    match unescape_byte(b) {
                        Some(v) => v,
                        None => {
                            self.state = State::Idle;
                            return Some(Token::SubpacketError);
                        }
                    }
                } else if b == ZDLE {
                    *escaped = true;
                    return None;
                } else if is_flow_control(b) {
                    return None;
                } else {
                    b
                };
                match *end {
                    None => {
                        if data.len() >= MAX_SUBPACKET {
                            self.state = State::Idle;
                            return Some(Token::SubpacketError);
                        }
                        data.push(byte);
                        None
                    }
                    Some(fe) => {
                        crc[*crc_n] = byte;
                        *crc_n += 1;
                        let need = if *crc32 { 4 } else { 2 };
                        if *crc_n < need {
                            return None;
                        }
                        let ok = if *crc32 {
                            let mut c = Crc32::new();
                            c.update(data);
                            c.update(&[fe]);
                            c.finish() == u32::from_le_bytes(*crc)
                        } else {
                            let mut c = Crc16::new();
                            c.update(data);
                            c.update(&[fe]);
                            c.finish() == u16::from_be_bytes([crc[0], crc[1]])
                        };
                        let data = std::mem::take(data);
                        self.state = State::Idle;
                        Some(if ok {
                            Token::Subpacket { data, end: fe }
                        } else {
                            Token::SubpacketError
                        })
                    }
                }
            }
        }
    }

    /// Behandlar en byte igen i viloläget (utan att räkna CAN dubbelt).
    fn push_again(&mut self, b: u8) -> Option<Token> {
        if b == ZPAD {
            self.state = State::Pad;
        }
        None
    }
}

fn make_header(raw: &[u8], crc_ok: bool, encoding: HeaderEncoding) -> Token {
    if !crc_ok {
        return Token::HeaderError;
    }
    match FrameType::from_u8(raw[0]) {
        Some(ft) => Token::Header(Header::new(ft, [raw[1], raw[2], raw[3], raw[4]]), encoding),
        None => Token::HeaderError,
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame::{CANFC32, encode_subpacket};
    use super::*;

    fn decode_all(dec: &mut Decoder, bytes: &[u8]) -> Vec<Token> {
        bytes.iter().filter_map(|&b| dec.push(b)).collect()
    }

    #[test]
    fn header_roundtrip_all_encodings() {
        for enc in [
            HeaderEncoding::Hex,
            HeaderEncoding::Bin16,
            HeaderEncoding::Bin32,
        ] {
            for ctl in [false, true] {
                let h = Header::with_position(FrameType::ZDATA, 0x1813_1100);
                let mut bytes = b"garbage\r\n".to_vec();
                bytes.extend(h.encode(enc, ctl));
                let mut dec = Decoder::new();
                let toks = decode_all(&mut dec, &bytes);
                assert_eq!(toks, vec![Token::Header(h, enc)], "{enc:?} ctl={ctl}");
            }
        }
    }

    #[test]
    fn corrupted_header_reports_error() {
        let mut bytes = Header::with_flags(FrameType::ZRINIT, CANFC32, 0, 0, 0)
            .encode(HeaderEncoding::Hex, false);
        bytes[6] = b'f';
        let mut dec = Decoder::new();
        assert_eq!(decode_all(&mut dec, &bytes), vec![Token::HeaderError]);
    }

    #[test]
    fn subpacket_roundtrip() {
        let data: Vec<u8> = (0..2000u32).map(|i| (i * 31 % 256) as u8).collect();
        for crc32 in [false, true] {
            for end in [ZCRCE, ZCRCG, ZCRCQ, ZCRCW] {
                let mut bytes = Vec::new();
                encode_subpacket(&data, end, crc32, false, &mut bytes);
                let mut dec = Decoder::new();
                dec.expect_subpacket(crc32);
                let toks = decode_all(&mut dec, &bytes);
                assert_eq!(
                    toks,
                    vec![Token::Subpacket {
                        data: data.clone(),
                        end
                    }]
                );
            }
        }
    }

    #[test]
    fn corrupted_subpacket_reports_error() {
        let mut bytes = Vec::new();
        encode_subpacket(b"hello world", ZCRCW, true, false, &mut bytes);
        bytes[2] ^= 0x01;
        let mut dec = Decoder::new();
        dec.expect_subpacket(true);
        assert_eq!(decode_all(&mut dec, &bytes), vec![Token::SubpacketError]);
    }

    #[test]
    fn cancel_sequence_detected() {
        let mut dec = Decoder::new();
        dec.expect_subpacket(true);
        let toks = decode_all(&mut dec, &super::super::frame::CANCEL_SEQUENCE);
        assert_eq!(toks, vec![Token::Cancelled]);
    }
}
