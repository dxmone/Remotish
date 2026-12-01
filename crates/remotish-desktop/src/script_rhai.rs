//! Rhai-skript (flyttat från den gamla appen, Skript → Kör): automatisera en session med vänta/skicka-logik.
//!
//! Språket är Rhai (inbäddat i Rust). API:t motsvarar de vanligaste delarna av crt-skript-API:t:
//!
//! | Remotish                         | crt-skript-API                              |
//! |----------------------------------|---------------------------------------------|
//! | `send("text\r")`                 | `crt.Screen.Send "text" & vbCr`             |
//! | `send_all("text\r")`             | skicka till alla sessioner                  |
//! | `wait_for("#", 10)` → bool       | `crt.Screen.WaitForString("#", 10)`         |
//! | `wait_for_any(["a","b"], 10)` → index (1-baserat, 0 = tidsgräns) | `crt.Screen.WaitForStrings` |
//! | `read_until("#", 10)` → text     | `crt.Screen.ReadString("#", 10)`            |
//! | `sleep(500)`                     | `crt.Sleep 500`                             |
//! | `screen_text()`                  | `crt.Screen.Get2(...)` (hela skärmen)       |
//! | `log("…")`                       | `crt.Dialog.MessageBox` (utan att blockera) |
//!
//! Skriptet körs i en egen tråd. Text från sessionen matas in med [`ScriptRun::feed`]; skriptets
//! begäran (skicka, logga) hämtas med [`ScriptRun::poll`].

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum ScriptRequest {
    Send(Vec<u8>),
    SendAll(Vec<u8>),
    Log(String),
    Finished(Result<(), String>),
}

/// Text som skriptet väntar på. `consumed` är hur mycket som redan matchats/lästs.
#[derive(Default)]
struct Input {
    text: String,
    consumed: usize,
    screen: String,
    stopped: bool,
}

pub struct ScriptRun {
    pub name: String,
    input: Arc<(Mutex<Input>, Condvar)>,
    rx: Receiver<ScriptRequest>,
    pub finished: Option<Result<(), String>>,
}

/// Översätter escape-sekvenser (som i crt-skript) i strängar som skickas (`\r` finns redan i Rhai-strängar).
fn bytes(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

impl ScriptRun {
    pub fn start(name: String, source: String) -> Self {
        let input: Arc<(Mutex<Input>, Condvar)> = Arc::new((Mutex::new(Input::default()), Condvar::new()));
        let (tx, rx) = channel();
        let inp = input.clone();
        std::thread::spawn(move || {
            let result = run(&source, inp, tx.clone());
            let _ = tx.send(ScriptRequest::Finished(result));
        });
        Self { name, input, rx, finished: None }
    }

    /// Matar in utdata från sessionen och aktuell skärmtext.
    pub fn feed(&self, text: &str, screen: Option<String>) {
        let (lock, cv) = &*self.input;
        let mut i = lock.lock().unwrap_or_else(|e| e.into_inner());
        i.text.push_str(text);
        if let Some(s) = screen {
            i.screen = s;
        }
        // Begränsa minnet: behåll det som inte lästs plus lite marginal.
        if i.consumed > 1 << 20 {
            let cut = i.consumed;
            i.text.drain(..cut);
            i.consumed = 0;
        }
        cv.notify_all();
    }

    pub fn stop(&self) {
        let (lock, cv) = &*self.input;
        lock.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        cv.notify_all();
    }

    /// Hämtar skriptets begäran.
    pub fn poll(&mut self) -> Vec<ScriptRequest> {
        let mut out = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            if let ScriptRequest::Finished(res) = &r {
                self.finished = Some(res.clone());
            }
            out.push(r);
        }
        out
    }
}

