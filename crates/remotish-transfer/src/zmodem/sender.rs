//! ZMODEM-sändare (motsvarar `sz`). Används när fjärrsidan kör `rz`.

use std::collections::VecDeque;
use std::io::{Read, SeekFrom};

use super::crc::Crc32;
use super::decoder::{Decoder, Token};
use super::frame::{
    CANCEL_SEQUENCE, CANFC32, CANFDX, CANOVIO, ESCCTL, FrameType, Header, HeaderEncoding, ZCBIN,
    ZCRCE, ZCRCG, ZCRCW, ZMCLOB, encode_subpacket,
};
use super::{OutgoingFile, ZmodemEvent, skip_header_trailer};

/// Inställningar för sändaren.
#[derive(Debug, Clone)]
pub struct SenderConfig {
    /// Storlek på datasubpaket (1024 är standard, max 8192).
    pub block_size: usize,
    /// Be mottagaren skriva över befintliga filer (ZMCLOB).
    pub overwrite: bool,
    /// Escapa alltid alla styrtecken, oavsett vad mottagaren begär.
    pub escape_control: bool,
    /// Antal omsändningar vid timeout innan sessionen avbryts.
    pub max_retries: u32,
}

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            block_size: 1024,
            overwrite: false,
            escape_control: false,
            max_retries: 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Väntar på ZRINIT från mottagaren.
    WaitInit,
    /// ZFILE skickad, väntar på ZRPOS/ZSKIP/ZCRC.
    WaitFilePos,
    /// Skickar data; `poll_transmit` genererar subpaket.
    Streaming,
    /// ZCRCW skickad, väntar på ZACK.
    WaitAck,
    /// ZEOF skickad, väntar på ZRINIT.
    WaitEofAck,
    /// ZFIN skickad, väntar på ZFIN.
    WaitFin,
    Done,
}

/// ZMODEM-sändare för en kö av filer.
pub struct ZmodemSender {
    config: SenderConfig,
    files: VecDeque<OutgoingFile>,
    current: Option<OutgoingFile>,
    pos: u64,
    since_ack: u64,
    decoder: Decoder,
    state: State,
    use_crc32: bool,
    escape_ctl: bool,
    full_duplex: bool,
    rx_buf_len: u64,
    out: Vec<u8>,
    last_frame: Vec<u8>,
    events: VecDeque<ZmodemEvent>,
    retries: u32,
}

impl ZmodemSender {
    pub fn new(files: Vec<OutgoingFile>, config: SenderConfig) -> Self {
        let escape_ctl = config.escape_control;
        Self {
            config,
            files: files.into(),
            current: None,
            pos: 0,
            since_ack: 0,
            decoder: Decoder::new(),
            state: State::WaitInit,
            use_crc32: false,
            escape_ctl,
            full_duplex: true,
            rx_buf_len: 0,
            out: Vec::new(),
            last_frame: Vec::new(),
            events: VecDeque::new(),
            retries: 0,
        }
    }

    /// Skickar ZRQINIT för att be mottagaren svara med ZRINIT. Behövs inte om
    /// appen matar in den ZRINIT som `rz` redan skickat.
    pub fn start(&mut self) {
        let f = Header::with_position(FrameType::ZRQINIT, 0).encode(HeaderEncoding::Hex, false);
        self.out.extend_from_slice(&f);
        self.last_frame = f;
    }

    /// Matar in bytes från sessionen. Returnerar antal förbrukade bytes; är
    /// det färre än `input.len()` är sessionen slut och resten hör till terminalen.
    pub fn feed(&mut self, input: &[u8]) -> usize {
        let mut i = 0;
        while i < input.len() {
            if self.state == State::Done {
                return i;
            }
            let b = input[i];
            i += 1;
            if let Some(tok) = self.decoder.push(b) {
                self.handle(tok);
                if self.state == State::Done {
                    return i + skip_header_trailer(&input[i..]);
                }
            }
        }
        i
    }

