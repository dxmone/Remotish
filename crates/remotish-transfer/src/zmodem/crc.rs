//! CRC-funktioner som ZMODEM använder.
//!
//! * CRC-16: CCITT/XMODEM (polynom 0x1021, startvärde 0, ingen reflektion).
//! * CRC-32: IEEE 802.3 (reflekterat polynom 0xEDB88320, startvärde och
//!   slut-XOR 0xFFFFFFFF).

const fn make_crc16_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC16_TABLE: [u16; 256] = make_crc16_table();
static CRC32_TABLE: [u32; 256] = make_crc32_table();

/// Inkrementell CRC-16 (XMODEM).
#[derive(Debug, Clone, Copy, Default)]
pub struct Crc16(u16);

impl Crc16 {
    pub fn new() -> Self {
        Self(0)
    }

    pub fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.0 = (self.0 << 8) ^ CRC16_TABLE[(((self.0 >> 8) as u8) ^ b) as usize];
        }
    }

    pub fn finish(self) -> u16 {
        self.0
    }
}

/// Inkrementell CRC-32 (IEEE).
#[derive(Debug, Clone, Copy)]
pub struct Crc32(u32);

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32 {
    pub fn new() -> Self {
        Self(0xFFFF_FFFF)
    }

    pub fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.0 = (self.0 >> 8) ^ CRC32_TABLE[((self.0 as u8) ^ b) as usize];
        }
    }

    pub fn finish(self) -> u32 {
        !self.0
    }
}

/// Beräknar CRC-16/XMODEM över `data`.
pub fn crc16(data: &[u8]) -> u16 {
    let mut c = Crc16::new();
    c.update(data);
    c.finish()
}

/// Beräknar CRC-32/IEEE över `data`.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.update(data);
    c.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_check_value() {
        // Standardiserat kontrollvärde för CRC-16/XMODEM.
        assert_eq!(crc16(b"123456789"), 0x31C3);
        assert_eq!(crc16(b""), 0);
    }

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
    }

    #[test]
    fn incremental_equals_oneshot() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let mut a = Crc32::new();
        a.update(&data[..333]);
        a.update(&data[333..]);
        assert_eq!(a.finish(), crc32(&data));
        let mut b = Crc16::new();
        b.update(&data[..10]);
        b.update(&data[10..]);
        assert_eq!(b.finish(), crc16(&data));
    }

    #[test]
    fn zrinit_header_crc_matches_lrzsz() {
        // lrzsz `rz` skickar "**\x18B0100000023be50": typ 1, ZF0 = 0x23.
        assert_eq!(crc16(&[0x01, 0x00, 0x00, 0x00, 0x23]), 0xbe50);
    }
}
