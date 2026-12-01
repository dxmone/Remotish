//! Gemensamt stöd för integrationstesterna mot riktiga binärer i en
//! Docker-container (`docker exec -i <container> sh -c ...` med rör).

#![allow(dead_code)]

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use remotish_transfer::kermit::{KermitReceiver, KermitSender};
use remotish_transfer::xymodem::{XymodemReceiver, XymodemSender};
use remotish_transfer::{ReceiveSink, TransferEvent};
use sha2::{Digest, Sha256};

/// Containern från `REMOTISH_TEST_ZMODEM_CONTAINER`, eller `None` (hoppa över).
/// Saknas variabeln men `REMOTISH_REQUIRE_INTEGRATION` är satt, fallerar testet.
pub fn container() -> Option<String> {
    match std::env::var("REMOTISH_TEST_ZMODEM_CONTAINER") {
        Ok(c) if !c.is_empty() => Some(c),
        _ => {
            if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
                panic!(
                    "REMOTISH_TEST_ZMODEM_CONTAINER saknas men REMOTISH_REQUIRE_INTEGRATION är satt"
                );
            }
            eprintln!("hoppar över: REMOTISH_TEST_ZMODEM_CONTAINER är inte satt");
            None
        }
    }
}

pub fn docker_sh(container: &str, script: &str) -> Vec<u8> {
    let out = Command::new("docker")
        .args(["exec", container, "sh", "-c", script])
        .output()
        .expect("kunde inte köra docker");
    assert!(
        out.status.success(),
        "docker exec misslyckades: {script}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Skriver `data` till en fil i containern via stdin.
pub fn docker_write(container: &str, path: &str, data: &[u8]) {
    let mut child = Command::new("docker")
        .args([
            "exec",
            "-i",
            container,
            "sh",
            "-c",
            &format!("cat > {path}"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("kunde inte starta docker exec");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(data)
        .expect("skrivfel");
    assert!(child.wait().expect("wait").success());
}

pub fn require_tools(container: &str, tools: &[&str]) {
    for t in tools {
        let out = docker_sh(container, &format!("command -v {t} || echo SAKNAS"));
        assert!(
            !String::from_utf8_lossy(&out).contains("SAKNAS"),
            "{t} saknas i containern {container}"
        );
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn remote_sha(container: &str, path: &str) -> String {
    String::from_utf8_lossy(&docker_sh(
        container,
        &format!("sha256sum {path} | cut -d' ' -f1"),
    ))
    .trim()
    .to_string()
}

pub fn unique_dir(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("/tmp/remotish-{tag}-{}-{nanos}", std::process::id())
}

/// Pseudoslumpdata med alla bytevärden; sista byten är aldrig SUB (0x1A).
pub fn pseudo_random(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    let mut v: Vec<u8> = (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 11) as u8
        })
        .collect();
    if let Some(last) = v.last_mut()
        && *last == 0x1A
    {
        *last = 0x1B;
    }
    v
}

/// Ett `docker exec -i`-barn med stdout uppdelat i block via en kanal.
pub struct Remote {
    child: Child,
    stdin: Option<ChildStdin>,
    pub rx: mpsc::Receiver<Vec<u8>>,
}

impl Remote {
    pub fn spawn(container: &str, script: &str) -> Self {
        let mut child = Command::new("docker")
            .args(["exec", "-i", container, "sh", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("kunde inte starta docker exec");
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().expect("stdout saknas");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self { child, stdin, rx }
    }

    pub fn write(&mut self, data: &[u8]) {
        if let Some(stdin) = self.stdin.as_mut() {
            // Processen kan redan ha avslutats efter sista kvittensen.
            let _ = stdin.write_all(data).and_then(|()| stdin.flush());
        }
    }

    /// Väntar tills fjärrsidan skrivit något (t.ex. en banner) och lite till.
    pub fn wait_for_output(&mut self, settle: Duration) -> Vec<u8> {
        let first = self
            .rx
            .recv_timeout(Duration::from_secs(20))
            .expect("fjärrsidan skrev inget");
        thread::sleep(settle);
        let mut all = first;
        while let Ok(more) = self.rx.try_recv() {
            all.extend(more);
        }
        all
    }

    pub fn finish(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    assert!(status.success(), "fjärrprocessen avslutades med {status}");
                    return;
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = self.child.kill();
                    panic!("fjärrprocessen avslutades inte");
                }
            }
        }
    }
}

/// Gemensamt gränssnitt för maskinerna, så att en drivloop räcker.
pub trait Engine {
    fn feed(&mut self, data: &[u8]) -> usize;
    fn poll_transmit(&mut self) -> Option<Vec<u8>>;
    fn poll_event(&mut self) -> Option<TransferEvent>;
    fn on_timeout(&mut self);
    fn is_finished(&self) -> bool;
}

macro_rules! impl_engine {
    ($t:ty $(, $g:ident)?) => {
        impl$(<$g: ReceiveSink>)? Engine for $t {
            fn feed(&mut self, data: &[u8]) -> usize {
                <$t>::feed(self, data)
            }
            fn poll_transmit(&mut self) -> Option<Vec<u8>> {
                <$t>::poll_transmit(self)
            }
            fn poll_event(&mut self) -> Option<TransferEvent> {
                <$t>::poll_event(self)
            }
            fn on_timeout(&mut self) {
                <$t>::on_timeout(self)
            }
            fn is_finished(&self) -> bool {
                <$t>::is_finished(self)
            }
        }
    };
}

impl_engine!(XymodemSender);
impl_engine!(XymodemReceiver<S>, S);
impl_engine!(KermitSender);
impl_engine!(KermitReceiver<S>, S);

/// Kör en maskin mot fjärrprocessen tills den är klar. `silence` är hur länge
/// motparten får vara tyst innan `on_timeout` anropas.
pub fn drive(
    remote: &mut Remote,
    engine: &mut impl Engine,
    silence: Duration,
) -> Vec<TransferEvent> {
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut last_activity = Instant::now();
    while Instant::now() < deadline {
        while let Some(out) = engine.poll_transmit() {
            remote.write(&out);
        }
        while let Some(e) = engine.poll_event() {
            events.push(e);
        }
        if engine.is_finished() {
            break;
        }
        match remote.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                last_activity = Instant::now();
                engine.feed(&chunk);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last_activity.elapsed() > silence {
                    engine.on_timeout();
                    last_activity = Instant::now();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Processen är borta: ge maskinen en sista chans att avsluta.
                while let Some(out) = engine.poll_transmit() {
                    remote.write(&out);
                }
                while let Some(e) = engine.poll_event() {
                    events.push(e);
                }
                break;
            }
        }
    }
    assert!(
        engine.is_finished(),
        "överföringen blev inte klar: {events:?}"
    );
    events
}
