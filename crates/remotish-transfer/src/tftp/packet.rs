//! TFTP-paket (RFC 1350) med optioner (RFC 2347 OACK).

/// Överföringsläge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Binärt, oförändrat.
    Octet,
    /// Text med CRLF-radslut på linjen.
    NetAscii,
}

/// TFTP-felkoder (RFC 1350 + RFC 2347).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ErrorCode {
    NotDefined = 0,
    FileNotFound = 1,
    AccessViolation = 2,
    DiskFull = 3,
    IllegalOperation = 4,
    UnknownTransferId = 5,
    FileExists = 6,
    NoSuchUser = 7,
    OptionNegotiation = 8,
}

/// Ett TFTP-paket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    Rrq {
        filename: String,
        mode: Mode,
        options: Vec<(String, String)>,
    },
    Wrq {
        filename: String,
        mode: Mode,
        options: Vec<(String, String)>,
    },
    Data {
        block: u16,
        data: Vec<u8>,
    },
    Ack {
        block: u16,
    },
    Error {
        code: u16,
        message: String,
    },
    Oack {
        options: Vec<(String, String)>,
    },
}

/// Fel vid tolkning av ett paket.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PacketError {
    #[error("paketet är för kort")]
    TooShort,
    #[error("okänd opcode {0}")]
    UnknownOpcode(u16),
    #[error("sträng saknar avslutande NUL")]
    UnterminatedString,
    #[error("ogiltig UTF-8 i sträng")]
    InvalidString,
    #[error("läget {0:?} stöds inte")]
    UnsupportedMode(String),
}

pub const OP_RRQ: u16 = 1;
pub const OP_WRQ: u16 = 2;
pub const OP_DATA: u16 = 3;
pub const OP_ACK: u16 = 4;
pub const OP_ERROR: u16 = 5;
pub const OP_OACK: u16 = 6;

fn split_strings(mut data: &[u8]) -> Result<Vec<String>, PacketError> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let nul = data
            .iter()
            .position(|&b| b == 0)
            .ok_or(PacketError::UnterminatedString)?;
        let s = std::str::from_utf8(&data[..nul]).map_err(|_| PacketError::InvalidString)?;
        out.push(s.to_string());
        data = &data[nul + 1..];
    }
    Ok(out)
}

/// Optioner som (namn, värde); namnen är gemener.
pub type Options = Vec<(String, String)>;

fn parse_request(body: &[u8]) -> Result<(String, Mode, Options), PacketError> {
    let strings = split_strings(body)?;
    let mut it = strings.into_iter();
    let filename = it.next().ok_or(PacketError::TooShort)?;
    let mode_str = it.next().ok_or(PacketError::TooShort)?;
    let mode = match mode_str.to_ascii_lowercase().as_str() {
        "octet" => Mode::Octet,
        "netascii" => Mode::NetAscii,
        _ => return Err(PacketError::UnsupportedMode(mode_str)),
    };
    let rest: Vec<String> = it.collect();
    let options = rest
        .chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| (c[0].to_ascii_lowercase(), c[1].clone()))
        .collect();
    Ok((filename, mode, options))
}

impl Packet {
    /// Tolkar ett mottaget datagram.
    pub fn parse(buf: &[u8]) -> Result<Self, PacketError> {
        if buf.len() < 2 {
            return Err(PacketError::TooShort);
        }
        let op = u16::from_be_bytes([buf[0], buf[1]]);
        let body = &buf[2..];
        match op {
            OP_RRQ | OP_WRQ => {
                let (filename, mode, options) = parse_request(body)?;
                Ok(if op == OP_RRQ {
                    Packet::Rrq {
                        filename,
                        mode,
                        options,
                    }
                } else {
                    Packet::Wrq {
                        filename,
                        mode,
                        options,
                    }
                })
            }
            OP_DATA => {
                if body.len() < 2 {
                    return Err(PacketError::TooShort);
                }
                Ok(Packet::Data {
                    block: u16::from_be_bytes([body[0], body[1]]),
                    data: body[2..].to_vec(),
                })
            }
            OP_ACK => {
                if body.len() < 2 {
                    return Err(PacketError::TooShort);
                }
                Ok(Packet::Ack {
                    block: u16::from_be_bytes([body[0], body[1]]),
                })
            }
            OP_ERROR => {
                if body.len() < 2 {
                    return Err(PacketError::TooShort);
                }
                let code = u16::from_be_bytes([body[0], body[1]]);
                let msg = &body[2..];
                let msg = &msg[..msg.iter().position(|&b| b == 0).unwrap_or(msg.len())];
                Ok(Packet::Error {
                    code,
                    message: String::from_utf8_lossy(msg).into_owned(),
                })
            }
            OP_OACK => {
                let strings = split_strings(body)?;
                let options = strings
                    .chunks(2)
                    .filter(|c| c.len() == 2)
                    .map(|c| (c[0].to_ascii_lowercase(), c[1].clone()))
                    .collect();
                Ok(Packet::Oack { options })
            }
            other => Err(PacketError::UnknownOpcode(other)),
        }
    }

