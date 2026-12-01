//! Kermit-sändare (motsvarar `kermit -s`). Används när fjärrsidan kör
//! `kermit -r` (eller väntar i RECEIVE).

use std::collections::VecDeque;
use std::io::Read;
use std::time::Duration;

use super::{
    InitParams, KermitConfig, Negotiated, OutgoingFile, Packet, PacketReader, ReadResult,
    TransferEvent, encode_attributes,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Send-Init skickad, väntar på ACK med motpartens parametrar.
    WaitInit,
    /// F-paket skickat.
    WaitFileAck,
    /// A-paket skickat.
    WaitAttrAck,
    /// D-paket skickat.
    WaitDataAck,
    /// Z-paket skickat.
    WaitEofAck,
    /// B-paket skickat.
    WaitBreakAck,
    Done,
}

/// Kermit-sändare för en kö av filer.
pub struct KermitSender {
    config: KermitConfig,
    mine: InitParams,
    neg: Negotiated,
    files: VecDeque<OutgoingFile>,
    current: Option<OutgoingFile>,
    /// Inläst men ännu inte skickad fildata.
    buf: Vec<u8>,
    buf_pos: usize,
    eof: bool,
    /// Bytes som skickats i kvitterade D-paket.
    pos: u64,
    /// Bytes i senaste (okvitterade) D-paket.
    pending_len: u64,
    /// Aktuell fil hoppas över (Z skickas med "D").
    discard: bool,
    /// Resten av batchen hoppas över.
    skip_all: bool,
    seq: u8,
    state: State,
    reader: PacketReader,
    last_packet: Vec<u8>,
    out: Vec<u8>,
    events: VecDeque<TransferEvent>,
    retries: u32,
}

impl KermitSender {
    pub fn new(files: Vec<OutgoingFile>, config: KermitConfig) -> Self {
        let mine = InitParams::from_config(&config);
        Self {
            config,
            mine,
            neg: Negotiated::initial(),
            files: files.into(),
            current: None,
            buf: Vec::new(),
            buf_pos: 0,
            eof: false,
            pos: 0,
            pending_len: 0,
            discard: false,
            skip_all: false,
            seq: 0,
            state: State::WaitInit,
            reader: PacketReader::default(),
            last_packet: Vec::new(),
            out: Vec::new(),
            events: VecDeque::new(),
            retries: 0,
        }
    }

    /// Skickar Send-Init (S-paket, sekvens 0).
    pub fn start(&mut self) {
        if self.state == State::WaitInit {
            let data = self.mine.encode();
            let p = self.neg.packet(0, b'S', &data, 1);
            self.send(p);
        }
    }

    /// Matar in bytes från sessionen. Returnerar antal förbrukade bytes; är
    /// det färre än `input.len()` är sessionen slut och resten hör till terminalen.
    pub fn feed(&mut self, input: &[u8]) -> usize {
        for (i, &b) in input.iter().enumerate() {
            if self.state == State::Done {
                return i;
            }
            match self.reader.push(b) {
                Some(ReadResult::Packet(raw)) => {
                    // Svaret på Send-Init har alltid kontrolltyp 1.
                    let chkt = if self.state == State::WaitInit {
                        1
                    } else {
                        self.neg.chkt
                    };
                    match raw
                        .verify(chkt)
                        .or_else(|| raw.verify(1).filter(|p| p.ptype == b'E'))
                    {
                        Some(p) => self.handle(p),
                        None => self.resend(),
                    }
                }
                Some(ReadResult::Bad) => self.resend(),
                None => {}
            }
        }
        input.len()
    }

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

    /// Timeout som motparten bad om i sin Send-Init.
    pub fn peer_timeout(&self) -> Duration {
        self.neg.peer_timeout()
    }

    /// Avbryter sessionen lokalt med ett E-paket.
    pub fn cancel(&mut self) {
        if self.state == State::Done {
            return;
        }
        self.send_error("avbruten av användaren");
        self.events
            .push_back(TransferEvent::Cancelled { by_remote: false });
        self.state = State::Done;
    }

    /// Anropas när motparten varit tyst för länge: skickar om senaste paket.
    pub fn on_timeout(&mut self) {
        if self.state == State::Done {
            return;
        }
        if self.last_packet.is_empty() {
            self.start();
            return;
        }
        self.resend();
    }

    fn send(&mut self, p: Vec<u8>) {
        self.out.extend_from_slice(&p);
        self.last_packet = p;
    }

    fn send_packet(&mut self, ptype: u8, data: &[u8]) {
        let p = self.neg.packet(self.seq, ptype, data, self.neg.chkt);
        self.send(p);
    }

    fn resend(&mut self) {
        if self.state == State::Done {
            return;
        }
        self.retries += 1;
        if self.retries > self.config.max_retries {
            self.fail("för många omsändningar");
            return;
        }
        let p = self.last_packet.clone();
        self.out.extend_from_slice(&p);
    }

    fn send_error(&mut self, msg: &str) {
        let (data, _) = self
            .neg
            .encode_data(msg.as_bytes(), self.neg.data_capacity());
        let p = self.neg.packet(self.seq, b'E', &data, self.neg.chkt);
        self.out.extend_from_slice(&p);
    }

