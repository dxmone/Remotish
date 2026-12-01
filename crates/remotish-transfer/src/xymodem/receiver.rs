//! XMODEM/YMODEM-mottagare (motsvarar `rx`/`rb`). Används när fjärrsidan kör
//! `sx`/`sb`.

use std::collections::VecDeque;
use std::io::Write;

use super::{
    ACK, CAN, CANCEL_SEQUENCE, CRC_REQUEST, EOT, FileInfo, NAK, Protocol, ReceiveSink, SOH, STX,
    SUB, TransferEvent, verify_block,
};

/// Inställningar för mottagaren.
#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// `Xmodem` och `Xmodem1k` beter sig likadant vid mottagning (båda
    /// blockstorlekarna accepteras); `Ymodem` väntar på block 0.
    pub protocol: Protocol,
    /// Filnamn för XMODEM (protokollet saknar namn). Saneras av sinken.
    pub file_name: String,
    /// Starta med `C` (CRC-16). Annars NAK (checksumma) direkt.
    pub use_crc: bool,
    /// Antal `C` innan mottagaren faller tillbaka till NAK/checksumma.
    pub crc_attempts: u32,
    /// XMODEM: ta bort avslutande SUB (0x1A) i sista blocket. Används bara när
    /// storleken är okänd (YMODEM kapar efter storleken i block 0).
    pub strip_padding: bool,
    /// Antal timeouts/fel i rad innan sessionen avbryts.
    pub max_retries: u32,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            protocol: Protocol::Xmodem,
            file_name: "xmodem.bin".into(),
            use_crc: true,
            crc_attempts: 3,
            strip_padding: true,
            max_retries: 10,
        }
    }
}

impl ReceiverConfig {
    /// XMODEM-mottagning till `file_name`.
    pub fn xmodem(file_name: impl Into<String>) -> Self {
        Self {
            file_name: file_name.into(),
            ..Default::default()
        }
    }

    /// YMODEM-mottagning (namn kommer från sändaren).
    pub fn ymodem() -> Self {
        Self {
            protocol: Protocol::Ymodem,
            ..Default::default()
        }
    }
}

#[derive(Debug)]
enum Parse {
    /// Väntar på SOH/STX/EOT/CAN.
    Idle,
    /// Samlar `nr ~nr data kontroll` för ett block med `size` databytes.
    Block { size: usize, buf: Vec<u8> },
}

struct Current<W> {
    info: FileInfo,
    /// `None` = filen hoppas över (datat kastas).
    writer: Option<W>,
    received: u64,
    /// XMODEM: senaste blocket hålls kvar så att utfyllnaden kan tas bort vid EOT.
    held: Vec<u8>,
}

/// XMODEM/YMODEM-mottagare som skriver filer till en [`ReceiveSink`].
pub struct XymodemReceiver<S: ReceiveSink> {
    sink: S,
    config: ReceiverConfig,
    parse: Parse,
    crc: bool,
    /// Inget block har tagits emot ännu i sessionen (CRC-läget är inte låst).
    first_block: bool,
    /// Nästa block är det första efter ett `C` (start, efter block 0, efter EOT).
    awaiting_start: bool,
    /// YMODEM: nästa block ska vara block 0.
    expect_header: bool,
    expected: u8,
    eot_seen: bool,
    current: Option<Current<S::Writer>>,
    out: Vec<u8>,
    events: VecDeque<TransferEvent>,
    retries: u32,
    start_attempts: u32,
    can_run: u8,
    done: bool,
}

impl<S: ReceiveSink> XymodemReceiver<S> {
    pub fn new(sink: S, config: ReceiverConfig) -> Self {
        let batch = config.protocol.is_batch();
        let crc = config.use_crc;
        Self {
            sink,
            config,
            parse: Parse::Idle,
            crc,
            first_block: true,
            awaiting_start: true,
            expect_header: batch,
            expected: if batch { 0 } else { 1 },
            eot_seen: false,
            current: None,
            out: Vec::new(),
            events: VecDeque::new(),
            retries: 0,
            start_attempts: 0,
            can_run: 0,
            done: false,
        }
    }

    /// Skickar `C` (eller NAK i checksummeläge) för att starta sändaren.
    pub fn start(&mut self) {
        self.send_start();
    }

