//! Kermit (sändning och mottagning) som transportoberoende tillståndsmaskiner,
//! med samma form som [`crate::zmodem`].
//!
//! Stödet är "grundläggande Kermit": korta paket (≤ 94 tecken), stopp-och-vänta
//! (inga glidande fönster), kontrolltecken-citering med `#`, 8-bitsprefix (`&`)
//! när motparten begär det, upprepningsprefix (`~`), kontrolltyp 1, 2 och 3
//! (CRC-16) samt attributpaket (`A`) med filstorlek.
//!
//! Appen:
//! 1. anropar `start` (sändaren skickar då Send-Init; mottagaren gör inget),
//! 2. matar in mottagna bytes med `feed`,
//! 3. hämtar bytes att skicka med `poll_transmit` och skriver dem till sessionen,
//! 4. hämtar händelser med `poll_event`,
//! 5. anropar `on_timeout` om motparten varit tyst för länge
//!    ([`KermitSender::peer_timeout`] ger motpartens önskemål).

mod receiver;
mod sender;

use std::time::Duration;

pub use crate::zmodem::{
    DirectorySink, FileInfo, MemorySink, OutgoingFile, ReceiveSink, ZmodemEvent as TransferEvent,
};
pub use receiver::KermitReceiver;
pub use sender::KermitSender;

/// Paketstart (MARK).
pub const SOH: u8 = 0x01;
/// Största värdet i LEN-fältet för korta paket.
pub const MAX_SHORT_LEN: u8 = 94;

/// `tochar`: gör ett tal 0–94 till ett skrivbart tecken.
pub(crate) fn tochar(x: u8) -> u8 {
    x.wrapping_add(32)
}

/// `unchar`: omvändningen av [`tochar`].
pub(crate) fn unchar(c: u8) -> u8 {
    c.wrapping_sub(32)
}

/// `ctl`: växlar mellan styrtecken och dess skrivbara motsvarighet.
pub(crate) fn ctl(c: u8) -> u8 {
    c ^ 64
}

/// Inställningar som annonseras i Send-Init (gäller både sändare och mottagare).
#[derive(Debug, Clone)]
pub struct KermitConfig {
    /// Största paket (LEN-värde) vi vill ta emot, högst 94.
    pub max_packet_len: u8,
    /// Timeout i sekunder som vi ber motparten använda.
    pub timeout_secs: u8,
    /// Önskad kontrolltyp: 1 (6-bitars summa), 2 (12-bitars summa) eller 3 (CRC-16).
    pub block_check: u8,
    /// Begär 8-bitsprefix (`&`), för länkar som inte är 8-bitsrena.
    pub eight_bit_prefix: bool,
    /// Erbjud upprepningsprefix (`~`).
    pub repeat_prefix: bool,
    /// Annonsera stöd för attributpaket (`A`, filstorlek).
    pub attributes: bool,
    /// Mottagning: gör om namn med bara versaler till gemener ("ETT.BIN" →
    /// "ett.bin"), som C-Kermit gör med `SET FILE NAMES CONVERTED`.
    pub lowercase_names: bool,
    /// Antal omsändningar/timeouts i rad innan sessionen avbryts.
    pub max_retries: u32,
}

impl Default for KermitConfig {
    fn default() -> Self {
        Self {
            max_packet_len: MAX_SHORT_LEN,
            timeout_secs: 10,
            block_check: 3,
            eight_bit_prefix: false,
            repeat_prefix: true,
            attributes: true,
            lowercase_names: true,
            max_retries: 10,
        }
    }
}

/// Tolkad Send-Init (från motparten eller vår egen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitParams {
    pub maxl: u8,
    pub time: u8,
    pub npad: u8,
    pub padc: u8,
    pub eol: u8,
    pub qctl: u8,
    pub qbin: u8,
    pub chkt: u8,
    pub rept: u8,
    pub attributes: bool,
}

