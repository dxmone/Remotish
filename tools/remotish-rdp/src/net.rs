//! Transport: en läståd för TCP och en för stdin matar en gemensam kanal.
//!
//! Huvudtråden äger `PumpSock`, som ser ut som en vanlig `Read + Write`-ström för rustls och
//! IronRDP:s `Framed`. Läsningar plockar nätverksdata ur kanalen; indatahändelser som dyker
//! upp på vägen läggs i en kö. I icke-blockerande läge returnerar läsningen `WouldBlock`
//! när inget nätverksdata finns, vilket både rustls och `Framed` hanterar utan att tappa
//! halvlästa poster/PDU:er (de buffrar internt och försöker igen vid nästa anrop).
//! På så vis behövs ingen socket-timeout och indata levereras direkt.

use std::collections::VecDeque;
use std::io::{self, BufRead, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::Duration;

use crate::protocol::{self, InputEvent};

/// Händelser till huvudtråden.
pub enum Event {
    Net(Vec<u8>),
    NetClosed(Option<String>),
    Input(InputEvent),
    /// Stdin stängdes eller innehöll skräp; behandlas som Close.
    InputEnded(Option<String>),
}

/// Startar trådläsaren för stdin (efter att konfigurationsraden lästs).
pub fn spawn_stdin_reader<R: BufRead + Send + 'static>(mut reader: R, tx: Sender<Event>) {
    std::thread::spawn(move || {
        loop {
            match protocol::read_frame(&mut reader, protocol::MAX_INPUT_PAYLOAD) {
                Ok(Some((kind, payload))) => match protocol::decode_input(kind, &payload) {
                    Ok(ev) => {
                        let close = ev == InputEvent::Close;
                        if tx.send(Event::Input(ev)).is_err() || close {
                            return;
                        }
                    }
                    // Okänd/trasig men korrekt inramad indata: logga och fortsätt.
                    Err(e) => eprintln!("remotish-rdp: ignorerar indata: {e}"),
                },
                Ok(None) => {
                    let _ = tx.send(Event::InputEnded(None));
                    return;
                }
                Err(e) => {
                    let _ = tx.send(Event::InputEnded(Some(format!("Fel vid läsning av stdin: {e}"))));
                    return;
                }
            }
        }
    });
}

/// Startar trådläsaren för TCP-socketen.
pub fn spawn_tcp_reader(mut stream: TcpStream, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => {
                    let _ = tx.send(Event::NetClosed(None));
                    return;
                }
                Ok(n) => {
                    if tx.send(Event::Net(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = tx.send(Event::NetClosed(Some(e.to_string())));
                    return;
                }
            }
        }
    });
}

/// Fel som markerar att användaren avbröt under anslutningen.
pub const ABORTED_MSG: &str = "avbrutet av användaren";

pub struct PumpSock {
    // Mutex enbart för att `Framed` kräver `Sync`; bara huvudtråden låser.
    rx: Mutex<Receiver<Event>>,
    tcp: TcpStream,
    net: Vec<u8>,
    net_pos: usize,
    /// `Some(None)` = ren EOF, `Some(Some(fel))` = nätverksfel.
    net_end: Option<Option<String>>,
    inputs: VecDeque<InputEvent>,
    /// Användaren har begärt att avsluta (Close eller stängd stdin).
    pub close_requested: bool,
    /// Blockerande läge (anslutningsfasen) eller icke-blockerande (aktiv fas).
    pub blocking: bool,
    /// Maximal väntan per läsning i blockerande läge.
    pub blocking_timeout: Duration,
}

