//! Integrationstester mot riktiga lrzsz-binärer (`sz`/`rz`) i en Docker-container.
//!
//! Transporten är `docker exec -i <container> ...` med stdin/stdout som rör,
//! precis som en SSH-kanal fast utan SSH.
//!
//! Körs bara om `REMOTISH_TEST_ZMODEM_CONTAINER` är satt till containerns namn.
//! Om variabeln saknas men `REMOTISH_REQUIRE_INTEGRATION` är satt, fallerar testet.

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use remotish_transfer::zmodem::{
    Direction, MemorySink, OutgoingFile, ReceiverConfig, SenderConfig, ZmodemDetector, ZmodemEvent,
    ZmodemReceiver, ZmodemSender,
};
use sha2::{Digest, Sha256};

const FILE_SIZE: usize = 200 * 1024;

fn container() -> Option<String> {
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

fn docker_sh(container: &str, script: &str) -> Vec<u8> {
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

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn unique_dir(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("/tmp/remotish-zm-{tag}-{}-{nanos}", std::process::id())
}

fn require_lrzsz(container: &str) {
    let out = docker_sh(container, "command -v sz && command -v rz || echo SAKNAS");
    assert!(
        !String::from_utf8_lossy(&out).contains("SAKNAS"),
        "lrzsz (sz/rz) saknas i containern {container}"
    );
}

/// Ett `docker exec -i`-barn med stdout uppdelat i block via en kanal.
struct Remote {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<Vec<u8>>,
}

impl Remote {
    fn spawn(container: &str, script: &str) -> Self {
        let mut child = Command::new("docker")
            .args(["exec", "-i", container, "sh", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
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

    fn write(&mut self, data: &[u8]) {
        if let Some(stdin) = self.stdin.as_mut() {
            stdin.write_all(data).expect("skrivfel mot docker exec");
            stdin.flush().expect("flush mot docker exec");
        }
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(15);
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

#[test]
fn receive_from_real_sz_crc32() {
    receive_from_sz(ReceiverConfig::default(), "crc32");
}

#[test]
fn receive_from_real_sz_crc16() {
    receive_from_sz(
        ReceiverConfig {
            use_crc32: false,
            ..Default::default()
        },
        "crc16",
    );
}

fn receive_from_sz(config: ReceiverConfig, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_lrzsz(&container);
    let dir = unique_dir(tag);
    docker_sh(
        &container,
        &format!("mkdir -p {dir} && head -c {FILE_SIZE} /dev/urandom > {dir}/fran-sz.bin"),
    );
    let expected = docker_sh(&container, &format!("cat {dir}/fran-sz.bin"));
    assert_eq!(expected.len(), FILE_SIZE);

    let mut remote = Remote::spawn(&container, &format!("cd {dir} && exec sz -b fran-sz.bin"));
    let mut detector = ZmodemDetector::new();
    let mut rx: Option<ZmodemReceiver<MemorySink>> = None;
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last_activity = Instant::now();

    while Instant::now() < deadline {
        match remote.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                last_activity = Instant::now();
                match rx.as_mut() {
                    None => {
                        // Som i appen: leta efter ZRQINIT i terminalströmmen.
                        if let Some(det) = detector.scan(&chunk) {
                            assert_eq!(det.direction, Direction::Receive);
                            let mut r = ZmodemReceiver::new(MemorySink::default(), config.clone());
                            r.feed(&det.replay);
                            r.feed(&chunk[det.offset..]);
                            rx = Some(r);
                        }
                    }
                    Some(r) => {
                        r.feed(&chunk);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(r) = rx.as_mut()
                    && last_activity.elapsed() > Duration::from_secs(5)
                {
                    r.on_timeout();
                    last_activity = Instant::now();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Some(r) = rx.as_mut() {
            while let Some(out) = r.poll_transmit() {
                remote.write(&out);
            }
            while let Some(e) = r.poll_event() {
                events.push(e);
            }
            if r.is_finished() {
                break;
            }
        }
    }
    let rx = rx.expect("ingen ZMODEM-start upptäcktes");
    assert!(rx.is_finished(), "mottagningen blev inte klar: {events:?}");
    remote.finish();
    assert!(events.contains(&ZmodemEvent::Finished), "{events:?}");
    let sink = rx.into_sink();
    assert_eq!(sink.files.len(), 1);
    assert_eq!(sink.files[0].0.name, "fran-sz.bin");
    assert_eq!(sink.files[0].0.size, Some(FILE_SIZE as u64));
    assert_eq!(sink.files[0].1.len(), expected.len());
    assert!(sink.files[0].1 == expected, "innehållet skiljer sig");
    docker_sh(&container, &format!("rm -rf {dir}"));
}

#[test]
fn send_to_real_rz() {
    send_to_rz("rz -b -y", "rz");
}

#[test]
fn send_to_real_rz_escape_all() {
    // `rz -e` begär ESCCTL: alla styrtecken ska escapas.
    send_to_rz("rz -b -y -e", "rz-e");
}

fn send_to_rz(cmd: &str, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_lrzsz(&container);
    let dir = unique_dir(tag);
    docker_sh(&container, &format!("mkdir -p {dir}"));

    // Pseudoslumpdata som innehåller alla bytevärden, även ZDLE/XON/XOFF.
    let mut x: u32 = 0x1234_5678;
    let data: Vec<u8> = (0..FILE_SIZE)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 11) as u8
        })
        .collect();
    let local_sha = sha256_hex(&data);

    let mut remote = Remote::spawn(&container, &format!("cd {dir} && exec {cmd}"));
    let mut detector = ZmodemDetector::new();
    let mut tx: Option<ZmodemSender> = None;
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last_activity = Instant::now();

    while Instant::now() < deadline {
        // Skicka så mycket som möjligt innan vi tittar efter svar.
        if let Some(t) = tx.as_mut() {
            while let Some(out) = t.poll_transmit() {
                remote.write(&out);
                // Läs in eventuella svar (t.ex. ZRPOS) utan att blockera.
                while let Ok(chunk) = remote.rx.try_recv() {
                    t.feed(&chunk);
                }
            }
            while let Some(e) = t.poll_event() {
                events.push(e);
            }
            if t.is_finished() {
                break;
            }
        }
        match remote.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                last_activity = Instant::now();
                match tx.as_mut() {
                    None => {
                        if let Some(det) = detector.scan(&chunk) {
                            assert_eq!(det.direction, Direction::Send);
                            let mut t = ZmodemSender::new(
                                vec![OutgoingFile::from_bytes("till-rz.bin", data.clone())],
                                SenderConfig::default(),
                            );
                            t.feed(&det.replay);
                            t.feed(&chunk[det.offset..]);
                            tx = Some(t);
                        }
                    }
                    Some(t) => {
                        t.feed(&chunk);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(t) = tx.as_mut()
                    && last_activity.elapsed() > Duration::from_secs(5)
                {
                    t.on_timeout();
                    last_activity = Instant::now();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let tx = tx.expect("ingen ZRINIT från rz upptäcktes");
    assert!(tx.is_finished(), "sändningen blev inte klar: {events:?}");
    assert!(events.contains(&ZmodemEvent::Finished), "{events:?}");
    remote.finish();

    let remote_sha = String::from_utf8_lossy(&docker_sh(
        &container,
        &format!("sha256sum {dir}/till-rz.bin | cut -d' ' -f1"),
    ))
    .trim()
    .to_string();
    assert_eq!(remote_sha, local_sha, "sha256 skiljer sig");
    let size = String::from_utf8_lossy(&docker_sh(
        &container,
        &format!("wc -c < {dir}/till-rz.bin"),
    ))
    .trim()
    .to_string();
    assert_eq!(size, FILE_SIZE.to_string());
    docker_sh(&container, &format!("rm -rf {dir}"));
}