impl InitParams {
    pub fn from_config(cfg: &KermitConfig) -> Self {
        Self {
            maxl: cfg.max_packet_len.clamp(20, MAX_SHORT_LEN),
            time: cfg.timeout_secs.clamp(1, 94),
            npad: 0,
            padc: 0,
            eol: b'\r',
            qctl: b'#',
            qbin: if cfg.eight_bit_prefix { b'&' } else { b'Y' },
            chkt: if (1..=3).contains(&cfg.block_check) {
                b'0' + cfg.block_check
            } else {
                b'1'
            },
            rept: if cfg.repeat_prefix { b'~' } else { b' ' },
            attributes: cfg.attributes,
        }
    }

    /// Tolkar Send-Init-data. Saknade fält får protokollets standardvärden.
    pub fn parse(d: &[u8]) -> Self {
        let get = |i: usize| d.get(i).copied();
        let maxl = get(0).map(unchar).filter(|&m| m >= 10).unwrap_or(80);
        let qctl = get(5).filter(|c| (33..=126).contains(c)).unwrap_or(b'#');
        // CAPAS: bitmask i ett eller flera tecken; bit 8 = attributpaket.
        let attributes = get(9).map(unchar).is_some_and(|c| c & 8 != 0);
        Self {
            maxl: maxl.min(MAX_SHORT_LEN),
            time: get(1).map(unchar).unwrap_or(5),
            npad: get(2).map(unchar).unwrap_or(0).min(94),
            padc: get(3).map(ctl).unwrap_or(0),
            eol: get(4)
                .map(unchar)
                .filter(|&e| e > 0 && e < 32)
                .unwrap_or(b'\r'),
            qctl,
            qbin: get(6).unwrap_or(b'N'),
            chkt: get(7).unwrap_or(b'1'),
            rept: get(8).unwrap_or(b' '),
            attributes,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut v = vec![
            tochar(self.maxl),
            tochar(self.time),
            tochar(self.npad),
            ctl(self.padc),
            tochar(self.eol),
            self.qctl,
            self.qbin,
            self.chkt,
            self.rept,
        ];
        if self.attributes {
            v.push(tochar(8));
        }
        v
    }
}

fn valid_prefix(c: u8) -> bool {
    (33..=62).contains(&c) || (96..=126).contains(&c)
}

/// Det som förhandlats fram mellan två Send-Init.
#[derive(Debug, Clone)]
pub(crate) struct Negotiated {
    /// Största LEN vi får skicka.
    pub send_maxl: u8,
    pub npad: u8,
    pub padc: u8,
    pub eol: u8,
    /// Motpartens citeringstecken (för avkodning).
    pub peer_qctl: u8,
    /// Vårt citeringstecken (för kodning).
    pub my_qctl: u8,
    pub qbin: Option<u8>,
    pub rept: Option<u8>,
    /// Kontrolltyp 1, 2 eller 3.
    pub chkt: u8,
    pub attributes: bool,
    pub peer_time: u8,
}

impl Negotiated {
    pub fn new(mine: &InitParams, peer: &InitParams) -> Self {
        let qbin = match (mine.qbin, peer.qbin) {
            (m, p) if valid_prefix(m) && (p == b'Y' || p == m) => Some(m),
            (b'Y', p) if valid_prefix(p) => Some(p),
            _ => None,
        };
        let rept = (mine.rept == peer.rept && valid_prefix(mine.rept)).then_some(mine.rept);
        let chkt = if mine.chkt == peer.chkt && matches!(mine.chkt, b'1'..=b'3') {
            mine.chkt - b'0'
        } else {
            1
        };
        Self {
            send_maxl: peer.maxl,
            npad: peer.npad,
            padc: peer.padc,
            eol: peer.eol,
            peer_qctl: peer.qctl,
            my_qctl: mine.qctl,
            qbin,
            rept,
            chkt,
            attributes: mine.attributes && peer.attributes,
            peer_time: peer.time,
        }
    }

    /// Standardvärden innan Send-Init utväxlats.
    pub fn initial() -> Self {
        Self {
            send_maxl: 80,
            npad: 0,
            padc: 0,
            eol: b'\r',
            peer_qctl: b'#',
            my_qctl: b'#',
            qbin: None,
            rept: None,
            chkt: 1,
            attributes: false,
            peer_time: 5,
        }
    }

    pub fn peer_timeout(&self) -> Duration {
        Duration::from_secs(u64::from(self.peer_time.max(1)))
    }

