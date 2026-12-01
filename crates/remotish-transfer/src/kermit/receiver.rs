//! Kermit-mottagare (motsvarar `kermit -r`). Används när fjärrsidan kör
//! `kermit -s`.

use std::collections::VecDeque;
use std::io::Write;
use std::time::Duration;

use super::{
    FileInfo, InitParams, KermitConfig, Negotiated, Packet, PacketReader, ReadResult, ReceiveSink,
    TransferEvent, parse_attributes,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Väntar på Send-Init.
    WaitInit,
    /// Väntar på F (ny fil) eller B (slut).
    WaitFile,
    /// Inne i en fil: A, D eller Z.
    InFile,
    Done,
}

struct Current<W> {
    info: FileInfo,
    /// `None` innan filen öppnats eller om den hoppas över.
    writer: Option<W>,
    opened: bool,
    received: u64,
}

/// Kermit-mottagare som skriver filer till en [`ReceiveSink`].
pub struct KermitReceiver<S: ReceiveSink> {
    sink: S,
    config: KermitConfig,
    mine: InitParams,
    neg: Negotiated,
    state: State,
    /// Förväntat sekvensnummer.
    seq: u8,
    current: Option<Current<S::Writer>>,
    reader: PacketReader,
    last_ack: Vec<u8>,
    out: Vec<u8>,
    events: VecDeque<TransferEvent>,
    retries: u32,
}

impl<S: ReceiveSink> KermitReceiver<S> {
    pub fn new(sink: S, config: KermitConfig) -> Self {
        let mine = InitParams::from_config(&config);
        Self {
            sink,
            config,
            mine,
            neg: Negotiated::initial(),
            state: State::WaitInit,
            seq: 0,
            current: None,
            reader: PacketReader::default(),
            last_ack: Vec::new(),
            out: Vec::new(),
            events: VecDeque::new(),
            retries: 0,
        }
    }

    /// Mottagaren väntar på sändarens Send-Init; finns för symmetri.
    pub fn start(&mut self) {}

