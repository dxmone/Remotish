//! XMODEM/YMODEM-sändare (motsvarar `sx`/`sb`). Används när fjärrsidan kör
//! `rx`/`rb`.

use std::collections::VecDeque;
use std::io::Read;

use super::{
    ACK, CAN, CANCEL_SEQUENCE, CRC_REQUEST, EOT, NAK, OutgoingFile, Protocol, SUB, TransferEvent,
    encode_block,
};

/// Inställningar för sändaren.
#[derive(Debug, Clone)]
pub struct SenderConfig {
    pub protocol: Protocol,
    /// Antal omsändningar (NAK eller timeout) innan sessionen avbryts.
    pub max_retries: u32,
}

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            protocol: Protocol::Xmodem,
            max_retries: 10,
        }
    }
}

impl SenderConfig {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Väntar på `C`/NAK som startar en fil (X: block 1, Y: block 0).
    WaitStart,
    /// YMODEM: block 0 kvitterat, väntar på `C` innan data.
    WaitDataStart,
    /// Ett block är skickat, väntar på ACK/NAK.
    WaitAck,
    /// EOT skickad, väntar på ACK (NAK ger ny EOT).
    WaitEotAck,
    Done,
}

/// Vad senast skickade block var.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// YMODEM block 0 med filinformation.
    Header,
    /// Datablock med `len` nyttobytes.
    Data(usize),
    /// YMODEM tomt block 0 (slut på batchen).
    End,
}

/// XMODEM/XMODEM-1K/YMODEM-sändare. XMODEM skickar bara den första filen.
pub struct XymodemSender {
    config: SenderConfig,
    files: VecDeque<OutgoingFile>,
    current: Option<OutgoingFile>,
    pos: u64,
    block_no: u8,
    crc: bool,
    state: State,
    pending: Pending,
    last_packet: Vec<u8>,
    out: Vec<u8>,
    events: VecDeque<TransferEvent>,
    retries: u32,
    can_run: u8,
}

impl XymodemSender {
    pub fn new(files: Vec<OutgoingFile>, config: SenderConfig) -> Self {
        let mut files: VecDeque<OutgoingFile> = files.into();
        let mut events = VecDeque::new();
        if !config.protocol.is_batch() {
            // XMODEM kan bara föra över en fil per session.
            for f in files.drain(1.min(files.len())..) {
                events.push_back(TransferEvent::FileSkipped { name: f.name });
            }
        }
        Self {
            config,
            files,
            current: None,
            pos: 0,
            block_no: 0,
            crc: true,
            state: State::WaitStart,
            pending: Pending::Header,
            last_packet: Vec::new(),
            out: Vec::new(),
            events,
            retries: 0,
            can_run: 0,
        }
    }

    /// Sändaren väntar alltid på mottagarens `C`/NAK; finns för symmetri.
    pub fn start(&mut self) {}

    /// Matar in bytes från sessionen. Returnerar antal förbrukade bytes; är
    /// det färre än `input.len()` är sessionen slut och resten hör till terminalen.
    pub fn feed(&mut self, input: &[u8]) -> usize {
        for (i, &b) in input.iter().enumerate() {
            if self.state == State::Done {
                return i;
            }
            self.handle_byte(b);
        }
        input.len()
    }

