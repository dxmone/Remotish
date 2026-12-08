//! Integrationstester mot en riktig RDP-server (utvecklad mot xrdp i Docker,
//! scottyhardy/docker-remote-desktop).
//!
//! Aktiveras med `REMOTISH_TEST_RDP=värd,port,användare,lösenord`. Om variabeln saknas hoppas
//! testerna över, såvida inte `REMOTISH_REQUIRE_INTEGRATION` är satt (då fallerar de).
//! NLA-testerna använder `REMOTISH_TEST_RDP_NLA` och Display Control-testet mot en server som
//! verkligen byter storlek (xrdp 0.10) `REMOTISH_TEST_RDP_RESIZE`, i samma format.
//!
//! Testerna körs seriellt (gemensamt lås) eftersom xrdp låter en ny anslutning för samma
//! användare ta över sessionen och koppla ner den föregående.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const WIDTH: u16 = 1280;
const HEIGHT: u16 = 800;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
struct Target {
    host: String,
    port: u16,
    user: String,
    password: String,
}

fn target() -> Option<Target> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_RDP") else {
        if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
            panic!("REMOTISH_REQUIRE_INTEGRATION är satt men REMOTISH_TEST_RDP saknas");
        }
        eprintln!("REMOTISH_TEST_RDP ej satt – hoppar över RDP-integrationstest");
        return None;
    };
    let parts: Vec<&str> = spec.splitn(4, ',').collect();
    assert_eq!(parts.len(), 4, "REMOTISH_TEST_RDP ska vara värd,port,användare,lösenord");
    Some(Target {
        host: parts[0].to_owned(),
        port: parts[1].parse().expect("port"),
        user: parts[2].to_owned(),
        password: parts[3].to_owned(),
    })
}

fn temp_known_hosts(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("remotish-rdp-it-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("skapa tempkatalog");
    dir.join("rdp_known_hosts")
}

#[derive(Debug)]
enum Frame {
    Status(String),
    Connected(u16, u16),
    Rect { x: u16, y: u16, w: u16, h: u16, rgba: Vec<u8> },
    Closed(String),
    DesktopResize(u16, u16),
    Clipboard(String),
    ResizeUnsupported(u16, u16),
    /// Serverns muspekare: typ (0 standard, 1 dold, 2 bild), bildens bredd och höjd.
    Pointer(u8, u16, u16),
    Eof,
}

struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Frame>,
}

fn read_frames(mut out: impl Read, tx: mpsc::Sender<Frame>) {
    loop {
        let mut header = [0u8; 5];
        if out.read_exact(&mut header).is_err() {
            let _ = tx.send(Frame::Eof);
            return;
        }
        let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
        let mut p = vec![0u8; len];
        if out.read_exact(&mut p).is_err() {
            let _ = tx.send(Frame::Eof);
            return;
        }
        let u16_at = |i: usize| u16::from_le_bytes([p[i], p[i + 1]]);
        let frame = match header[0] {
            1 => Frame::Status(String::from_utf8(p.clone()).expect("Status ska vara UTF-8")),
            2 => {
                assert_eq!(len, 4);
                Frame::Connected(u16_at(0), u16_at(2))
            }
            3 => {
                let (x, y, w, h) = (u16_at(0), u16_at(2), u16_at(4), u16_at(6));
                assert_eq!(len, 8 + usize::from(w) * usize::from(h) * 4, "Rect-längd");
                Frame::Rect {
                    x,
                    y,
                    w,
                    h,
                    rgba: p[8..].to_vec(),
                }
            }
            4 => Frame::Closed(String::from_utf8(p.clone()).expect("Closed ska vara UTF-8")),
            5 => {
                assert_eq!(len, 4);
                Frame::DesktopResize(u16_at(0), u16_at(2))
            }
            6 => Frame::Clipboard(String::from_utf8(p.clone()).expect("Clipboard ska vara UTF-8")),
            7 => {
                assert_eq!(len, 4);
                Frame::ResizeUnsupported(u16_at(0), u16_at(2))
            }
            8 => {
                assert!(len >= 1, "Pointer saknar typ");
                if p[0] == 2 {
                    assert!(len >= 9, "Pointer-huvud");
                    let (w, h) = (u16_at(1), u16_at(3));
                    assert_eq!(len, 9 + usize::from(w) * usize::from(h) * 4, "Pointer-längd");
                    Frame::Pointer(2, w, h)
                } else {
                    assert_eq!(len, 1);
                    Frame::Pointer(p[0], 0, 0)
                }
            }
            other => panic!("okänd ramtyp {other}"),
        };
        if tx.send(frame).is_err() {
            return;
        }
    }
}

impl Helper {
    fn spawn(t: &Target, password: &str, known_hosts: &Path) -> Helper {
        Self::spawn_with(t, password, known_hosts, serde_json::json!({}))
    }

