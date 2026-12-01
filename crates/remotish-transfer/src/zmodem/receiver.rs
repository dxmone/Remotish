//! ZMODEM-mottagare (motsvarar `rz`). Används när fjärrsidan kör `sz`.

use std::collections::VecDeque;
use std::io::Write;

use super::decoder::{Decoder, Token};
use super::frame::{
    CANCEL_SEQUENCE, CANFC32, CANFDX, CANOVIO, ESCCTL, FrameType, Header, HeaderEncoding, ZCRCE,
    ZCRCG, ZCRCQ, ZCRCW,
};
use super::{FileInfo, ReceiveSink, ZmodemEvent, skip_header_trailer};

/// Inställningar för mottagaren.
#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// Annonsera CRC-32 (CANFC32). Rekommenderas.
    pub use_crc32: bool,
    /// Be sändaren escapa alla styrtecken (ESCCTL), t.ex. för känsliga länkar.
    pub escape_control: bool,
    /// Antal omsändningar vid timeout innan sessionen avbryts.
    pub max_retries: u32,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            use_crc32: true,
            escape_control: false,
            max_retries: 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Väntar på nästa header.
    Idle,
    /// ZFILE mottagen, läser filinformationen.
    FileInfo,
    /// ZSINIT mottagen, läser attention-strängen.
    Sinit,
    /// Läser datasubpaket efter ZDATA.
    Data,
    /// ZFIN skickad, väntar på "OO".
    Closing {
        o_seen: u8,
    },
    Done,
}

struct Current<W> {
    info: FileInfo,
    writer: W,
    received: u64,
}

/// ZMODEM-mottagare som skriver filer till en [`ReceiveSink`].
pub struct ZmodemReceiver<S: ReceiveSink> {
    sink: S,
    config: ReceiverConfig,
    decoder: Decoder,
    state: State,
    current: Option<Current<S::Writer>>,
    out: Vec<u8>,
    last_frame: Vec<u8>,
    events: VecDeque<ZmodemEvent>,
    retries: u32,
}

impl<S: ReceiveSink> ZmodemReceiver<S> {
    pub fn new(sink: S, config: ReceiverConfig) -> Self {
        Self {
            sink,
            config,
            decoder: Decoder::new(),
            state: State::Idle,
            current: None,
            out: Vec::new(),
            last_frame: Vec::new(),
            events: VecDeque::new(),
            retries: 0,
        }
    }

    /// Skickar ZRINIT direkt, utan att vänta på ZRQINIT. Behövs inte om appen
    /// matar in den ZRQINIT som detekterades.
    pub fn start(&mut self) {
        self.send_zrinit();
    }

    /// Matar in bytes från sessionen. Returnerar hur många bytes som
    /// förbrukades; är det färre än `input.len()` är sessionen slut och resten
    /// tillhör terminalen.
    pub fn feed(&mut self, input: &[u8]) -> usize {
        let mut i = 0;
        while i < input.len() {
            if self.state == State::Done {
                return i;
            }
            let b = input[i];
            i += 1;
            if let State::Closing { o_seen } = self.state
                && b == b'O'
            {
                if o_seen + 1 >= 2 {
                    self.state = State::Done;
                    return i;
                }
                self.state = State::Closing { o_seen: o_seen + 1 };
                continue;
            }
            if let Some(tok) = self.decoder.push(b) {
                self.handle(tok);
                if self.state == State::Done {
                    return i + skip_header_trailer(&input[i..]);
                }
            }
        }
        i
    }