impl PumpSock {
    pub fn new(rx: Receiver<Event>, tcp: TcpStream) -> Self {
        Self {
            rx: Mutex::new(rx),
            tcp,
            net: Vec::new(),
            net_pos: 0,
            net_end: None,
            inputs: VecDeque::new(),
            close_requested: false,
            blocking: true,
            blocking_timeout: Duration::from_secs(30),
        }
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Event, RecvTimeoutError> {
        match self.rx.lock() {
            Ok(rx) => rx.recv_timeout(timeout),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        }
    }

    fn try_recv(&self) -> Result<Event, TryRecvError> {
        match self.rx.lock() {
            Ok(rx) => rx.try_recv(),
            Err(_) => Err(TryRecvError::Disconnected),
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Net(data) => {
                if self.net_pos >= self.net.len() {
                    self.net = data;
                    self.net_pos = 0;
                } else {
                    // Släng redan konsumerade byte innan vi lägger till nya.
                    self.net.drain(..self.net_pos);
                    self.net_pos = 0;
                    self.net.extend_from_slice(&data);
                }
            }
            Event::NetClosed(err) => self.net_end = Some(err),
            Event::Input(InputEvent::Close) => {
                self.close_requested = true;
                self.inputs.push_back(InputEvent::Close);
            }
            Event::Input(ev) => self.inputs.push_back(ev),
            Event::InputEnded(err) => {
                if let Some(err) = err {
                    eprintln!("remotish-rdp: {err}");
                }
                self.close_requested = true;
                self.inputs.push_back(InputEvent::Close);
            }
        }
    }

    /// Väntar högst `timeout` på nästa händelse. Returnerar `true` om något kom.
    pub fn wait(&mut self, timeout: Duration) -> bool {
        match self.recv_timeout(timeout) {
            Ok(ev) => {
                self.handle(ev);
                // Ta även hand om allt som redan ligger i kön.
                while let Ok(ev) = self.try_recv() {
                    self.handle(ev);
                }
                true
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => {
                if self.net_end.is_none() {
                    self.net_end = Some(None);
                }
                true
            }
        }
    }

    pub fn take_inputs(&mut self) -> Vec<InputEvent> {
        self.inputs.drain(..).collect()
    }

    pub fn has_net_data(&self) -> bool {
        self.net_pos < self.net.len() || self.net_end.is_some()
    }

    pub fn shutdown(&self) {
        let _ = self.tcp.shutdown(Shutdown::Both);
    }
}

impl Read for PumpSock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.net_pos < self.net.len() {
                let n = buf.len().min(self.net.len() - self.net_pos);
                buf[..n].copy_from_slice(&self.net[self.net_pos..self.net_pos + n]);
                self.net_pos += n;
                return Ok(n);
            }
            if let Some(end) = &self.net_end {
                return match end {
                    None => Ok(0),
                    Some(e) => Err(io::Error::new(io::ErrorKind::ConnectionReset, e.clone())),
                };
            }
            if self.blocking {
                if self.close_requested {
                    return Err(io::Error::new(io::ErrorKind::ConnectionAborted, ABORTED_MSG));
                }
                match self.recv_timeout(self.blocking_timeout) {
                    Ok(ev) => self.handle(ev),
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "servern svarade inte inom tidsgränsen",
                        ));
                    }
                    Err(RecvTimeoutError::Disconnected) => self.net_end = Some(None),
                }
            } else {
                match self.try_recv() {
                    Ok(ev) => self.handle(ev),
                    Err(TryRecvError::Empty) => return Err(io::ErrorKind::WouldBlock.into()),
                    Err(TryRecvError::Disconnected) => self.net_end = Some(None),
                }
            }
        }
    }
}

impl Write for PumpSock {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::mpsc;

    use super::*;

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let a = TcpStream::connect(l.local_addr().expect("addr")).expect("connect");
        let (b, _) = l.accept().expect("accept");
        (a, b)
    }

    #[test]
    fn nonblocking_read_keeps_partial_data_and_queues_input() {
        let (a, _b) = pair();
        let (tx, rx) = mpsc::channel();
        let mut sock = PumpSock::new(rx, a);
        sock.blocking = false;

        let mut buf = [0u8; 4];
        assert_eq!(sock.read(&mut buf).map_err(|e| e.kind()), Err(io::ErrorKind::WouldBlock));

        tx.send(Event::Net(vec![1, 2, 3, 4, 5, 6])).expect("send");
        tx.send(Event::Input(InputEvent::MouseMove { x: 1, y: 2 })).expect("send");
        assert_eq!(sock.read(&mut buf).expect("read"), 4);
        assert_eq!(buf, [1, 2, 3, 4]);
        assert_eq!(sock.read(&mut buf).expect("read"), 2);
        assert_eq!(&buf[..2], &[5, 6]);
        assert_eq!(sock.read(&mut buf).map_err(|e| e.kind()), Err(io::ErrorKind::WouldBlock));
        assert_eq!(sock.take_inputs(), vec![InputEvent::MouseMove { x: 1, y: 2 }]);

        tx.send(Event::NetClosed(None)).expect("send");
        assert_eq!(sock.read(&mut buf).expect("eof"), 0);
    }

    #[test]
    fn blocking_read_aborts_on_close() {
        let (a, _b) = pair();
        let (tx, rx) = mpsc::channel();
        let mut sock = PumpSock::new(rx, a);
        tx.send(Event::Input(InputEvent::Close)).expect("send");
        let mut buf = [0u8; 4];
        let err = sock.read(&mut buf).expect_err("ska avbrytas");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
        assert!(sock.close_requested);
    }
}