/// Väntar tills någon av `needles` finns i oläst text. Returnerar (index, text fram till och med träffen).
fn wait(input: &Arc<(Mutex<Input>, Condvar)>, needles: &[String], timeout: Duration) -> Option<(usize, String)> {
    let (lock, cv) = &**input;
    let deadline = Instant::now() + timeout;
    let mut i = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if i.stopped {
            return None;
        }
        let unread = &i.text[i.consumed..];
        let hit = needles.iter().enumerate().filter_map(|(n, s)| unread.find(s.as_str()).map(|p| (p, n, s.len()))).min();
        if let Some((pos, n, len)) = hit {
            let read = unread[..pos + len].to_string();
            i.consumed += pos + len;
            return Some((n, read));
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        i = cv.wait_timeout(i, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
    }
}

fn run(source: &str, input: Arc<(Mutex<Input>, Condvar)>, tx: Sender<ScriptRequest>) -> Result<(), String> {
    let mut engine = rhai::Engine::new();
    engine.set_max_operations(50_000_000);
    {
        let tx = tx.clone();
        engine.register_fn("send", move |s: &str| {
            let _ = tx.send(ScriptRequest::Send(bytes(s)));
        });
    }
    {
        let tx = tx.clone();
        engine.register_fn("send_all", move |s: &str| {
            let _ = tx.send(ScriptRequest::SendAll(bytes(s)));
        });
    }
    {
        let tx = tx.clone();
        engine.register_fn("log", move |s: &str| {
            let _ = tx.send(ScriptRequest::Log(s.to_string()));
        });
    }
    {
        let input = input.clone();
        engine.register_fn("wait_for", move |s: &str, secs: i64| wait(&input, &[s.to_string()], Duration::from_secs(secs.max(0) as u64)).is_some());
    }
    {
        let input = input.clone();
        engine.register_fn("wait_for_any", move |list: rhai::Array, secs: i64| -> i64 {
            let needles: Vec<String> = list.into_iter().map(|d| d.to_string()).collect();
            wait(&input, &needles, Duration::from_secs(secs.max(0) as u64)).map(|(n, _)| n as i64 + 1).unwrap_or(0)
        });
    }
    {
        let input = input.clone();
        engine.register_fn("read_until", move |s: &str, secs: i64| -> String {
            wait(&input, &[s.to_string()], Duration::from_secs(secs.max(0) as u64))
                .map(|(_, t)| t.strip_suffix(s).unwrap_or(&t).to_string())
                .unwrap_or_default()
        });
    }
    {
        let input = input.clone();
        engine.register_fn("screen_text", move || input.0.lock().unwrap_or_else(|e| e.into_inner()).screen.clone());
    }
    {
        let input = input.clone();
        engine.register_fn("sleep", move |ms: i64| {
            let (lock, cv) = &*input;
            let i = lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = cv.wait_timeout_while(i, Duration::from_millis(ms.max(0) as u64), |i| !i.stopped);
        });
    }
    // Stoppa skriptet när användaren avbryter.
    let stop = input.clone();
    engine.on_progress(move |_| if stop.0.lock().unwrap_or_else(|e| e.into_inner()).stopped { Some("avbrutet".into()) } else { None });
    engine.run(source).map_err(|e| match *e {
        rhai::EvalAltResult::ErrorTerminated(..) => "Skriptet avbröts (avbrutet)".to_string(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain_until_finished(run: &mut ScriptRun, secs: u64) -> Vec<ScriptRequest> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        let mut all = Vec::new();
        while run.finished.is_none() && Instant::now() < deadline {
            all.extend(run.poll());
            std::thread::sleep(Duration::from_millis(10));
        }
        all
    }

    #[test]
    fn expect_send() {
        let src = r##"
            if !wait_for("login: ", 5) { throw "ingen inloggningsprompt"; }
            send("admin\r");
            let n = wait_for_any(["Password:", "denied"], 5);
            if n == 1 { send("hemligt\r"); }
            let banner = read_until("#", 5);
            banner.trim();
            log("banner=" + banner);
            send_all("show clock\r");
        "##;
        let mut r = ScriptRun::start("test".into(), src.into());
        r.feed("Welcome\r\nlogin: ", None);
        std::thread::sleep(Duration::from_millis(100));
        r.feed("Password:", None);
        std::thread::sleep(Duration::from_millis(100));
        r.feed("\r\nRouter v1\r\nrouter#", None);
        let reqs = drain_until_finished(&mut r, 5);
        assert_eq!(r.finished, Some(Ok(())));
        assert_eq!(
            reqs.into_iter().filter(|q| !matches!(q, ScriptRequest::Finished(_))).collect::<Vec<_>>(),
            vec![
                ScriptRequest::Send(b"admin\r".to_vec()),
                ScriptRequest::Send(b"hemligt\r".to_vec()),
                ScriptRequest::Log("banner=Router v1\r\nrouter".into()),
                ScriptRequest::SendAll(b"show clock\r".to_vec()),
            ]
        );
    }

    #[test]
    fn timeout_and_errors_are_reported() {
        let mut r = ScriptRun::start("t".into(), r#"if !wait_for("aldrig", 1) { throw "tidsgräns"; }"#.into());
        drain_until_finished(&mut r, 5);
        assert!(matches!(&r.finished, Some(Err(e)) if e.contains("tidsgräns")), "{:?}", r.finished);

        let mut r = ScriptRun::start("t".into(), "let x = ;".into());
        drain_until_finished(&mut r, 5);
        assert!(matches!(r.finished, Some(Err(_))), "syntaxfel ska rapporteras");
    }

    #[test]
    fn stop_interrupts_waiting_and_loops() {
        let mut r = ScriptRun::start("t".into(), r#"wait_for("x", 60); loop { }"#.into());
        std::thread::sleep(Duration::from_millis(100));
        r.stop();
        drain_until_finished(&mut r, 5);
        assert!(matches!(&r.finished, Some(Err(e)) if e.contains("avbrutet")), "{:?}", r.finished);
    }
}
