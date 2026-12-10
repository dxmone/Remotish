//! remotish-rdp: fristående RDP-klient som styrs via stdin/stdout av Remotish-appen.
//!
//! Protokollet beskrivs i `protocol.rs`. Loggar skrivs enbart till stderr.

mod clipboard;
mod known_hosts;
mod net;
mod output;
mod protocol;
mod session;
mod sso;
mod tls;

use std::io::{self, BufRead as _, BufReader};
use std::sync::mpsc;

use output::Output;
use session::Outcome;

fn init_logging() {
    use tracing_subscriber::EnvFilter;

    // IronRDP loggar via tracing; styrs med REMOTISH_RDP_LOG (t.ex. "debug").
    let filter = EnvFilter::try_from_env("REMOTISH_RDP_LOG").unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(false)
        .try_init();
}

fn main() {
    init_logging();
    let mut out = Output::new();

    let mut stdin = BufReader::new(io::stdin());
    let mut line = Vec::new();
    let config = match stdin.read_until(b'\n', &mut line) {
        Ok(0) => finish(&mut out, Outcome::Error("Ingen konfiguration på stdin".to_owned())),
        Ok(_) => match protocol::Config::parse(&line) {
            Ok(c) => c,
            Err(e) => finish(&mut out, Outcome::Error(e)),
        },
        Err(e) => finish(&mut out, Outcome::Error(format!("Kunde inte läsa konfigurationen: {e}"))),
    };
    // Lösenordet ska inte ligga kvar i onödan i läsbufferten.
    line.fill(0);

    let (tx, rx) = mpsc::channel();
    net::spawn_stdin_reader(stdin, tx.clone());

    let outcome = session::run(config, &mut out, rx, tx);
    finish(&mut out, outcome)
}

fn finish(out: &mut Output, outcome: Outcome) -> ! {
    let (text, code) = match outcome {
        Outcome::Normal => (String::new(), 0),
        Outcome::LoggedOff => {
            let _ = out.logged_off();
            (String::new(), 0)
        }
        Outcome::Error(e) => {
            eprintln!("remotish-rdp: {e}");
            (e, 1)
        }
    };
    let _ = out.closed(&text);
    std::process::exit(code)
}