    fn fail(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.send_error(&msg);
        self.events.push_back(TransferEvent::Error(msg));
        self.state = State::Done;
    }

    fn next_seq(&mut self) {
        self.seq = (self.seq + 1) & 63;
        self.retries = 0;
    }

    fn handle(&mut self, p: Packet) {
        match p.ptype {
            b'E' => {
                let msg = String::from_utf8_lossy(&self.neg.decode_data(&p.data)).into_owned();
                self.events
                    .push_back(TransferEvent::Error(format!("motparten avbröt: {msg}")));
                self.state = State::Done;
            }
            b'Y' if p.seq == self.seq => self.acked(&p.data),
            // NAK för nästa paket betyder att det här kom fram.
            b'N' if self.state != State::WaitInit && p.seq == (self.seq + 1) & 63 => {
                self.acked(&[]);
            }
            b'N' if p.seq == self.seq => self.resend(),
            _ => {}
        }
    }

    fn acked(&mut self, data: &[u8]) {
        match self.state {
            State::WaitInit => {
                let peer = InitParams::parse(data);
                self.neg = Negotiated::new(&self.mine, &peer);
                self.next_seq();
                self.next_file();
            }
            State::WaitFileAck => {
                self.next_seq();
                if let Some(f) = &self.current {
                    self.events.push_back(TransferEvent::FileStarted {
                        name: f.name.clone(),
                        size: Some(f.size),
                        offset: 0,
                    });
                    if self.neg.attributes {
                        let a = encode_attributes(f.size);
                        self.send_packet(b'A', &a);
                        self.state = State::WaitAttrAck;
                        return;
                    }
                }
                self.send_data();
            }
            State::WaitAttrAck => {
                self.next_seq();
                if data.first() == Some(&b'N') {
                    // Mottagaren vägrar filen.
                    self.discard = true;
                    self.send_packet(b'Z', b"D");
                    self.state = State::WaitEofAck;
                } else {
                    self.send_data();
                }
            }
            State::WaitDataAck => {
                self.next_seq();
                self.pos += self.pending_len;
                self.pending_len = 0;
                if let Some(f) = &self.current {
                    self.events.push_back(TransferEvent::Progress {
                        name: f.name.clone(),
                        bytes: self.pos,
                        total: Some(f.size),
                    });
                }
                match data.first() {
                    Some(b'X') | Some(b'Z') => {
                        // Mottagaren vill hoppa över filen (Z = hela batchen).
                        self.skip_all |= data[0] == b'Z';
                        self.discard = true;
                        self.send_packet(b'Z', b"D");
                        self.state = State::WaitEofAck;
                    }
                    _ => self.send_data(),
                }
            }
            State::WaitEofAck => {
                self.next_seq();
                if let Some(f) = self.current.take() {
                    if self.discard {
                        self.events
                            .push_back(TransferEvent::FileSkipped { name: f.name });
                    } else {
                        self.events.push_back(TransferEvent::FileCompleted {
                            name: f.name,
                            bytes: self.pos,
                        });
                    }
                }
                if self.skip_all {
                    self.files.clear();
                }
                self.next_file();
            }
            State::WaitBreakAck => {
                self.events.push_back(TransferEvent::Finished);
                self.state = State::Done;
            }
            State::Done => {}
        }
    }

    fn next_file(&mut self) {
        let Some(file) = self.files.pop_front() else {
            self.send_packet(b'B', &[]);
            self.state = State::WaitBreakAck;
            return;
        };
        let cap = self.neg.data_capacity();
        let (name, _) = self.neg.encode_data(file.name.as_bytes(), cap);
        self.send_packet(b'F', &name);
        self.current = Some(file);
        self.buf.clear();
        self.buf_pos = 0;
        self.eof = false;
        self.pos = 0;
        self.pending_len = 0;
        self.discard = false;
        self.state = State::WaitFileAck;
    }

    /// Fyller läsbufferten så att minst ett paket (med upprepningar) ryms.
    fn fill(&mut self) -> std::io::Result<()> {
        if self.eof || self.buf.len() - self.buf_pos >= 1024 {
            return Ok(());
        }
        let Some(file) = self.current.as_mut() else {
            return Ok(());
        };
        self.buf.drain(..self.buf_pos);
        self.buf_pos = 0;
        let mut chunk = [0u8; 4096];
        while self.buf.len() < 1024 {
            match file.reader.read(&mut chunk) {
                Ok(0) => {
                    self.eof = true;
                    break;
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn send_data(&mut self) {
        if let Err(e) = self.fill() {
            let name = self
                .current
                .as_ref()
                .map(|f| f.name.clone())
                .unwrap_or_default();
            self.fail(format!("läsfel i {name}: {e}"));
            return;
        }
        if self.buf_pos >= self.buf.len() {
            self.send_packet(b'Z', &[]);
            self.state = State::WaitEofAck;
            return;
        }
        let cap = self.neg.data_capacity();
        let (data, used) = self.neg.encode_data(&self.buf[self.buf_pos..], cap);
        self.buf_pos += used;
        self.pending_len = used as u64;
        self.send_packet(b'D', &data);
        self.state = State::WaitDataAck;
    }
}