    /// Nästa bytes att skicka till motparten, om några.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        if self.out.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.out))
        }
    }

    /// Nästa händelse, om någon.
    pub fn poll_event(&mut self) -> Option<ZmodemEvent> {
        self.events.pop_front()
    }

    /// Sant när sessionen är avslutad (normalt eller med fel).
    pub fn is_finished(&self) -> bool {
        self.state == State::Done
    }

    /// Avbryter sessionen lokalt och skickar CAN-sekvensen.
    pub fn cancel(&mut self) {
        if self.state == State::Done {
            return;
        }
        self.abort_current();
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events
            .push_back(ZmodemEvent::Cancelled { by_remote: false });
        self.state = State::Done;
    }

    /// Anropas när motparten varit tyst för länge. Skickar om senaste
    /// kontrollram, eller avbryter efter för många försök.
    pub fn on_timeout(&mut self) {
        match self.state {
            State::Done => {}
            State::Closing { .. } => {
                self.state = State::Done;
                self.events.push_back(ZmodemEvent::Finished);
            }
            _ => {
                self.retries += 1;
                if self.retries > self.config.max_retries {
                    self.fail("för många timeouts");
                    return;
                }
                self.decoder.reset();
                self.state = State::Idle;
                if let Some(cur) = &self.current {
                    let pos = cur.received;
                    self.send_hex(Header::with_position(FrameType::ZRPOS, pos as u32));
                } else if self.last_frame.is_empty() {
                    self.send_zrinit();
                } else {
                    let f = self.last_frame.clone();
                    self.out.extend_from_slice(&f);
                }
            }
        }
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    pub fn into_sink(self) -> S {
        self.sink
    }

    fn send_hex(&mut self, h: Header) {
        let bytes = h.encode(HeaderEncoding::Hex, false);
        self.out.extend_from_slice(&bytes);
        self.last_frame = bytes;
    }

    fn send_zrinit(&mut self) {
        let mut flags = CANFDX | CANOVIO;
        if self.config.use_crc32 {
            flags |= CANFC32;
        }
        if self.config.escape_control {
            flags |= ESCCTL;
        }
        self.send_hex(Header::with_flags(FrameType::ZRINIT, flags, 0, 0, 0));
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.abort_current();
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events.push_back(ZmodemEvent::Error(msg.into()));
        self.state = State::Done;
    }

    fn abort_current(&mut self) {
        if let Some(cur) = self.current.take() {
            self.sink.abort(&cur.info, cur.writer);
        }
    }

    fn handle(&mut self, tok: Token) {
        match tok {
            Token::Header(h, enc) => {
                self.retries = 0;
                self.handle_header(h, enc);
            }
            Token::HeaderError => {
                if let Some(cur) = &self.current {
                    let pos = cur.received;
                    self.send_hex(Header::with_position(FrameType::ZRPOS, pos as u32));
                } else {
                    self.send_hex(Header::with_position(FrameType::ZNAK, 0));
                }
                self.state = State::Idle;
            }
            Token::Subpacket { data, end } => {
                self.retries = 0;
                self.handle_subpacket(data, end);
            }
            Token::SubpacketError => {
                match self.state {
                    State::Data => {
                        let pos = self.current.as_ref().map(|c| c.received).unwrap_or(0);
                        self.send_hex(Header::with_position(FrameType::ZRPOS, pos as u32));
                    }
                    _ => self.send_hex(Header::with_position(FrameType::ZNAK, 0)),
                }
                self.state = State::Idle;
            }
            Token::Cancelled => {
                self.abort_current();
                self.events
                    .push_back(ZmodemEvent::Cancelled { by_remote: true });
                self.state = State::Done;
            }
        }
    }

    fn handle_header(&mut self, h: Header, enc: HeaderEncoding) {
        let crc32 = enc == HeaderEncoding::Bin32;
        if let State::Closing { .. } = self.state {
            if h.frame_type == FrameType::ZFIN {
                self.send_hex(Header::with_position(FrameType::ZFIN, 0));
            }
            return;
        }
        self.state = State::Idle;
        match h.frame_type {
            FrameType::ZRQINIT => {
                if self.current.is_none() {
                    self.send_zrinit();
                }
            }
            FrameType::ZSINIT => {
                self.decoder.expect_subpacket(crc32);
                self.state = State::Sinit;
            }
            FrameType::ZFILE => {
                // En ny ZFILE medan en fil är öppen: den gamla blev aldrig klar.
                self.abort_current();
                self.decoder.expect_subpacket(crc32);
                self.state = State::FileInfo;
            }
            FrameType::ZDATA => {
                let Some(cur) = &self.current else {
                    self.send_zrinit();
                    return;
                };
                let received = cur.received;
                if u64::from(h.position()) != (received & 0xFFFF_FFFF) {
                    self.send_hex(Header::with_position(FrameType::ZRPOS, received as u32));
                    return;
                }
                self.decoder.expect_subpacket(crc32);
                self.state = State::Data;
            }
            FrameType::ZEOF => {
                let Some(cur) = self.current.take() else {
                    self.send_zrinit();
                    return;
                };
                if u64::from(h.position()) != (cur.received & 0xFFFF_FFFF) {
                    // Felaktig position: ignorera, sändaren skickar om.
                    self.current = Some(cur);
                    return;
                }
                let Current {
                    info,
                    writer,
                    received,
                } = cur;
                match self.sink.finish(&info, writer) {
                    Ok(()) => {
                        self.events.push_back(ZmodemEvent::FileCompleted {
                            name: info.name.clone(),
                            bytes: received,
                        });
                        self.send_zrinit();
                    }
                    Err(e) => self.fail(format!("kunde inte spara {}: {e}", info.name)),
                }
            }
            FrameType::ZFIN => {
                if self.current.is_some() {
                    self.abort_current();
                    self.events.push_back(ZmodemEvent::Error(
                        "sessionen avslutades mitt i en fil".into(),
                    ));
                }
                self.send_hex(Header::with_position(FrameType::ZFIN, 0));
                self.events.push_back(ZmodemEvent::Finished);
                self.state = State::Closing { o_seen: 0 };
            }
            FrameType::ZNAK => {
                let f = self.last_frame.clone();
                self.out.extend_from_slice(&f);
            }
            FrameType::ZCHALLENGE => {
                self.send_hex(Header::new(FrameType::ZACK, h.data));
            }
            FrameType::ZFREECNT => {
                self.send_hex(Header::with_position(FrameType::ZACK, 0));
            }
            FrameType::ZCOMMAND => {
                self.fail("motparten begärde kommandokörning (ZCOMMAND), stöds inte");
            }
            FrameType::ZABORT | FrameType::ZFERR | FrameType::ZCAN => {
                self.fail(format!("motparten avbröt ({:?})", h.frame_type));
            }
            _ => {}
        }
    }

    fn handle_subpacket(&mut self, data: Vec<u8>, end: u8) {
        match self.state {
            State::Sinit => {
                self.state = State::Idle;
                self.send_hex(Header::with_position(FrameType::ZACK, 1));
            }
            State::FileInfo => {
                self.state = State::Idle;
                let info = match FileInfo::parse(&data) {
                    Ok(i) => i,
                    Err(_) => {
                        self.send_hex(Header::with_position(FrameType::ZSKIP, 0));
                        return;
                    }
                };
                match self.sink.open(&info) {
                    Ok(Some(writer)) => {
                        self.events.push_back(ZmodemEvent::FileStarted {
                            name: info.name.clone(),
                            size: info.size,
                            offset: 0,
                        });
                        self.current = Some(Current {
                            info,
                            writer,
                            received: 0,
                        });
                        self.send_hex(Header::with_position(FrameType::ZRPOS, 0));
                    }
                    Ok(None) => {
                        self.events
                            .push_back(ZmodemEvent::FileSkipped { name: info.name });
                        self.send_hex(Header::with_position(FrameType::ZSKIP, 0));
                    }
                    Err(e) => {
                        self.events.push_back(ZmodemEvent::Error(format!(
                            "kunde inte skapa {}: {e}",
                            info.name
                        )));
                        self.events
                            .push_back(ZmodemEvent::FileSkipped { name: info.name });
                        self.send_hex(Header::with_position(FrameType::ZSKIP, 0));
                    }
                }
            }
            State::Data => {
                let Some(cur) = self.current.as_mut() else {
                    self.state = State::Idle;
                    return;
                };
                if let Err(e) = cur.writer.write_all(&data) {
                    let name = cur.info.name.clone();
                    self.fail(format!("skrivfel i {name}: {e}"));
                    return;
                }
                cur.received += data.len() as u64;
                let (name, bytes, total) = (cur.info.name.clone(), cur.received, cur.info.size);
                self.events
                    .push_back(ZmodemEvent::Progress { name, bytes, total });
                match end {
                    ZCRCG => self.decoder.expect_subpacket_same(),
                    ZCRCQ => {
                        self.decoder.expect_subpacket_same();
                        self.out.extend_from_slice(
                            &Header::with_position(FrameType::ZACK, bytes as u32)
                                .encode(HeaderEncoding::Hex, false),
                        );
                    }
                    ZCRCW => {
                        self.state = State::Idle;
                        self.send_hex(Header::with_position(FrameType::ZACK, bytes as u32));
                    }
                    ZCRCE => self.state = State::Idle,
                    _ => self.state = State::Idle,
                }
            }
            _ => {}
        }
    }
}