    /// Matar in bytes från sessionen. Returnerar antal förbrukade bytes; är
    /// det färre än `input.len()` är sessionen slut och resten hör till terminalen.
    pub fn feed(&mut self, input: &[u8]) -> usize {
        for (i, &b) in input.iter().enumerate() {
            if self.done {
                return i;
            }
            self.handle_byte(b);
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
        self.done
    }

    /// Avbryter sessionen lokalt och skickar CAN-sekvensen.
    pub fn cancel(&mut self) {
        if self.done {
            return;
        }
        self.abort_current();
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events
            .push_back(TransferEvent::Cancelled { by_remote: false });
        self.done = true;
    }

    /// Anropas när motparten varit tyst för länge: skickar `C`/NAK igen och
    /// faller efter `crc_attempts` försök tillbaka till checksumma.
    pub fn on_timeout(&mut self) {
        if self.done {
            return;
        }
        self.retries += 1;
        if self.retries > self.config.max_retries {
            self.fail("för många timeouts");
            return;
        }
        // Halvfärdigt block kastas; sändaren skickar om efter NAK.
        self.parse = Parse::Idle;
        if self.awaiting_start {
            self.send_start();
        } else {
            self.out.push(NAK);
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

    fn send_start(&mut self) {
        if self.first_block && self.crc {
            self.start_attempts += 1;
            if self.start_attempts > self.config.crc_attempts.max(1) {
                self.crc = false;
            }
        }
        self.out.push(if self.crc { CRC_REQUEST } else { NAK });
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.abort_current();
        self.out.extend_from_slice(&CANCEL_SEQUENCE);
        self.events.push_back(TransferEvent::Error(msg.into()));
        self.done = true;
    }

    fn abort_current(&mut self) {
        if let Some(cur) = self.current.take()
            && let Some(w) = cur.writer
        {
            self.sink.abort(&cur.info, w);
        }
    }

    fn handle_byte(&mut self, b: u8) {
        match &mut self.parse {
            Parse::Idle => {
                if b == CAN {
                    self.can_run += 1;
                    if self.can_run >= 2 {
                        self.abort_current();
                        self.events
                            .push_back(TransferEvent::Cancelled { by_remote: true });
                        self.done = true;
                    }
                    return;
                }
                self.can_run = 0;
                match b {
                    SOH => {
                        self.parse = Parse::Block {
                            size: 128,
                            buf: Vec::with_capacity(133),
                        }
                    }
                    STX => {
                        self.parse = Parse::Block {
                            size: 1024,
                            buf: Vec::with_capacity(1029),
                        }
                    }
                    EOT => self.handle_eot(),
                    // Brus mellan block ignoreras.
                    _ => {}
                }
            }
            Parse::Block { size, buf } => {
                buf.push(b);
                let need = 2 + *size + if self.crc { 2 } else { 1 };
                if buf.len() >= need {
                    let buf = std::mem::take(buf);
                    self.parse = Parse::Idle;
                    self.handle_block(buf);
                }
            }
        }
    }

    fn nak(&mut self) {
        self.retries += 1;
        if self.retries > self.config.max_retries {
            self.fail("för många felaktiga block");
            return;
        }
        // I början av en fil betyder NAK "checksumma" för vissa sändare.
        if self.awaiting_start && self.crc {
            self.out.push(CRC_REQUEST);
        } else {
            self.out.push(NAK);
        }
    }

    fn handle_block(&mut self, buf: Vec<u8>) {
        let (blk, cblk) = (buf[0], buf[1]);
        let size = buf.len() - 2 - if self.crc { 2 } else { 1 };
        let payload = &buf[2..2 + size];
        if blk != !cblk || !verify_block(payload, &buf[2 + size..]) {
            self.nak();
            return;
        }
        self.eot_seen = false;
        if blk != self.expected {
            if blk == self.expected.wrapping_sub(1) && !self.first_block {
                // Dubblett: sändaren missade vår ACK.
                self.out.push(ACK);
                if self.expected == 1 && self.config.protocol.is_batch() && self.awaiting_start {
                    self.out.push(CRC_REQUEST);
                }
                return;
            }
            self.fail(format!(
                "fel blocknummer {blk} (väntade {}), synkroniseringen förlorad",
                self.expected
            ));
            return;
        }
        self.first_block = false;
        self.retries = 0;
        let payload = payload.to_vec();
        if self.expect_header {
            self.handle_header(&payload);
        } else {
            self.handle_data(payload);
        }
    }

    /// YMODEM block 0: filinformation eller (tomt namn) slut på batchen.
    fn handle_header(&mut self, payload: &[u8]) {
        if payload.first().copied().unwrap_or(0) == 0 {
            self.out.push(ACK);
            self.events.push_back(TransferEvent::Finished);
            self.done = true;
            return;
        }
        let info = match FileInfo::parse(payload) {
            Ok(i) => i,
            Err(_) => {
                self.fail("ogiltigt block 0 (filinformation)");
                return;
            }
        };
        let writer = match self.sink.open(&info) {
            Ok(Some(w)) => {
                self.events.push_back(TransferEvent::FileStarted {
                    name: info.name.clone(),
                    size: info.size,
                    offset: 0,
                });
                Some(w)
            }
            Ok(None) => {
                // YMODEM kan inte hoppa över filer: datat tas emot och kastas.
                self.events.push_back(TransferEvent::FileSkipped {
                    name: info.name.clone(),
                });
                None
            }
            Err(e) => {
                self.events.push_back(TransferEvent::Error(format!(
                    "kunde inte skapa {}: {e}",
                    info.name
                )));
                self.events.push_back(TransferEvent::FileSkipped {
                    name: info.name.clone(),
                });
                None
            }
        };
        self.current = Some(Current {
            info,
            writer,
            received: 0,
            held: Vec::new(),
        });
        self.expect_header = false;
        self.expected = 1;
        self.awaiting_start = true;
        self.out.push(ACK);
        self.out.push(if self.crc { CRC_REQUEST } else { NAK });
    }

    /// XMODEM: öppnar filen med namnet från konfigurationen.
    fn open_xmodem_file(&mut self) {
        let info = FileInfo {
            name: self.config.file_name.clone(),
            ..Default::default()
        };
        let writer = match self.sink.open(&info) {
            Ok(Some(w)) => {
                self.events.push_back(TransferEvent::FileStarted {
                    name: info.name.clone(),
                    size: None,
                    offset: 0,
                });
                Some(w)
            }
            Ok(None) => {
                self.events.push_back(TransferEvent::FileSkipped {
                    name: info.name.clone(),
                });
                None
            }
            Err(e) => {
                self.fail(format!("kunde inte skapa {}: {e}", info.name));
                return;
            }
        };
        self.current = Some(Current {
            info,
            writer,
            received: 0,
            held: Vec::new(),
        });
    }

    fn handle_data(&mut self, payload: Vec<u8>) {
        if self.current.is_none() {
            if self.config.protocol.is_batch() {
                self.fail("datablock utan block 0");
                return;
            }
            self.open_xmodem_file();
            if self.done {
                return;
            }
        }
        let strip = self.config.strip_padding;
        let Some(cur) = self.current.as_mut() else {
            return;
        };
        let result = match cur.info.size {
            Some(size) => {
                // Känd storlek (YMODEM): kapa utfyllnaden.
                let take = (size.saturating_sub(cur.received)).min(payload.len() as u64) as usize;
                cur.received += take as u64;
                match cur.writer.as_mut() {
                    Some(w) => w.write_all(&payload[..take]),
                    None => Ok(()),
                }
            }
            None if strip => {
                // Okänd storlek: skriv föregående block, håll kvar det här.
                let prev = std::mem::replace(&mut cur.held, payload);
                cur.received += prev.len() as u64;
                match cur.writer.as_mut() {
                    Some(w) => w.write_all(&prev),
                    None => Ok(()),
                }
            }
            None => {
                cur.received += payload.len() as u64;
                match cur.writer.as_mut() {
                    Some(w) => w.write_all(&payload),
                    None => Ok(()),
                }
            }
        };
        if let Err(e) = result {
            let name = cur.info.name.clone();
            self.fail(format!("skrivfel i {name}: {e}"));
            return;
        }
        let (name, bytes, total) = (
            cur.info.name.clone(),
            cur.received + cur.held.len() as u64,
            cur.info.size,
        );
        self.events
            .push_back(TransferEvent::Progress { name, bytes, total });
        self.expected = self.expected.wrapping_add(1);
        self.awaiting_start = false;
        self.out.push(ACK);
    }

    fn handle_eot(&mut self) {
        if self.expect_header {
            // EOT där block 0 väntades: kvittera och fortsätt vänta.
            self.out.push(ACK);
            return;
        }
        if !self.eot_seen {
            // Första EOT besvaras med NAK; en äkta EOT kommer igen.
            self.eot_seen = true;
            self.out.push(NAK);
            return;
        }
        self.eot_seen = false;
        self.retries = 0;
        if self.current.is_none() && !self.config.protocol.is_batch() {
            // Tom XMODEM-fil.
            self.open_xmodem_file();
            if self.done {
                return;
            }
        }
        self.out.push(ACK);
        if let Some(mut cur) = self.current.take() {
            let mut held = std::mem::take(&mut cur.held);
            if !held.is_empty() {
                let end = held.iter().rposition(|&b| b != SUB).map_or(0, |p| p + 1);
                held.truncate(end);
                cur.received += held.len() as u64;
            }
            let Current {
                info,
                writer,
                received,
                ..
            } = cur;
            if let Some(mut w) = writer {
                let res = w.write_all(&held).and_then(|()| self.sink.finish(&info, w));
                if let Err(e) = res {
                    self.fail(format!("kunde inte spara {}: {e}", info.name));
                    return;
                }
                self.events.push_back(TransferEvent::FileCompleted {
                    name: info.name.clone(),
                    bytes: received,
                });
            }
        }
        if self.config.protocol.is_batch() {
            self.expect_header = true;
            self.expected = 0;
            self.awaiting_start = true;
            self.out.push(if self.crc { CRC_REQUEST } else { NAK });
        } else {
            self.events.push_back(TransferEvent::Finished);
            self.done = true;
        }
    }
}