    /// Plats för data i ett paket (med marginal på ett tecken).
    pub fn data_capacity(&self) -> usize {
        usize::from(self.send_maxl)
            .saturating_sub(3 + usize::from(self.chkt))
            .max(10)
    }

    /// Kodar ett paket med vår kontrolltyp `chkt`, utfyllnad och EOL.
    pub fn packet(&self, seq: u8, ptype: u8, data: &[u8], chkt: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 8 + usize::from(self.npad));
        out.extend(std::iter::repeat_n(self.padc, usize::from(self.npad)));
        out.extend_from_slice(&encode_packet(seq, ptype, data, chkt));
        out.push(self.eol);
        out
    }

    /// Kodar en byte (upprepad `n` gånger, `n` ≤ 94) och lägger till i `out`.
    fn encode_unit(&self, c: u8, n: usize, out: &mut Vec<u8>) {
        if let Some(r) = self.rept
            && n > 1
        {
            out.push(r);
            out.push(tochar(n as u8));
        }
        let mut a = c;
        if let Some(qb) = self.qbin
            && a & 0x80 != 0
        {
            out.push(qb);
            a &= 0x7F;
        }
        let a7 = a & 0x7F;
        if a7 < 32 || a7 == 127 {
            out.push(self.my_qctl);
            out.push(ctl(a));
        } else if a7 == self.my_qctl || Some(a7) == self.qbin || Some(a7) == self.rept {
            out.push(self.my_qctl);
            out.push(a);
        } else {
            out.push(a);
        }
    }

    /// Kodar så mycket av `input` som ryms i `cap` tecken. Returnerar
    /// (kodad data, antal förbrukade bytes).
    pub fn encode_data(&self, input: &[u8], cap: usize) -> (Vec<u8>, usize) {
        let mut out = Vec::with_capacity(cap);
        let mut used = 0;
        let mut unit = Vec::with_capacity(6);
        while used < input.len() {
            let c = input[used];
            let mut n = 1;
            if self.rept.is_some() {
                while used + n < input.len() && input[used + n] == c && n < 94 {
                    n += 1;
                }
                if n < 3 {
                    n = 1;
                }
            }
            unit.clear();
            self.encode_unit(c, n, &mut unit);
            if out.len() + unit.len() > cap {
                break;
            }
            out.extend_from_slice(&unit);
            used += n;
        }
        (out, used)
    }

    /// Avkodar paketdata (prefix enligt motpartens inställningar).
    pub fn decode_data(&self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        let next = |i: &mut usize| -> Option<u8> {
            let b = data.get(*i).copied();
            *i += 1;
            b
        };
        while let Some(mut b) = next(&mut i) {
            let mut n = 1usize;
            if Some(b) == self.rept {
                let Some(cnt) = next(&mut i) else { break };
                n = usize::from(unchar(cnt));
                let Some(nb) = next(&mut i) else { break };
                b = nb;
            }
            let mut hi = 0u8;
            if Some(b) == self.qbin {
                hi = 0x80;
                let Some(nb) = next(&mut i) else { break };
                b = nb;
            }
            if b == self.peer_qctl {
                let Some(nb) = next(&mut i) else { break };
                b = nb;
                let b7 = b & 0x7F;
                if (0x3F..=0x5F).contains(&b7) {
                    b = ctl(b);
                }
            }
            out.extend(std::iter::repeat_n(b | hi, n));
        }
        out
    }
}

/// Beräknar kontrollfältet (1–3 tecken) över `bytes` (LEN t.o.m. DATA).
pub(crate) fn block_check(bytes: &[u8], chkt: u8) -> Vec<u8> {
    match chkt {
        2 => {
            let s: u32 = bytes.iter().map(|&b| u32::from(b)).sum::<u32>() & 0x0FFF;
            vec![tochar((s >> 6) as u8 & 0x3F), tochar(s as u8 & 0x3F)]
        }
        3 => {
            let c = crc_kermit(bytes);
            vec![
                tochar((c >> 12) as u8 & 0x0F),
                tochar((c >> 6) as u8 & 0x3F),
                tochar(c as u8 & 0x3F),
            ]
        }
        _ => {
            let s: u32 = bytes.iter().map(|&b| u32::from(b)).sum();
            vec![tochar(((s + ((s & 0xC0) >> 6)) & 0x3F) as u8)]
        }
    }
}

