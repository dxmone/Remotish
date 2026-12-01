//! TN3270 mot en riktig stordator: MVS 3.8j TK4- på Hercules (Docker-avbilden `mvslovers/tk4`).
//!
//! Körs när `REMOTISH_TEST_TN3270=värd,port` är satt (t.ex. `127.0.0.1,23270`); annars hoppas
//! testet över, och fallerar om `REMOTISH_REQUIRE_INTEGRATION` är satt. Hercules egen
//! TN3270-server förhandlar TN3270 enligt RFC 1576 (TERMINAL-TYPE, EOR, BINARY), inte TN3270E.
//!
//! Testet loggar in med TK4-:s standardanvändare (HERC01/CUL8TR), skriver i fält, använder PF3
//! och Enter och loggar ut igen, för modell 2 (24×80) och modell 4 (43×80).

use remotish_term::tn3270::{Action, Model, Tn3270};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

struct Conn {
    sock: TcpStream,
    tn: Tn3270,
    /// Största skärmstorleken värden skrivit (Erase/Write Alternate ger modellens storlek).
    max_size: (usize, usize),
}

impl Conn {
    fn open(addr: &str, model: Model) -> Conn {
        let sock = TcpStream::connect(addr).expect("ansluter till TK4-");
        sock.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        Conn { sock, tn: Tn3270::with_model(model), max_size: (0, 0) }
    }

    fn pump(&mut self) {
        let mut buf = [0u8; 8192];
        match self.sock.read(&mut buf) {
            Ok(0) => panic!("servern stängde; skärm:\n{}", self.tn.screen.text()),
            Ok(n) => {
                let out = self.tn.feed(&buf[..n]);
                self.max_size = self.max_size.max((self.tn.screen.rows, self.tn.screen.cols));
                if !out.to_host.is_empty() {
                    self.sock.write_all(&out.to_host).unwrap();
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => panic!("läsfel: {e}"),
        }
    }

    /// Väntar tills skärmen innehåller texten och tangentbordet är upplåst.
    fn wait(&mut self, text: &str, secs: u64) -> String {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            self.pump();
            let s = self.tn.screen.text();
            if s.to_uppercase().contains(&text.to_uppercase()) && !self.tn.screen.locked {
                // Låt eventuella följande poster komma in.
                for _ in 0..3 {
                    self.pump();
                }
                return self.tn.screen.text();
            }
        }
        panic!("väntade på {text:?}; skärm ({}×{}):\n{}", self.tn.screen.rows, self.tn.screen.cols, self.tn.screen.text());
    }

    fn send(&mut self, out: remotish_term::tn3270::Output) {
        if !out.to_host.is_empty() {
            self.sock.write_all(&out.to_host).unwrap();
        }
    }

    fn type_text(&mut self, s: &str) {
        let out = self.tn.type_text(s);
        self.send(out);
    }

    fn key(&mut self, a: Action) {
        let out = self.tn.action(a);
        self.send(out);
    }
}

fn server() -> Option<String> {
    match std::env::var("REMOTISH_TEST_TN3270") {
        Ok(v) => Some(v.replacen(',', ":", 1)),
        Err(_) => {
            assert!(std::env::var("REMOTISH_REQUIRE_INTEGRATION").is_err(), "REMOTISH_TEST_TN3270 saknas");
            eprintln!("REMOTISH_TEST_TN3270 saknas; hoppar över");
            None
        }
    }
}

/// Testerna loggar in som samma TSO-användare och körs därför en i taget.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn logon_logoff(addr: &str, model: Model) -> (usize, usize) {
    let _one_at_a_time = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut c = Conn::open(addr, model);
    // Först Hercules-skärmen med enheten och TK4-:s logotyp; VTAM tar över terminalen och visar
    // logonbilden (USS) med "Logon ===>". En AID-tangent väcker VTAM om bilden dröjer.
    // Hercules-bilden ("Device number") eller, om VTAM redan aktiverat terminalen, logonbilden.
    let s = c.wait("Tur(n)key System", 60);
    assert!(s.contains("Device number") || s.contains("Logon ===>"), "{s}");
    assert!(c.tn.in_3270_mode() && !c.tn.tn3270e, "Hercules: TN3270 (RFC 1576)");
    // Vänta på VTAM:s logonbild en stund; annars Clear (tom skärm) och LOGON som en riktig användare.
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !c.tn.screen.text().contains("Logon ===>") {
        c.pump();
    }
    if c.tn.screen.text().contains("Logon ===>") {
        // Formaterad logonbild: användaren skrivs i fältet efter "Logon ===>".
        c.type_text("HERC01");
    } else {
        c.key(Action::Clear);
        for _ in 0..10 {
            c.pump();
        }
        c.key(Action::Reset);
        assert!(c.tn.screen.text().trim().is_empty(), "Clear tömmer skärmen");
        c.type_text("LOGON HERC01");
    }
    c.key(Action::Enter);
    // TSO frågar efter lösenordet i ett dolt fält.
    c.wait("PASSWORD", 60);
    c.type_text("CUL8TR");
    assert!(!c.tn.screen.text().contains("CUL8TR"), "lösenordet visas inte");
    c.key(Action::Enter);
    // TK4- visar meddelanden ("***") och sedan sin TSO-meny eller READY.
    let mut s = String::new();
    for _ in 0..6 {
        s = c.wait("", 30);
        if s.contains("***") {
            c.key(Action::Enter);
            continue;
        }
        if s.contains("READY") || s.contains("Option ===>") || s.contains("OPTION ===>") {
            break;
        }
        c.key(Action::Enter);
    }
    // TK4- startar sin fullskärmsmeny (RFE/ISPF-liknande): PF3 tillbaka till READY.
    for _ in 0..4 {
        if s.contains("READY") {
            break;
        }
        c.key(Action::Pf(3));
        s = c.wait("", 30);
    }
    assert!(s.contains("READY"), "TSO READY efter PF3:\n{s}");
    eprintln!("modell {model:?}: största skärm {:?}; READY-skärm:\n{s}", c.max_size);
    c.type_text("LOGOFF");
    c.key(Action::Enter);
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end && !c.tn.screen.text().contains("Logon ===>") {
        c.pump();
    }
    assert!(c.tn.screen.text().contains("Logon ===>") || c.tn.screen.text().contains("LOGGED OFF"), "utloggad:\n{}", c.tn.screen.text());
    c.max_size
}

#[test]
fn tk4_logon_fields_and_pf_keys_model2() {
    let Some(addr) = server() else { return };
    assert_eq!(logon_logoff(&addr, Model::M2), (24, 80));
}

#[test]
fn tk4_logon_model4_alternate_size() {
    let Some(addr) = server() else { return };
    // TK4-:s TSO-meny (TSOAPPLS) skriver med Erase/Write Alternate: 43 rader.
    assert_eq!(logon_logoff(&addr, Model::M4), (43, 80));
}

#[test]
fn tk4_logon_model5_wide_screen() {
    let Some(addr) = server() else { return };
    // Modell 5: 27×132 som alternativ storlek.
    assert_eq!(logon_logoff(&addr, Model::M5), (27, 132));
}

#[test]
fn tk4_logon_model3() {
    let Some(addr) = server() else { return };
    assert_eq!(logon_logoff(&addr, Model::M3), (32, 80));
}