    /// Som `spawn` men med extra konfigurationsfält (t.ex. `keyboard_layout`).
    fn spawn_with(t: &Target, password: &str, known_hosts: &Path, extra: serde_json::Value) -> Helper {
        let mut child = Command::new(env!("CARGO_BIN_EXE_remotish-rdp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("starta remotish-rdp");
        let mut stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let mut config = serde_json::json!({
            "host": t.host,
            "port": t.port,
            "username": t.user,
            "domain": null,
            "password": password,
            "width": WIDTH,
            "height": HEIGHT,
            "known_hosts": known_hosts.to_str().expect("sökväg"),
        });
        if let (Some(c), Some(e)) = (config.as_object_mut(), extra.as_object()) {
            c.extend(e.clone());
        }
        stdin
            .write_all(format!("{config}\n").as_bytes())
            .expect("skriv konfiguration");
        stdin.flush().expect("flush");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || read_frames(stdout, tx));
        Helper {
            child,
            stdin: Some(stdin),
            rx,
        }
    }

    fn send(&mut self, kind: u8, payload: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin öppen");
        let mut buf = vec![kind];
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        stdin.write_all(&buf).expect("skriv indata");
        stdin.flush().expect("flush");
    }

    fn mouse_move(&mut self, x: u16, y: u16) {
        let mut p = x.to_le_bytes().to_vec();
        p.extend_from_slice(&y.to_le_bytes());
        self.send(2, &p);
    }

    fn click(&mut self, button: u8) {
        self.send(3, &[button, 1]);
        self.send(3, &[button, 0]);
    }

    fn key(&mut self, scancode: u16, extended: bool) {
        for down in [1u8, 0u8] {
            let mut p = scancode.to_le_bytes().to_vec();
            p.push(u8::from(extended));
            p.push(down);
            self.send(1, &p);
        }
    }

    fn unicode(&mut self, ch: char) {
        for down in [1u8, 0u8] {
            let mut p = (ch as u32).to_le_bytes().to_vec();
            p.push(down);
            self.send(5, &p);
        }
    }

    fn wheel(&mut self, delta: i16) {
        let mut p = delta.to_le_bytes().to_vec();
        p.push(0);
        self.send(4, &p);
    }

    fn resize(&mut self, w: u16, h: u16, scale: u16) {
        let mut p = w.to_le_bytes().to_vec();
        p.extend_from_slice(&h.to_le_bytes());
        p.extend_from_slice(&scale.to_le_bytes());
        self.send(6, &p);
    }

    fn clipboard(&mut self, text: &str) {
        self.send(7, text.as_bytes());
    }

    fn close(&mut self) {
        self.send(9, &[]);
    }

    fn next(&self, deadline: Instant) -> Option<Frame> {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        match self.rx.recv_timeout(deadline - now) {
            Ok(f) => Some(f),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Frame::Eof),
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("processen avslutades inte inom {timeout:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Spegel av skärmen enligt mottagna Rect-ramar.
struct Screen {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
    covered: Vec<bool>,
    rects: usize,
    /// Mottagna Clipboard-ramar.
    clipboard: Vec<String>,
    /// Mottagna Pointer-ramar (typ, bredd, höjd).
    pointers: Vec<(u8, u16, u16)>,
}

impl Screen {
    fn new(w: u16, h: u16) -> Self {
        let (w, h) = (usize::from(w), usize::from(h));
        Screen {
            w,
            h,
            rgba: vec![0; w * h * 4],
            covered: vec![false; w * h],
            rects: 0,
            clipboard: Vec::new(),
            pointers: Vec::new(),
        }
    }

    fn apply(&mut self, x: u16, y: u16, w: u16, h: u16, data: &[u8]) {
        let (x, y, w, h) = (usize::from(x), usize::from(y), usize::from(w), usize::from(h));
        assert!(x + w <= self.w && y + h <= self.h, "Rect utanför skärmen: {x},{y} {w}x{h}");
        for row in 0..h {
            let src = &data[row * w * 4..(row + 1) * w * 4];
            for px in src.as_chunks::<4>().0 {
                assert_eq!(px[3], 255, "alfa ska vara 255");
            }
            let dst = ((y + row) * self.w + x) * 4;
            self.rgba[dst..dst + w * 4].copy_from_slice(src);
            for c in &mut self.covered[(y + row) * self.w + x..(y + row) * self.w + x + w] {
                *c = true;
            }
        }
        self.rects += 1;
    }

    fn non_black_fraction(&self) -> f64 {
        let n = self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
            .count();
        n as f64 / (self.w * self.h) as f64
    }

    fn covered_fraction(&self) -> f64 {
        self.covered.iter().filter(|c| **c).count() as f64 / (self.w * self.h) as f64
    }
}

/// Väntar på Connected; samlar Status-ramar. Panikerar på Closed/EOF.
fn expect_connected(h: &Helper, timeout: Duration) -> (Vec<String>, u16, u16) {
    let deadline = Instant::now() + timeout;
    let mut statuses = Vec::new();
    loop {
        match h.next(deadline) {
            Some(Frame::Status(s)) => statuses.push(s),
            Some(Frame::Connected(w, hh)) => return (statuses, w, hh),
            Some(other) => panic!("oväntad ram före Connected: {other:?} (status: {statuses:?})"),
            None => panic!("ingen Connected inom {timeout:?} (status: {statuses:?})"),
        }
    }
}

/// Tar emot ramar tills `done` returnerar sant eller tiden går ut. Panikerar på Closed/EOF.
fn pump_until(h: &Helper, screen: &mut Screen, timeout: Duration, mut done: impl FnMut(&Screen) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if done(screen) {
            return true;
        }
        match h.next(deadline) {
            Some(Frame::Rect { x, y, w, h: hh, rgba }) => screen.apply(x, y, w, hh, &rgba),
            Some(Frame::Status(_)) => {}
            Some(Frame::DesktopResize(w, hh)) => *screen = Screen::new(w, hh),
            Some(Frame::Clipboard(text)) => screen.clipboard.push(text),
            Some(Frame::Pointer(k, w, hh)) => screen.pointers.push((k, w, hh)),
            Some(Frame::ResizeUnsupported(w, hh)) => panic!("storleksbyte {w}x{hh} stöds inte"),
            Some(Frame::Closed(e)) => panic!("sessionen stängdes oväntat: {e:?}"),
            Some(Frame::Eof) => panic!("oväntad EOF"),
            Some(Frame::Connected(..)) => panic!("dubbel Connected"),
            None => return done(screen),
        }
    }
}

/// Skickar Close och kräver Closed("") samt exitkod 0.
fn close_normally(h: &mut Helper, screen: &mut Screen) {
    h.close();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match h.next(deadline) {
            Some(Frame::Closed(e)) => {
                assert_eq!(e, "", "Closed ska vara tom vid normal stängning");
                break;
            }
            Some(Frame::Rect { x, y, w, h: hh, rgba }) => screen.apply(x, y, w, hh, &rgba),
            Some(Frame::Status(_) | Frame::Clipboard(_) | Frame::Pointer(..)) => {}
            Some(Frame::DesktopResize(w, hh)) => *screen = Screen::new(w, hh),
            other => panic!("väntade Closed, fick {other:?}"),
        }
    }
    assert!(matches!(h.next(Instant::now() + Duration::from_secs(5)), Some(Frame::Eof)));
    let status = h.wait_exit(Duration::from_secs(10));
    assert!(status.success(), "exitkod ska vara 0, var {status:?}");
}

#[test]
fn login_graphics_input_and_close() {
    let Some(t) = target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("login");

    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (statuses, w, hh) = expect_connected(&h, Duration::from_secs(30));
    assert_eq!((w, hh), (WIDTH, HEIGHT), "Connected ska ha begärd storlek");
    assert!(!statuses.is_empty(), "Status-ramar ska komma före Connected");
    let new_cert = statuses
        .iter()
        .find_map(|s| s.strip_prefix("Nytt certifikat sparat: "))
        .expect("ny server ska ge 'Nytt certifikat sparat'");
    assert_eq!(new_cert.len(), 64);
    let saved = std::fs::read_to_string(&kh).expect("known_hosts skapad");
    assert_eq!(saved.trim(), format!("{}:{} {new_cert}", t.host.to_lowercase(), t.port));

    let mut screen = Screen::new(w, hh);
    let ok = pump_until(&h, &mut screen, Duration::from_secs(30), |s| s.non_black_fraction() > 0.10);
    assert!(
        ok,
        "för lite innehåll: {:.1}% icke-svart efter {} rects",
        screen.non_black_fraction() * 100.0,
        screen.rects
    );
    eprintln!(
        "skärm: {:.1}% icke-svart, {:.1}% täckt, {} rects",
        screen.non_black_fraction() * 100.0,
        screen.covered_fraction() * 100.0,
        screen.rects
    );

    // Pekaren ritas inte i bilden utan kommer som egna ramar (som appen visar som lokal pekare).
    eprintln!("pekare: {:?}", screen.pointers);

    // Indata: musrörelser, klick (högerklicksmenyn ger nya rects), hjul, tangenter.
    let before = screen.rects;
    for i in 0..20u16 {
        h.mouse_move(300 + i * 20, 300 + i * 10);
        std::thread::sleep(Duration::from_millis(20));
    }
    h.click(1); // högerklick på skrivbordet öppnar en meny
    std::thread::sleep(Duration::from_millis(500));
    h.key(0x01, false); // Escape stänger den
    h.wheel(120);
    h.unicode('å');
    h.key(0x1D, true); // höger Ctrl (utökad)
    h.mouse_move(640, 400);
    let more = pump_until(&h, &mut screen, Duration::from_secs(10), |s| s.rects >= before + 5);
    assert!(more, "inga nya rects efter indata ({} → {})", before, screen.rects);

    // Sessionen ska fortfarande vara uppe.
    let alive = pump_until(&h, &mut screen, Duration::from_secs(2), |_| false);
    assert!(!alive);

    close_normally(&mut h, &mut screen);
}

#[test]
fn wrong_password() {
    let Some(t) = target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("wrongpw");

    let wrong = format!("{}-fel", t.password);
    let mut h = Helper::spawn(&t, &wrong, &kh);

    // Antingen avbryts protokollet (NLA-servrar) eller så sker inloggningen grafiskt (xrdp/TLS).
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut statuses = Vec::new();
    let size = loop {
        match h.next(deadline) {
            Some(Frame::Status(s)) => statuses.push(s),
            Some(Frame::Closed(e)) => {
                assert!(!e.is_empty(), "fel lösenord ska ge ett felmeddelande");
                eprintln!("fel lösenord gav Closed: {e}");
                let status = h.wait_exit(Duration::from_secs(10));
                assert!(!status.success());
                return;
            }
            Some(Frame::Connected(w, hh)) => break (w, hh),
            other => panic!("oväntat: {other:?} (status: {statuses:?})"),
        }
    };

    // xrdp (TLS utan NLA): RDP-anslutningen lyckas, men xrdp visar sin dialog
    // "Connection Log … login failed for user …" (ca 400x400 px uppe till vänster)
    // i stället för skrivbordet, och kopplar inte ner.
    eprintln!("fel lösenord: servern accepterade RDP-anslutningen (grafisk inloggning)");
    let mut screen = Screen::new(size.0, size.1);
    pump_until(&h, &mut screen, Duration::from_secs(8), |_| false);
    assert!(screen.rects > 0, "inloggningsdialogen ska ritas");
    let covered = screen.covered_fraction();
    eprintln!("täckt yta efter fel lösenord: {:.1}%", covered * 100.0);
    assert!(
        covered < 0.5,
        "fel lösenord ska inte ge ett helt skrivbord (täckt {:.1}%)",
        covered * 100.0
    );

    // Klicka OK i xrdp:s dialog → xrdp:s inloggningsskärm ritas över hela ytan.
    h.mouse_move(369, 388);
    std::thread::sleep(Duration::from_millis(200));
    h.click(0);
    let login_screen = pump_until(&h, &mut screen, Duration::from_secs(10), |s| s.covered_fraction() > 0.9);
    assert!(
        login_screen,
        "xrdp:s inloggningsskärm visades inte efter OK (täckt {:.1}%)",
        screen.covered_fraction() * 100.0
    );

    close_normally(&mut h, &mut screen);
}

#[test]
fn certificate_mismatch_is_rejected() {
    let Some(t) = target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("tofu");

    // Första anslutningen sparar certifikatet.
    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (statuses, w, hh) = expect_connected(&h, Duration::from_secs(30));
    assert!(statuses.iter().any(|s| s.starts_with("Nytt certifikat sparat: ")));
    let mut screen = Screen::new(w, hh);
    close_normally(&mut h, &mut screen);

    // Andra anslutningen med samma fil: inget nytt certifikat.
    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (statuses, w, hh) = expect_connected(&h, Duration::from_secs(30));
    assert!(!statuses.iter().any(|s| s.starts_with("Nytt certifikat")), "{statuses:?}");
    let mut screen = Screen::new(w, hh);
    close_normally(&mut h, &mut screen);

    // Manipulera fingeravtrycket.
    let content = std::fs::read_to_string(&kh).expect("läs known_hosts");
    let key = format!("{}:{}", t.host.to_lowercase(), t.port);
    let tampered = format!("# manipulerad\n{key} {}\n", "00".repeat(32));
    assert_ne!(content, tampered);
    std::fs::write(&kh, &tampered).expect("skriv known_hosts");

    let mut h = Helper::spawn(&t, &t.password, &kh);
    let deadline = Instant::now() + Duration::from_secs(30);
    let err = loop {
        match h.next(deadline) {
            Some(Frame::Status(s)) => assert!(!s.starts_with("Loggar in"), "inloggning får inte påbörjas"),
            Some(Frame::Closed(e)) => break e,
            other => panic!("väntade Closed, fick {other:?}"),
        }
    };
    eprintln!("certifikatfel: {err}");
    assert!(err.contains("har ändrats"), "{err}");
    assert!(err.contains(kh.to_str().expect("sökväg")), "felet ska nämna filen: {err}");
    let status = h.wait_exit(Duration::from_secs(10));
    assert!(!status.success());
    // Filen får inte skrivas över.
    assert_eq!(std::fs::read_to_string(&kh).expect("läs"), tampered);
}

#[test]
fn server_initiated_disconnect() {
    let Some(t) = target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("takeover");

    let a = Helper::spawn(&t, &t.password, &kh);
    let (_, w, hh) = expect_connected(&a, Duration::from_secs(30));
    let mut screen_a = Screen::new(w, hh);
    pump_until(&a, &mut screen_a, Duration::from_secs(20), |s| s.non_black_fraction() > 0.10);

    // xrdp: en ny anslutning för samma användare tar över X-sessionen och kopplar ner den gamla.
    let mut b = Helper::spawn(&t, &t.password, &kh);
    let (_, w, hh) = expect_connected(&b, Duration::from_secs(30));

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut a = a;
    let err = loop {
        match a.next(deadline) {
            Some(Frame::Closed(e)) => break e,
            Some(Frame::Rect { .. }) | Some(Frame::Status(_)) => {}
            other => panic!("A: väntade Closed från servern, fick {other:?}"),
        }
    };
    eprintln!("serverinitierad nedkoppling: {err}");
    assert!(!err.is_empty(), "serverinitierad nedkoppling ska ge ett meddelande");
    a.wait_exit(Duration::from_secs(10));

    let mut screen_b = Screen::new(w, hh);
    close_normally(&mut b, &mut screen_b);
}

/// NLA-mål (CredSSP/NTLM): `REMOTISH_TEST_RDP_NLA=värd,port,användare,lösenord`
/// (FreeRDP shadow-server, se tests/docker/nla-rdp i huvudrepot).
fn nla_target() -> Option<Target> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_RDP_NLA") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_RDP_NLA saknas");
        return None;
    };
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some(Target { host: p[0].into(), port: p[1].parse().expect("port"), user: p[2].into(), password: p[3].into() })
}