    /// Nästa bytes att skicka. Under dataöverföring genereras ett subpaket per
    /// anrop; `None` betyder att sändaren väntar på motparten (eller är klar).
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        if self.out.is_empty() && self.state == State::Streaming {
            self.produce_block();
        }
        if self.out.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.out))
        }
    }

    pub fn poll_event(&mut self) -> Option<ZmodemEvent> {
        self.events.pop_front()
    }

    pub fn is_finished(&self) -> bool {
        self.state == State::Done
    }

    /// Avbryter sessionen lokalt och skickar CAN-sekvensen.
    pub fn cancel(&mut self) {
        if self.state == State::Done {
            return;
        }
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events
            .push_back(ZmodemEvent::Cancelled { by_remote: false });
        self.state = State::Done;
    }

    /// Anropas när motparten varit tyst för länge.
    pub fn on_timeout(&mut self) {
        match self.state {
            State::Done | State::Streaming => {}
            _ => {
                self.retries += 1;
                if self.retries > self.config.max_retries {
                    self.fail("för många timeouts");
                    return;
                }
                if self.state == State::WaitInit && self.last_frame.is_empty() {
                    self.start();
                } else {
                    let f = self.last_frame.clone();
                    self.out.extend_from_slice(&f);
                }
            }
        }
    }

    fn header_encoding(&self) -> HeaderEncoding {
        if self.use_crc32 {
            HeaderEncoding::Bin32
        } else {
            HeaderEncoding::Bin16
        }
    }

    fn send_frame(&mut self, f: Vec<u8>) {
        self.out.extend_from_slice(&f);
        self.last_frame = f;
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events.push_back(ZmodemEvent::Error(msg.into()));
        self.state = State::Done;
    }

    fn handle(&mut self, tok: Token) {
        match tok {
            Token::Header(h, _) => {
                self.retries = 0;
                self.handle_header(h);
            }
            Token::Cancelled => {
                self.events
                    .push_back(ZmodemEvent::Cancelled { by_remote: true });
                self.state = State::Done;
            }
            // Mottagaren skickar inga subpaket till oss; trasiga headers ignoreras.
            Token::HeaderError | Token::Subpacket { .. } | Token::SubpacketError => {}
        }
    }

    fn handle_header(&mut self, h: Header) {
        match h.frame_type {
            FrameType::ZRINIT => {
                let flags = h.zf0();
                self.use_crc32 = flags & CANFC32 != 0;
                self.escape_ctl = self.config.escape_control || flags & ESCCTL != 0;
                self.full_duplex = flags & CANFDX != 0 && flags & CANOVIO != 0;
                self.rx_buf_len = u64::from(u16::from_le_bytes([h.data[0], h.data[1]]));
                match self.state {
                    State::WaitInit => self.next_file(),
                    State::WaitEofAck => {
                        if let Some(f) = self.current.take() {
                            self.events.push_back(ZmodemEvent::FileCompleted {
                                name: f.name,
                                bytes: self.pos,
                            });
                        }
                        self.next_file();
                    }
                    State::WaitFilePos | State::WaitFin => {
                        let f = self.last_frame.clone();
                        self.out.extend_from_slice(&f);
                    }
                    _ => {}
                }
            }
            FrameType::ZRPOS => {
                if !matches!(
                    self.state,
                    State::WaitFilePos | State::Streaming | State::WaitAck | State::WaitEofAck
                ) {
                    return;
                }
                let first = self.state == State::WaitFilePos;
                self.seek_and_stream(u64::from(h.position()), first);
            }
            FrameType::ZSKIP => {
                if matches!(
                    self.state,
                    State::WaitFilePos | State::Streaming | State::WaitAck | State::WaitEofAck
                ) {
                    if let Some(f) = self.current.take() {
                        self.events
                            .push_back(ZmodemEvent::FileSkipped { name: f.name });
                    }
                    self.next_file();
                }
            }
            FrameType::ZACK => {
                if self.state == State::WaitAck
                    && u64::from(h.position()) == (self.pos & 0xFFFF_FFFF)
                {
                    self.since_ack = 0;
                    self.state = State::Streaming;
                }
            }
            FrameType::ZCRC => {
                if self.state == State::WaitFilePos {
                    self.answer_crc(u64::from(h.position()));
                }
            }
            FrameType::ZNAK => {
                let f = self.last_frame.clone();
                self.out.extend_from_slice(&f);
            }
            FrameType::ZFIN => {
                if self.state == State::WaitFin {
                    self.out.extend_from_slice(b"OO");
                    self.events.push_back(ZmodemEvent::Finished);
                    self.state = State::Done;
                }
            }
            FrameType::ZABORT | FrameType::ZFERR | FrameType::ZCAN => {
                self.fail(format!("mottagaren avbröt ({:?})", h.frame_type));
            }
            _ => {}
        }
    }

    fn next_file(&mut self) {
        let Some(file) = self.files.pop_front() else {
            self.send_frame(
                Header::with_position(FrameType::ZFIN, 0).encode(HeaderEncoding::Hex, false),
            );
            self.state = State::WaitFin;
            return;
        };
        let files_left = self.files.len() as u32 + 1;
        let bytes_left = file.size + self.files.iter().map(|f| f.size).sum::<u64>();
        let info = file.info(files_left, bytes_left);
        let zf1 = if self.config.overwrite { ZMCLOB } else { 0 };
        let mut frame = Header::with_flags(FrameType::ZFILE, ZCBIN, zf1, 0, 0)
            .encode(self.header_encoding(), self.escape_ctl);
        encode_subpacket(
            &info.encode(),
            ZCRCW,
            self.use_crc32,
            self.escape_ctl,
            &mut frame,
        );
        self.send_frame(frame);
        self.current = Some(file);
        self.pos = 0;
        self.state = State::WaitFilePos;
    }

    fn seek_and_stream(&mut self, pos: u64, first: bool) {
        let Some(file) = self.current.as_mut() else {
            return;
        };
        if let Err(e) = file.reader.seek(SeekFrom::Start(pos)) {
            let name = file.name.clone();
            self.fail(format!("kunde inte söka i {name}: {e}"));
            return;
        }
        if first {
            self.events.push_back(ZmodemEvent::FileStarted {
                name: file.name.clone(),
                size: Some(file.size),
                offset: pos,
            });
        }
        self.pos = pos;
        self.since_ack = 0;
        // Ny ZDATA-header; eventuellt köad men oskickad data kastas.
        self.out.clear();
        let f = Header::with_position(FrameType::ZDATA, pos as u32)
            .encode(self.header_encoding(), self.escape_ctl);
        self.out.extend_from_slice(&f);
        self.state = State::Streaming;
    }

    fn produce_block(&mut self) {
        let block = self.config.block_size.clamp(32, 8192);
        let Some(file) = self.current.as_mut() else {
            self.state = State::WaitInit;
            return;
        };
        let mut buf = vec![0u8; block];
        let mut filled = 0;
        while filled < block {
            match file.reader.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let name = file.name.clone();
                    self.fail(format!("läsfel i {name}: {e}"));
                    return;
                }
            }
        }
        buf.truncate(filled);
        let new_pos = self.pos + filled as u64;
        let last = filled < block || new_pos >= file.size;
        let window_full = self.rx_buf_len > 0 && self.since_ack + filled as u64 >= self.rx_buf_len;
        let end = if last {
            ZCRCE
        } else if !self.full_duplex || window_full {
            ZCRCW
        } else {
            ZCRCG
        };
        let mut out = Vec::with_capacity(filled + filled / 8 + 16);
        encode_subpacket(&buf, end, self.use_crc32, self.escape_ctl, &mut out);
        self.pos = new_pos;
        self.since_ack += filled as u64;
        self.events.push_back(ZmodemEvent::Progress {
            name: file.name.clone(),
            bytes: new_pos,
            total: Some(file.size),
        });
        if last {
            Header::with_position(FrameType::ZEOF, new_pos as u32).encode_into(
                self.header_encoding(),
                self.escape_ctl,
                &mut out,
            );
            self.last_frame = Header::with_position(FrameType::ZEOF, new_pos as u32)
                .encode(self.header_encoding(), self.escape_ctl);
            self.state = State::WaitEofAck;
        } else if end == ZCRCW {
            self.since_ack = 0;
            self.state = State::WaitAck;
        }
        self.out.extend_from_slice(&out);
    }

    fn answer_crc(&mut self, len: u64) {
        let Some(file) = self.current.as_mut() else {
            return;
        };
        let len = if len == 0 {
            file.size
        } else {
            len.min(file.size)
        };
        let mut crc = Crc32::new();
        let result = (|| -> std::io::Result<()> {
            file.reader.seek(SeekFrom::Start(0))?;
            let mut take = (&mut file.reader).take(len);
            let mut buf = [0u8; 8192];
            loop {
                let n = take.read(&mut buf)?;
                if n == 0 {
                    return Ok(());
                }
                crc.update(&buf[..n]);
            }
        })();
        if let Err(e) = result {
            let name = file.name.clone();
            self.fail(format!("läsfel i {name}: {e}"));
            return;
        }
        let f = Header::with_position(FrameType::ZCRC, crc.finish())
            .encode(self.header_encoding(), self.escape_ctl);
        self.send_frame(f);
    }
}