/// CRC-16/KERMIT (CCITT, reflekterad, start 0).
pub(crate) fn crc_kermit(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x8408
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Kodar `MARK LEN SEQ TYPE DATA CHECK` (utan utfyllnad och EOL).
pub(crate) fn encode_packet(seq: u8, ptype: u8, data: &[u8], chkt: u8) -> Vec<u8> {
    let chk_len = usize::from(chkt.clamp(1, 3));
    let len = 2 + data.len() + chk_len;
    debug_assert!(len <= usize::from(MAX_SHORT_LEN));
    let mut out = Vec::with_capacity(len + 2);
    out.push(SOH);
    out.push(tochar(len as u8));
    out.push(tochar(seq & 63));
    out.push(ptype);
    out.extend_from_slice(data);
    let chk = block_check(&out[1..], chkt);
    out.extend_from_slice(&chk);
    out
}

/// Ett inläst men ännu inte kontrollerat paket: `LEN SEQ TYPE DATA CHECK`.
#[derive(Debug, Clone)]
pub(crate) struct RawPacket {
    bytes: Vec<u8>,
}

/// Ett kontrollerat paket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Packet {
    pub seq: u8,
    pub ptype: u8,
    pub data: Vec<u8>,
}

impl RawPacket {
    pub fn ptype(&self) -> u8 {
        self.bytes[2]
    }

    /// Kontrollerar med kontrolltyp `chkt`.
    pub fn verify(&self, chkt: u8) -> Option<Packet> {
        let k = usize::from(chkt);
        let len = self.bytes.len();
        if len < 3 + k {
            return None;
        }
        let (body, chk) = self.bytes.split_at(len - k);
        if block_check(body, chkt) != chk {
            return None;
        }
        Some(Packet {
            seq: unchar(self.bytes[1]) & 63,
            ptype: self.bytes[2],
            data: body[3..].to_vec(),
        })
    }
}

/// Resultat från [`PacketReader`].
#[derive(Debug)]
pub(crate) enum ReadResult {
    Packet(RawPacket),
    /// Ogiltigt LEN-fält (t.ex. långa paket som vi inte annonserat).
    Bad,
}

/// Plockar ut paket ur en byteström. Allt mellan paketen ignoreras.
#[derive(Debug, Default)]
pub(crate) struct PacketReader {
    buf: Vec<u8>,
    in_packet: bool,
    want: usize,
}

impl PacketReader {
    pub fn push(&mut self, b: u8) -> Option<ReadResult> {
        if b == SOH {
            // SOH förekommer aldrig inne i ett paket: börja om.
            self.buf.clear();
            self.in_packet = true;
            self.want = 0;
            return None;
        }
        if !self.in_packet {
            return None;
        }
        self.buf.push(b);
        if self.buf.len() == 1 {
            let len = unchar(b);
            // C-Kermit skickar ibland LEN = 95 (DEL) trots MAXL 94; tolerera det.
            if !(3..=MAX_SHORT_LEN + 1).contains(&len) {
                self.in_packet = false;
                return Some(ReadResult::Bad);
            }
            self.want = usize::from(len) + 1;
            return None;
        }
        if self.buf.len() >= self.want {
            self.in_packet = false;
            return Some(ReadResult::Packet(RawPacket {
                bytes: std::mem::take(&mut self.buf),
            }));
        }
        None
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.in_packet = false;
    }
}

/// Tolkar ett attributpaket: returnerar filstorlek om den finns.
pub(crate) fn parse_attributes(data: &[u8]) -> Option<u64> {
    let mut i = 0;
    let mut exact = None;
    let mut kilo = None;
    while i + 1 < data.len() {
        let tag = data[i];
        let len = usize::from(unchar(data[i + 1]));
        let end = (i + 2 + len).min(data.len());
        let val = std::str::from_utf8(&data[i + 2..end]).ok();
        match tag {
            b'1' => exact = val.and_then(|v| v.trim().parse::<u64>().ok()),
            b'!' => kilo = val.and_then(|v| v.trim().parse::<u64>().ok()),
            _ => {}
        }
        i = end;
    }
    exact.or(kilo.map(|k| k * 1024))
}