#[test]
fn nla_login_graphics_and_close() {
    let Some(t) = nla_target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("nla-ok");
    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (statuses, w, hh) = expect_connected(&h, Duration::from_secs(30));
    assert!(statuses.iter().any(|s| s.contains("certifikat")), "{statuses:?}");
    let mut screen = Screen::new(w, hh);
    // Skärmen har xeyes och xclock (vita fönster) på svart bakgrund.
    assert!(
        pump_until(&h, &mut screen, Duration::from_secs(30), |s| s.non_black_fraction() > 0.05),
        "bilden kom inte fram över NLA (andel ej svart: {:.3})",
        screen.non_black_fraction()
    );
    for i in 0..10u16 {
        h.mouse_move(200 + i * 20, 200 + i * 10);
    }
    h.click(0);
    h.unicode('a');
    assert!(pump_until(&h, &mut screen, Duration::from_secs(3), |_| false) || true);
    close_normally(&mut h, &mut screen);
}

#[test]
fn nla_wrong_password_is_rejected_before_session() {
    let Some(t) = nla_target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("nla-bad");
    let mut h = Helper::spawn(&t, "fel-lösenord", &kh);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut closed = None;
    while let Some(f) = h.next(deadline) {
        match f {
            Frame::Connected(..) => panic!("NLA ska neka innan sessionen startar"),
            Frame::Closed(e) => {
                closed = Some(e);
                break;
            }
            _ => {}
        }
    }
    let e = closed.expect("ska stängas med fel");
    assert!(!e.is_empty(), "felet ska förklaras");
    let status = h.wait_exit(Duration::from_secs(10));
    assert!(!status.success(), "felkod väntades");
    eprintln!("NLA, fel lösenord: {e}");
}