    /// Kodar paketet för sändning.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let push_str = |out: &mut Vec<u8>, s: &str| {
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        };
        match self {
            Packet::Rrq {
                filename,
                mode,
                options,
            }
            | Packet::Wrq {
                filename,
                mode,
                options,
            } => {
                let op = if matches!(self, Packet::Rrq { .. }) {
                    OP_RRQ
                } else {
                    OP_WRQ
                };
                out.extend_from_slice(&op.to_be_bytes());
                push_str(&mut out, filename);
                push_str(
                    &mut out,
                    match mode {
                        Mode::Octet => "octet",
                        Mode::NetAscii => "netascii",
                    },
                );
                for (k, v) in options {
                    push_str(&mut out, k);
                    push_str(&mut out, v);
                }
            }
            Packet::Data { block, data } => {
                out.extend_from_slice(&OP_DATA.to_be_bytes());
                out.extend_from_slice(&block.to_be_bytes());
                out.extend_from_slice(data);
            }
            Packet::Ack { block } => {
                out.extend_from_slice(&OP_ACK.to_be_bytes());
                out.extend_from_slice(&block.to_be_bytes());
            }
            Packet::Error { code, message } => {
                out.extend_from_slice(&OP_ERROR.to_be_bytes());
                out.extend_from_slice(&code.to_be_bytes());
                push_str(&mut out, message);
            }
            Packet::Oack { options } => {
                out.extend_from_slice(&OP_OACK.to_be_bytes());
                for (k, v) in options {
                    push_str(&mut out, k);
                    push_str(&mut out, v);
                }
            }
        }
        out
    }

    /// Bekvämlighetskonstruktor för felpaket.
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Packet::Error {
            code: code as u16,
            message: message.into(),
        }
    }
}

/// Konverterar lokal text (LF eller CRLF) till netascii (CRLF, CR NUL).
pub fn to_netascii(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 16);
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\r' if data.get(i + 1) == Some(&b'\n') => {
                out.extend_from_slice(b"\r\n");
                i += 1;
            }
            b'\r' => out.extend_from_slice(b"\r\0"),
            b'\n' => out.extend_from_slice(b"\r\n"),
            b => out.push(b),
        }
        i += 1;
    }
    out
}

/// Konverterar netascii till lokal text. På Windows behålls CRLF, annars LF.
pub fn from_netascii(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        match (data[i], data.get(i + 1)) {
            (b'\r', Some(b'\n')) => {
                if cfg!(windows) {
                    out.extend_from_slice(b"\r\n");
                } else {
                    out.push(b'\n');
                }
                i += 1;
            }
            (b'\r', Some(0)) => {
                out.push(b'\r');
                i += 1;
            }
            (b, _) => out.push(b),
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rrq_with_options() {
        let raw = b"\x00\x01firmware.bin\x00OCTET\x00blksize\x001428\x00tsize\x000\x00";
        let p = Packet::parse(raw).expect("giltigt");
        assert_eq!(
            p,
            Packet::Rrq {
                filename: "firmware.bin".into(),
                mode: Mode::Octet,
                options: vec![
                    ("blksize".into(), "1428".into()),
                    ("tsize".into(), "0".into())
                ],
            }
        );
        assert_eq!(Packet::parse(&p.encode()).expect("giltigt"), p);
    }

    #[test]
    fn parse_wrq_netascii() {
        let raw = b"\x00\x02cfg.txt\x00netascii\x00";
        assert_eq!(
            Packet::parse(raw),
            Ok(Packet::Wrq {
                filename: "cfg.txt".into(),
                mode: Mode::NetAscii,
                options: vec![]
            })
        );
    }

    #[test]
    fn parse_rejects_bad_packets() {
        assert_eq!(Packet::parse(b"\x00"), Err(PacketError::TooShort));
        assert_eq!(
            Packet::parse(b"\x00\x09"),
            Err(PacketError::UnknownOpcode(9))
        );
        assert_eq!(
            Packet::parse(b"\x00\x01file\x00octet"),
            Err(PacketError::UnterminatedString)
        );
        assert!(matches!(
            Packet::parse(b"\x00\x01file\x00mail\x00"),
            Err(PacketError::UnsupportedMode(_))
        ));
        assert_eq!(Packet::parse(b"\x00\x04\x01"), Err(PacketError::TooShort));
    }

    #[test]
    fn data_ack_error_roundtrip() {
        for p in [
            Packet::Data {
                block: 65535,
                data: vec![1, 2, 3],
            },
            Packet::Data {
                block: 1,
                data: vec![],
            },
            Packet::Ack { block: 7 },
            Packet::error(ErrorCode::AccessViolation, "nej"),
            Packet::Oack {
                options: vec![("blksize".into(), "1024".into())],
            },
        ] {
            assert_eq!(Packet::parse(&p.encode()), Ok(p.clone()));
        }
        assert_eq!(
            Packet::error(ErrorCode::FileNotFound, "x").encode(),
            b"\x00\x05\x00\x01x\x00".to_vec()
        );
    }

    #[test]
    fn netascii_conversion() {
        assert_eq!(to_netascii(b"a\nb\rc\r\n"), b"a\r\nb\r\0c\r\n".to_vec());
        let back = from_netascii(b"a\r\nb\r\0c");
        if cfg!(windows) {
            assert_eq!(back, b"a\r\nb\rc".to_vec());
        } else {
            assert_eq!(back, b"a\nb\rc".to_vec());
        }
    }
}