/// Kodar attributpaketdata: binär typ och exakt storlek.
pub(crate) fn encode_attributes(size: u64) -> Vec<u8> {
    let mut v = vec![b'"', tochar(2), b'B', b'8'];
    let s = size.to_string();
    v.push(b'1');
    v.push(tochar(s.len() as u8));
    v.extend_from_slice(s.as_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neg(rept: bool, qbin: bool) -> Negotiated {
        let cfg = KermitConfig {
            repeat_prefix: rept,
            eight_bit_prefix: qbin,
            ..Default::default()
        };
        let p = InitParams::from_config(&cfg);
        Negotiated::new(&p, &p)
    }

    #[test]
    fn crc_known_value() {
        // CRC-16/KERMIT för "123456789" är 0x2189.
        assert_eq!(crc_kermit(b"123456789"), 0x2189);
    }

    #[test]
    fn type1_check_matches_ckermit() {
        // Från en C-Kermit-logg: Send-Init med typ 1 slutar på 'H'.
        let p = encode_packet(0, b'S', b"~/ @-#Y3~^>J)0___N\"U1A", 1);
        assert_eq!(*p.last().unwrap(), b'H');
        assert_eq!(p[1], b'9');
    }

    #[test]
    fn encode_decode_all_bytes() {
        let data: Vec<u8> = (0..=255u8)
            .chain([
                0, 0, 0, 0, 0, b'~', b'~', b'~', b'#', b'&', 0xA3, 0xFF, 0xFF, 0xFF,
            ])
            .collect();
        for (rept, qbin) in [(false, false), (true, false), (false, true), (true, true)] {
            let n = neg(rept, qbin);
            let mut pos = 0;
            let mut decoded = Vec::new();
            while pos < data.len() {
                let (enc, used) = n.encode_data(&data[pos..], n.data_capacity());
                assert!(used > 0);
                assert!(enc.len() <= n.data_capacity());
                if qbin {
                    assert!(enc.iter().all(|&b| b < 0x80), "8-bitsprefix läcker");
                }
                assert!(enc.iter().all(|&b| (32..127).contains(&(b & 0x7F))));
                decoded.extend(n.decode_data(&enc));
                pos += used;
            }
            assert_eq!(decoded, data, "rept={rept} qbin={qbin}");
        }
    }

    #[test]
    fn negotiation() {
        let mine = InitParams::from_config(&KermitConfig::default());
        let peer = InitParams::parse(b"~/ @-#Y3~^>J)0___N\"U1A");
        assert_eq!(peer.maxl, 94);
        assert_eq!(peer.time, 15);
        assert!(peer.attributes);
        let n = Negotiated::new(&mine, &peer);
        assert_eq!(n.chkt, 3);
        assert_eq!(n.rept, Some(b'~'));
        assert_eq!(n.qbin, None);
        assert!(n.attributes);
        let old = InitParams::parse(b"P*");
        let n = Negotiated::new(&mine, &old);
        assert_eq!(n.chkt, 1);
        assert_eq!(n.rept, None);
        assert_eq!(n.send_maxl, 48);
        assert_eq!(n.eol, b'\r');
        let peer8 = InitParams::parse(b"~/ @-#&1");
        assert_eq!(Negotiated::new(&mine, &peer8).qbin, Some(b'&'));
    }

    #[test]
    fn reader_and_verify() {
        let mut r = PacketReader::default();
        let mut stream = b"brus\r\n".to_vec();
        stream.extend(encode_packet(5, b'D', b"hej", 3));
        stream.extend(b"\r");
        let mut got = None;
        for &b in &stream {
            if let Some(ReadResult::Packet(p)) = r.push(b) {
                got = Some(p);
            }
        }
        let raw = got.expect("paket");
        assert!(raw.verify(1).is_none());
        let p = raw.verify(3).expect("giltig CRC");
        assert_eq!((p.seq, p.ptype, p.data.as_slice()), (5, b'D', &b"hej"[..]));
    }

    #[test]
    fn attributes_roundtrip() {
        assert_eq!(parse_attributes(&encode_attributes(123_456)), Some(123_456));
        assert_eq!(parse_attributes(b"!\"12"), Some(12 * 1024));
    }
}