#[test]
fn display_control_resize() {
    let Some(t) = target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("resize");
    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (_, w, hh) = expect_connected(&h, Duration::from_secs(30));
    let mut screen = Screen::new(w, hh);
    assert!(pump_until(&h, &mut screen, Duration::from_secs(30), |s| s.non_black_fraction() > 0.10));

    // Display Control (MS-RDPEDISP): antingen byter servern storlek utan ny anslutning
    // (DesktopResize), eller så svarar hjälpprocessen ResizeUnsupported så att appen kan ansluta om.
    // xrdp 0.9 med Xorg erbjuder kanalen men struntar i begäran (bara Xvnc-sessioner kan byta
    // storlek där), så mot den servern väntas det senare – inom väntetiden plus marginal.
    for (nw, nh) in [(1024u16, 768u16), (1366, 700)] {
        let sent = Instant::now();
        h.resize(nw, nh, 100);
        let deadline = sent + Duration::from_secs(20);
        let outcome = loop {
            match h.next(deadline) {
                Some(Frame::Rect { x, y, w, h: hh, rgba }) => screen.apply(x, y, w, hh, &rgba),
                Some(Frame::DesktopResize(w, hh)) => {
                    assert_eq!((w, hh), (nw, nh), "DesktopResize ska ha begärd storlek");
                    screen = Screen::new(w, hh);
                    break "Display Control";
                }
                Some(Frame::ResizeUnsupported(w, hh)) => {
                    assert_eq!((w, hh), (nw, nh), "ResizeUnsupported ska ange begärd storlek");
                    assert!(sent.elapsed() < Duration::from_secs(13), "svaret dröjde {:?}", sent.elapsed());
                    break "stöds inte";
                }
                Some(Frame::Status(_) | Frame::Clipboard(_) | Frame::Pointer(..)) => {}
                other => panic!("väntade svar på storleksbyte, fick {other:?}"),
            }
        };
        eprintln!("storleksbyte till {nw}x{nh}: {outcome} efter {:?}", sent.elapsed());
        if outcome == "Display Control" {
            assert!(pump_until(&h, &mut screen, Duration::from_secs(15), |s| s.non_black_fraction() > 0.10));
        } else {
            // Kanalen används inte mer i sessionen: nästa begäran besvaras direkt.
            let again = Instant::now();
            h.resize(nw + 2, nh, 100);
            let deadline = again + Duration::from_secs(3);
            let quick = loop {
                match h.next(deadline) {
                    Some(Frame::ResizeUnsupported(..)) => break true,
                    Some(Frame::Rect { .. } | Frame::Status(_) | Frame::Clipboard(_)) => {}
                    _ => break false,
                }
            };
            assert!(quick, "andra begäran ska besvaras direkt");
            break;
        }
    }

    // Utan Display Control (appen vet redan att servern inte klarar det): svar direkt.
    close_normally(&mut h, &mut screen);
    let mut h = Helper::spawn_with(&t, &t.password, &kh, serde_json::json!({ "display_control": false }));
    let (_, w, hh) = expect_connected(&h, Duration::from_secs(30));
    let mut screen = Screen::new(w, hh);
    h.resize(1024, 768, 100);
    let deadline = Instant::now() + Duration::from_secs(3);
    let got = loop {
        match h.next(deadline) {
            Some(Frame::ResizeUnsupported(w, hh)) => break Some((w, hh)),
            Some(Frame::Rect { x, y, w, h: hh, rgba }) => screen.apply(x, y, w, hh, &rgba),
            Some(Frame::Status(_) | Frame::Clipboard(_) | Frame::Pointer(..)) => {}
            _ => break None,
        }
    };
    assert_eq!(got, Some((1024, 768)));
    close_normally(&mut h, &mut screen);
}