    /// Matar in bytes från sessionen. Returnerar antal förbrukade bytes; är
    /// det färre än `input.len()` är sessionen slut och resten hör till terminalen.
    pub fn feed(&mut self, input: &[u8]) -> usize {
        for (i, &b) in input.iter().enumerate() {
            if self.state == State::Done {
                return i;
            }
            match self.reader.push(b) {
                Some(ReadResult::Packet(raw)) => {
                    // Send-Init har alltid kontrolltyp 1.
                    let chkt = if self.state == State::WaitInit || raw.ptype() == b'S' {
                        1
                    } else {
                        self.neg.chkt
                    };
                    match raw
                        .verify(chkt)
                        .or_else(|| raw.verify(1).filter(|p| p.ptype == b'E'))
                    {
                        Some(p) => self.handle(p),
                        None => self.nak(),
                    }
                }
                Some(ReadResult::Bad) => self.nak(),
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
        self.abort_current();
        self.send_error("avbruten av användaren");
        self.events
            .push_back(TransferEvent::Cancelled { by_remote: false });
        self.state = State::Done;
    }

    /// Anropas när motparten varit tyst för länge: skickar NAK för det
    /// förväntade paketet.
    pub fn on_timeout(&mut self) {
        if self.state == State::Done {
            return;
        }
        self.reader.reset();
        self.nak();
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

    fn nak(&mut self) {
        self.retries += 1;
        if self.retries > self.config.max_retries {
            self.fail("för många fel eller timeouts");
            return;
        }
        let chkt = if self.state == State::WaitInit {
            1
        } else {
            self.neg.chkt
        };
        let p = self.neg.packet(self.seq, b'N', &[], chkt);
        self.out.extend_from_slice(&p);
    }

    fn ack(&mut self, data: &[u8]) {
        let p = self.neg.packet(self.seq, b'Y', data, self.neg.chkt);
        self.out.extend_from_slice(&p);
        self.last_ack = p;
        self.seq = (self.seq + 1) & 63;
        self.retries = 0;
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
        self.abort_current();
        self.send_error(&msg);
        self.events.push_back(TransferEvent::Error(msg));
        self.state = State::Done;
    }

    fn abort_current(&mut self) {
        if let Some(cur) = self.current.take()
            && let Some(w) = cur.writer
        {
            self.sink.abort(&cur.info, w);
        }
    }

    fn handle(&mut self, p: Packet) {
        if p.ptype == b'E' {
            let msg = String::from_utf8_lossy(&self.neg.decode_data(&p.data)).into_owned();
            self.abort_current();
            self.events
                .push_back(TransferEvent::Error(format!("motparten avbröt: {msg}")));
            self.state = State::Done;
            return;
        }
        if self.state == State::WaitInit {
            if p.ptype == b'S' {
                let peer = InitParams::parse(&p.data);
                // Svara med sändarens kontrolltyp om den inte är starkare än
                // vår inställning; annars '1' (olika svar ger typ 1).
                let mut mine = self.mine.clone();
                mine.chkt = if (b'1'..=self.mine.chkt).contains(&peer.chkt) {
                    peer.chkt
                } else {
                    b'1'
                };
                let neg = Negotiated::new(&mine, &peer);
                self.seq = p.seq;
                // ACK:en på Send-Init skickas med kontrolltyp 1.
                let pkt = neg.packet(self.seq, b'Y', &mine.encode(), 1);
                self.out.extend_from_slice(&pkt);
                self.last_ack = pkt;
                self.seq = (self.seq + 1) & 63;
                self.retries = 0;
                self.neg = neg;
                self.state = State::WaitFile;
            }
            return;
        }
        if p.seq != self.seq {
            if p.seq == self.seq.wrapping_sub(1) & 63 {
                // Dubblett: sändaren missade vår ACK.
                let a = self.last_ack.clone();
                self.out.extend_from_slice(&a);
            } else {
                self.nak();
            }
            return;
        }
        match (self.state, p.ptype) {
            (State::WaitFile, b'F') => {
                let mut name = String::from_utf8_lossy(&self.neg.decode_data(&p.data)).into_owned();
                if self.config.lowercase_names && !name.chars().any(char::is_lowercase) {
                    name = name.to_lowercase();
                }
                self.current = Some(Current {
                    info: FileInfo {
                        name,
                        ..Default::default()
                    },
                    writer: None,
                    opened: false,
                    received: 0,
                });
                self.state = State::InFile;
                self.ack(&[]);
            }
            (State::WaitFile, b'B') => {
                self.ack(&[]);
                self.events.push_back(TransferEvent::Finished);
                self.state = State::Done;
            }
            (State::InFile, b'A') => {
                if let Some(cur) = self.current.as_mut()
                    && let Some(size) = parse_attributes(&p.data)
                {
                    cur.info.size = Some(size);
                }
                self.ack(b"Y");
            }
            (State::InFile, b'D') => {
                self.open_current();
                if self.state == State::Done {
                    return;
                }
                let data = self.neg.decode_data(&p.data);
                let Some(cur) = self.current.as_mut() else {
                    self.ack(&[]);
                    return;
                };
                let Some(w) = cur.writer.as_mut() else {
                    // Filen hoppas över: be sändaren avbryta den.
                    self.ack(b"X");
                    return;
                };
                if let Err(e) = w.write_all(&data) {
                    let name = cur.info.name.clone();
                    self.fail(format!("skrivfel i {name}: {e}"));
                    return;
                }
                cur.received += data.len() as u64;
                let (name, bytes, total) = (cur.info.name.clone(), cur.received, cur.info.size);
                self.events
                    .push_back(TransferEvent::Progress { name, bytes, total });
                self.ack(&[]);
            }
            (State::InFile, b'Z') => {
                let discard = p.data.first() == Some(&b'D');
                if !discard {
                    // Tom fil: öppna den även om inga D-paket kom.
                    self.open_current();
                    if self.state == State::Done {
                        return;
                    }
                }
                if let Some(cur) = self.current.take() {
                    let Current {
                        info,
                        writer,
                        received,
                        ..
                    } = cur;
                    match writer {
                        Some(w) if !discard => {
                            if let Err(e) = self.sink.finish(&info, w) {
                                self.fail(format!("kunde inte spara {}: {e}", info.name));
                                return;
                            }
                            self.events.push_back(TransferEvent::FileCompleted {
                                name: info.name,
                                bytes: received,
                            });
                        }
                        Some(w) => {
                            self.sink.abort(&info, w);
                            self.events
                                .push_back(TransferEvent::FileSkipped { name: info.name });
                        }
                        None => {}
                    }
                }
                self.state = State::WaitFile;
                self.ack(&[]);
            }
            (_, b'X') => self.fail("X-paket (textvisning) stöds inte"),
            (_, b'S' | b'Y' | b'N') => {}
            (_, t) => self.fail(format!("oväntat paket '{}'", t as char)),
        }
    }

    /// Öppnar aktuell fil i sinken (en gång), när storleken från A är känd.
    fn open_current(&mut self) {
        let Some(cur) = self.current.as_mut() else {
            return;
        };
        if cur.opened {
            return;
        }
        cur.opened = true;
        match self.sink.open(&cur.info) {
            Ok(Some(w)) => {
                cur.writer = Some(w);
                self.events.push_back(TransferEvent::FileStarted {
                    name: cur.info.name.clone(),
                    size: cur.info.size,
                    offset: 0,
                });
            }
            Ok(None) => {
                self.events.push_back(TransferEvent::FileSkipped {
                    name: cur.info.name.clone(),
                });
            }
            Err(e) => {
                let name = cur.info.name.clone();
                self.events.push_back(TransferEvent::Error(format!(
                    "kunde inte skapa {name}: {e}"
                )));
                self.events.push_back(TransferEvent::FileSkipped { name });
            }
        }
    }
}