    /// Nästa bytes att skicka, om några.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        if self.out.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.out))
        }
    }

    pub fn poll_event(&mut self) -> Option<TransferEvent> {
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
            .push_back(TransferEvent::Cancelled { by_remote: false });
        self.state = State::Done;
    }

    /// Anropas när motparten varit tyst för länge. Skickar om senaste block
    /// (eller EOT), eller avbryter efter för många försök.
    pub fn on_timeout(&mut self) {
        if self.state == State::Done {
            return;
        }
        self.retries += 1;
        if self.retries > self.config.max_retries {
            self.fail("för många timeouts");
            return;
        }
        if matches!(self.state, State::WaitAck | State::WaitEotAck) {
            let p = self.last_packet.clone();
            self.out.extend_from_slice(&p);
        }
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events.push_back(TransferEvent::Error(msg.into()));
        self.state = State::Done;
    }

    fn send(&mut self, packet: Vec<u8>) {
        self.out.extend_from_slice(&packet);
        self.last_packet = packet;
    }

    fn resend(&mut self) {
        self.retries += 1;
        if self.retries > self.config.max_retries {
            self.fail("för många omsändningar");
            return;
        }
        let p = self.last_packet.clone();
        self.out.extend_from_slice(&p);
    }

    fn handle_byte(&mut self, b: u8) {
        if b == CAN {
            self.can_run += 1;
            if self.can_run >= 2 {
                self.events
                    .push_back(TransferEvent::Cancelled { by_remote: true });
                self.state = State::Done;
            }
            return;
        }
        self.can_run = 0;
        match self.state {
            State::WaitStart => {
                if b == CRC_REQUEST || b == NAK {
                    self.crc = b == CRC_REQUEST;
                    self.retries = 0;
                    self.start_file();
                }
            }
            State::WaitDataStart => {
                if b == CRC_REQUEST || b == NAK {
                    self.retries = 0;
                    self.send_data_block();
                }
            }
            State::WaitAck => match b {
                ACK => {
                    self.retries = 0;
                    self.acked();
                }
                NAK => self.resend(),
                _ => {}
            },
            State::WaitEotAck => match b {
                ACK => {
                    self.retries = 0;
                    if let Some(f) = self.current.take() {
                        self.events.push_back(TransferEvent::FileCompleted {
                            name: f.name,
                            bytes: self.pos,
                        });
                    }
                    if self.config.protocol.is_batch() {
                        self.state = State::WaitStart;
                    } else {
                        self.events.push_back(TransferEvent::Finished);
                        self.state = State::Done;
                    }
                }
                NAK => self.resend(),
                _ => {}
            },
            State::Done => {}
        }
    }

    /// Mottagaren har begärt start: X skickar block 1, Y skickar block 0.
    fn start_file(&mut self) {
        let Some(file) = self.files.pop_front() else {
            if self.config.protocol.is_batch() {
                // Tomt block 0 avslutar batchen.
                let p = encode_block(0, &[], 128, 0, self.crc);
                self.send(p);
                self.pending = Pending::End;
                self.state = State::WaitAck;
            } else {
                self.fail("ingen fil att skicka");
            }
            return;
        };
        self.pos = 0;
        if self.config.protocol.is_batch() {
            let files_left = self.files.len() as u32 + 1;
            let bytes_left = file.size + self.files.iter().map(|f| f.size).sum::<u64>();
            let mut info = file.info(files_left, bytes_left).encode();
            // Bara namn + "storlek mtime mode" om allt inte ryms i 1K.
            if info.len() > 1024 {
                let nul = info.iter().position(|&b| b == 0).unwrap_or(0);
                info.truncate(nul.min(1000));
                info.push(0);
                info.extend_from_slice(file.size.to_string().as_bytes());
            }
            let size = if info.len() <= 128 { 128 } else { 1024 };
            let p = encode_block(0, &info, size, 0, self.crc);
            self.current = Some(file);
            self.send(p);
            self.pending = Pending::Header;
            self.state = State::WaitAck;
        } else {
            self.events.push_back(TransferEvent::FileStarted {
                name: file.name.clone(),
                size: Some(file.size),
                offset: 0,
            });
            self.current = Some(file);
            self.block_no = 1;
            self.send_data_block();
        }
    }

    fn acked(&mut self) {
        match self.pending {
            Pending::Header => {
                if let Some(f) = &self.current {
                    self.events.push_back(TransferEvent::FileStarted {
                        name: f.name.clone(),
                        size: Some(f.size),
                        offset: 0,
                    });
                }
                self.block_no = 1;
                self.state = State::WaitDataStart;
            }
            Pending::Data(len) => {
                self.pos += len as u64;
                self.block_no = self.block_no.wrapping_add(1);
                if let Some(f) = &self.current {
                    self.events.push_back(TransferEvent::Progress {
                        name: f.name.clone(),
                        bytes: self.pos,
                        total: Some(f.size),
                    });
                }
                self.send_data_block();
            }
            Pending::End => {
                self.events.push_back(TransferEvent::Finished);
                self.state = State::Done;
            }
        }
    }

    /// Skickar nästa datablock från `pos`, eller EOT om filen är slut.
    fn send_data_block(&mut self) {
        let Some(file) = self.current.as_mut() else {
            self.fail("ingen aktuell fil");
            return;
        };
        let remaining = file.size.saturating_sub(self.pos);
        let max = self.config.protocol.block_size();
        // Som lrzsz: korta svansar skickas i 128-bytesblock.
        let size = if max == 1024 && remaining > 128 {
            1024
        } else {
            128
        };
        let mut buf = vec![0u8; size];
        let mut filled = 0;
        while filled < size {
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
        if filled == 0 {
            self.send(vec![EOT]);
            self.state = State::WaitEotAck;
            return;
        }
        buf.truncate(filled);
        let p = encode_block(self.block_no, &buf, size, SUB, self.crc);
        self.send(p);
        self.pending = Pending::Data(filled);
        self.state = State::WaitAck;
    }
}