/// Mål som verkligen kan byta storlek med Display Control (xrdp 0.10 med xorgxrdp, se
/// tests/docker/xrdp10 i huvudrepot): `REMOTISH_TEST_RDP_RESIZE=värd,port,användare,lösenord`.
fn resize_target() -> Option<Target> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_RDP_RESIZE") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_RDP_RESIZE saknas");
        eprintln!("REMOTISH_TEST_RDP_RESIZE ej satt – hoppar över test av Display Control");
        return None;
    };
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    assert_eq!(p.len(), 4, "REMOTISH_TEST_RDP_RESIZE ska vara värd,port,användare,lösenord");
    Some(Target { host: p[0].into(), port: p[1].parse().expect("port"), user: p[2].into(), password: p[3].into() })
}

/// Display Control på riktigt: varje begärd storlek ska komma som DesktopResize på SAMMA
/// anslutning (ingen ResizeUnsupported, ingen ny anslutning), följd av en hel bild i den storleken.
#[test]
fn display_control_resize_on_same_connection() {
    let Some(t) = resize_target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("dispctl");
    // Containern med servern (`REMOTISH_TEST_RDP_RESIZE_CONTAINER`, standard `remotish-xrdp10`).
    let resize_container = Some(
        std::env::var("REMOTISH_TEST_RDP_RESIZE_CONTAINER").unwrap_or_else(|_| "remotish-xrdp10".to_owned()),
    )
    .filter(|name| {
        Command::new("docker")
            .args(["exec", name, "true"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    if resize_container.is_none() {
        eprintln!("containern med servern nås inte – X-skärmens storlek kontrolleras inte");
    }
    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (_, w, hh) = expect_connected(&h, Duration::from_secs(30));
    assert_eq!((w, hh), (WIDTH, HEIGHT));
    let mut screen = Screen::new(w, hh);
    assert!(
        pump_until(&h, &mut screen, Duration::from_secs(40), |s| s.non_black_fraction() > 0.10),
        "skrivbordet ritades inte ({:.1}% icke-svart)",
        screen.non_black_fraction() * 100.0
    );
    // Ge sessionen (XFCE) en stund att komma i gång innan första storleksbytet.
    pump_until(&h, &mut screen, Duration::from_secs(2), |_| false);

    for (nw, nh) in [(1024u16, 768u16), (1366, 700), (WIDTH, HEIGHT)] {
        let sent = Instant::now();
        h.resize(nw, nh, 100);
        let deadline = sent + Duration::from_secs(15);
        loop {
            match h.next(deadline) {
                Some(Frame::Rect { x, y, w, h: hh, rgba }) => screen.apply(x, y, w, hh, &rgba),
                Some(Frame::DesktopResize(w, hh)) => {
                    assert_eq!((w, hh), (nw, nh), "DesktopResize ska ha begärd storlek");
                    screen = Screen::new(w, hh);
                    break;
                }
                Some(Frame::Status(_) | Frame::Clipboard(_) | Frame::Pointer(..)) => {}
                Some(Frame::ResizeUnsupported(w, hh)) => {
                    panic!("servern ska stödja Display Control, men {w}x{hh} gav ResizeUnsupported")
                }
                other => panic!("väntade DesktopResize {nw}x{nh}, fick {other:?}"),
            }
        }
        eprintln!("Display Control: {nw}x{nh} efter {:?}", sent.elapsed());
        // X-servern i containern har bytt storlek (om containern nås med docker).
        if let Some(c) = &resize_container {
            let geometry = in_session(c, &t.user, "xdotool getdisplaygeometry");
            assert_eq!(geometry.trim(), format!("{nw} {nh}"), "X-skärmen på servern");
        }
        // Hela ytan i den nya storleken ska ritas om (samma anslutning, ingen ny Connected).
        let full = pump_until(&h, &mut screen, Duration::from_secs(15), |s| {
            s.covered_fraction() > 0.99 && s.non_black_fraction() > 0.10
        });
        assert!(
            full,
            "ingen hel bild i {nw}x{nh}: {:.1}% täckt, {:.1}% icke-svart",
            screen.covered_fraction() * 100.0,
            screen.non_black_fraction() * 100.0
        );
    }
    close_normally(&mut h, &mut screen);
}

/// Container med xrdp-servern, för tester som läser fjärrsidans urklipp och filer
/// (`REMOTISH_TEST_RDP_CONTAINER`, standard `remotish-rdp`). Hoppas över om docker inte når den.
fn container() -> Option<String> {
    let name = std::env::var("REMOTISH_TEST_RDP_CONTAINER").unwrap_or_else(|_| "remotish-rdp".to_owned());
    let ok = Command::new("docker")
        .args(["exec", &name, "true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("docker-containern {name} nås inte – hoppar över");
        return None;
    }
    // xclip och xdotool behövs för att läsa/sätta X-urklippet och ge terminalen fokus.
    let status = Command::new("docker")
        .args([
            "exec",
            "-u",
            "root",
            &name,
            "sh",
            "-c",
            "command -v xclip >/dev/null && command -v xdotool >/dev/null || \
             (apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q xclip xdotool) >/dev/null 2>&1",
        ])
        .status()
        .expect("docker exec");
    assert!(status.success(), "kunde inte installera xclip/xdotool i {name}");
    Some(name)
}

/// Kör ett skal i containern som sessionsanvändaren, mot xrdp-sessionens X-skärm.
fn in_session(container: &str, user: &str, script: &str) -> String {
    let script = format!("export DISPLAY=:$(ls /tmp/.X11-unix | sed 's/X//' | head -1); {script}");
    let out = Command::new("docker")
        .args(["exec", "-u", user, container, "sh", "-c", &script])
        .output()
        .expect("docker exec");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Väntar (och tar emot ramar under tiden) tills `check` returnerar sant.
fn wait_remote(h: &Helper, screen: &mut Screen, timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        pump_until(h, screen, Duration::from_millis(400), |_| false);
    }
    check()
}

#[test]
fn clipboard_both_directions() {
    let Some(t) = target() else { return };
    let Some(c) = container() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("clip");
    let mut h = Helper::spawn(&t, &t.password, &kh);
    let (_, w, hh) = expect_connected(&h, Duration::from_secs(30));
    let mut screen = Screen::new(w, hh);
    assert!(pump_until(&h, &mut screen, Duration::from_secs(30), |s| s.non_black_fraction() > 0.10));
    pump_until(&h, &mut screen, Duration::from_secs(2), |_| false);

    // Fjärrsidan kopierar → Clipboard-ram till appen.
    let remote = "fjärr-åäö-€-1";
    in_session(
        &c,
        &t.user,
        &format!("printf '%s' '{remote}' | xclip -selection clipboard -t UTF8_STRING >/dev/null 2>&1 &"),
    );
    assert!(
        pump_until(&h, &mut screen, Duration::from_secs(15), |s| s.clipboard.iter().any(|x| x == remote)),
        "fjärrsidans urklipp kom inte fram: {:?}",
        screen.clipboard
    );

    // Appen erbjuder lokalt urklipp → fjärrsidan kan klistra in det.
    let local = "lokal-ÅÄÖ-2";
    h.clipboard(local);
    let mut seen = String::new();
    let ok = wait_remote(&h, &mut screen, Duration::from_secs(15), || {
        seen = in_session(&c, &t.user, "timeout 5 xclip -o -selection clipboard -t UTF8_STRING 2>/dev/null");
        seen == local
    });
    assert!(ok, "fjärrsidan ser inte vårt urklipp (såg {seen:?})");
    close_normally(&mut h, &mut screen);
}

/// PC/AT set 1-scancodes för svensk layout (servern får layout 0x41D i testet): (kod, skift).
fn sv_scancode(ch: char) -> Option<(u16, bool)> {
    const LETTERS: &[u8; 26] = &[
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19, 0x10, 0x13,
        0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
    ];
    Some(match ch {
        'a'..='z' => (u16::from(LETTERS[ch as usize - 'a' as usize]), false),
        'å' => (0x1A, false),
        'ä' => (0x28, false),
        'ö' => (0x27, false),
        ' ' => (0x39, false),
        '-' => (0x35, false),
        '.' => (0x34, false),
        '/' => (0x08, true),
        '>' => (0x56, true),
        '\n' => (0x1C, false),
        _ => return None,
    })
}

impl Helper {
    fn scancode(&mut self, code: u16, down: bool) {
        let mut p = code.to_le_bytes().to_vec();
        p.push(0);
        p.push(u8::from(down));
        self.send(1, &p);
    }

    /// Skriver text med scancodes (Skift där det behövs); tecken utan scancode som Unicode.
    fn type_scancodes(&mut self, text: &str) {
        for ch in text.chars() {
            match sv_scancode(ch) {
                Some((code, shift)) => {
                    if shift {
                        self.scancode(0x2A, true);
                    }
                    self.scancode(code, true);
                    self.scancode(code, false);
                    if shift {
                        self.scancode(0x2A, false);
                    }
                }
                None => self.unicode(ch),
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

#[test]
fn keyboard_scancodes_shortcuts_and_swedish_layout() {
    let Some(t) = target() else { return };
    let Some(c) = container() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("kbd");
    let mut h = Helper::spawn_with(&t, &t.password, &kh, serde_json::json!({ "keyboard_layout": 0x41D }));
    let (_, w, hh) = expect_connected(&h, Duration::from_secs(30));
    let mut screen = Screen::new(w, hh);
    assert!(pump_until(&h, &mut screen, Duration::from_secs(30), |s| s.non_black_fraction() > 0.10));

    // En terminal på fjärrskrivbordet med fokus.
    // (pkill i ett eget anrop: mönstret får inte träffa skriptet som startar terminalen.)
    in_session(&c, &t.user, "rm -f /tmp/remotish-kbd; pkill -f remotish-[k]bd-term");
    in_session(
        &c,
        &t.user,
        "(xfce4-terminal --disable-server --title=remotish-kbd-term >/dev/null 2>&1 &); \
         timeout 15 xdotool search --sync --name remotish-kbd-term windowactivate --sync >/dev/null 2>&1",
    );
    pump_until(&h, &mut screen, Duration::from_secs(2), |_| false);

    // Ctrl+U (genväg i skalet: töm raden) måste nå servern som tangentkombination, inte som text.
    h.type_scancodes("skrap");
    h.scancode(0x1D, true);
    h.scancode(0x16, true);
    h.scancode(0x16, false);
    h.scancode(0x1D, false);
    h.type_scancodes("echo abc >/tmp/remotish-kbd\n");
    // Svenska tecken som scancodes: servern tolkar dem med klientens layout (som mstsc).
    // (xrdp 0.9 ignorerar Unicode-händelser helt, så de kan inte användas här.)
    h.type_scancodes("echo åäö >>/tmp/remotish-kbd\n");
    let mut seen = String::new();
    let ok = wait_remote(&h, &mut screen, Duration::from_secs(15), || {
        seen = in_session(&c, &t.user, "cat /tmp/remotish-kbd 2>/dev/null");
        seen == "abc\nåäö\n"
    });
    in_session(&c, &t.user, "pkill -f remotish-[k]bd-term");
    assert!(ok, "fel text i terminalen: {seen:?}");
    close_normally(&mut h, &mut screen);
}

/// Väntar på att hjälpprocessen stänger anslutningen med ett fel (före sessionen) och returnerar felet.
fn expect_rejected(h: &mut Helper) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut closed = None;
    while let Some(f) = h.next(deadline) {
        match f {
            Frame::Connected(..) => panic!("anslutningen ska nekas innan sessionen startar"),
            Frame::Closed(e) => {
                closed = Some(e);
                break;
            }
            _ => {}
        }
    }
    let e = closed.expect("ska stängas med fel");
    assert!(!e.is_empty(), "felet ska förklaras");
    assert!(!h.wait_exit(Duration::from_secs(10)).success(), "felkod väntades");
    e
}

/// Windows-inloggning (SSO) mot NLA-servern i Docker (FreeRDP med egen NTLM-databas): CredSSP körs
/// med Windows SSPI och den inloggades konto, som servern inte känner till, så servern nekar – utan
/// att hjälpprocessen hänger och utan att något lösenord skickas.
#[test]
fn sso_against_nla_server_without_the_windows_account_is_rejected() {
    let Some(t) = nla_target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("nla-sso");
    let mut h = Helper::spawn_with(&t, "", &kh, serde_json::json!({ "sso": true }));
    let e = expect_rejected(&mut h);
    eprintln!("NLA, Windows-inloggning: {e}");
}

/// Windows-inloggning mot xrdp (TLS utan NLA): kräver CredSSP, så det förklaras i stället för att
/// försöka logga in utan lösenord.
#[test]
fn sso_requires_nla() {
    let Some(t) = target() else { return };
    let _guard = serial();
    let kh = temp_known_hosts("xrdp-sso");
    let mut h = Helper::spawn_with(&t, "", &kh, serde_json::json!({ "sso": true }));
    let e = expect_rejected(&mut h);
    assert!(e.contains("NLA") || e.contains("förhandling") || e.contains("Säkerhetsförhandlingen"), "{e}");
    eprintln!("xrdp, Windows-inloggning: {e}");
}
