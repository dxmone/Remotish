//! Skriptad fejkvärd för tester: simulerar flikar med en enkel
//! skärmmodell och en "enhet" (router/skal) som svarar på kommandon.
//! Utdata från enheten matas in asynkront från en simulatortråd, precis
//! som applikationens nätverkstråd skulle göra.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use remotish_pyscript::{ConnectTarget, ScriptFeeder, ScriptHost, ScriptOptions, ScriptRun, consts};

/// En enhet får en inskickad rad och returnerar allt den skriver ut
/// (eko, utdata och ny prompt).
pub type Device = Box<dyn FnMut(&str) -> String + Send>;

/// Enkelt skal: ekar kommandot, skriver svaret och prompten.
pub fn shell_device(prompt: &str, responses: Vec<(&str, &str)>) -> Device {
    let prompt = prompt.to_owned();
    let responses: Vec<(String, String)> =
        responses.into_iter().map(|(a, b)| (a.to_owned(), b.to_owned())).collect();
    Box::new(move |line: &str| {
        let out = responses
            .iter()
            .find(|(c, _)| c == line)
            .map(|(_, o)| o.clone())
            .unwrap_or_default();
        let mut s = format!("{line}\r\n");
        if !out.is_empty() {
            s.push_str(&out);
            s.push_str("\r\n");
        }
        s.push_str(&prompt);
        s
    })
}

pub struct FakeTab {
    pub caption: String,
    pub connected: bool,
    pub lines: Vec<String>,
    pub sent: Vec<u8>,
    pub line_buf: String,
    pub last_cr: bool,
    pub device: Option<Device>,
    pub log_file: Option<PathBuf>,
    pub logging: bool,
    pub selection: String,
}

impl FakeTab {
    pub fn new(caption: &str, connected: bool) -> Self {
        Self {
            caption: caption.into(),
            connected,
            lines: vec![String::new()],
            sent: Vec::new(),
            line_buf: String::new(),
            last_cr: false,
            device: None,
            log_file: None,
            logging: false,
            selection: String::new(),
        }
    }

    pub fn with_device(mut self, d: Device) -> Self {
        self.device = Some(d);
        self
    }

    pub fn with_screen(mut self, text: &str) -> Self {
        self.put(text);
        self
    }

    pub fn sent_str(&self) -> String {
        String::from_utf8_lossy(&self.sent).into_owned()
    }

    /// Skriver text till skärmmodellen (förenklad terminal).
    fn put(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' => self.lines.push(String::new()),
                '\r' => {}
                '\x1b' => {}
                c => self.lines.last_mut().unwrap().push(c),
            }
        }
        if self.lines.len() > ROWS {
            let extra = self.lines.len() - ROWS;
            self.lines.drain(..extra);
        }
    }
}

pub const ROWS: usize = 24;
pub const COLS: usize = 80;

type ConnectFn = Box<dyn FnMut(&str) -> Result<(String, Device, String), String> + Send>;

#[derive(Default)]
pub struct Recorded {
    pub messages: Vec<(String, String, u32)>,
    pub prompts: Vec<(String, String, String, bool)>,
    pub logs: Vec<String>,
    pub clipboard: String,
    pub opened: Vec<PathBuf>,
    pub activations: Vec<usize>,
    pub connects: Vec<(String, ConnectTarget)>,
    pub logging_calls: Vec<(usize, bool, bool)>,
    pub quit: bool,
    /// Anrop till `ScriptHost::ext`: flik, namn, argument.
    pub ext_calls: Vec<(usize, String, Vec<String>)>,
}

pub struct FakeHost {
    pub tabs: Mutex<Vec<FakeTab>>,
    pub active: Mutex<usize>,
    pub rec: Mutex<Recorded>,
    pub prompt_answers: Mutex<VecDeque<Option<String>>>,
    pub box_answers: Mutex<VecDeque<i32>>,
    pub connector: Mutex<Option<ConnectFn>>,
    feeder: Arc<OnceLock<ScriptFeeder>>,
    tx: Mutex<Sender<(usize, String)>>,
}

impl FakeHost {
    pub fn new(tabs: Vec<FakeTab>) -> Arc<Self> {
        let (tx, rx) = channel();
        let host = Arc::new(Self {
            tabs: Mutex::new(tabs),
            active: Mutex::new(0),
            rec: Mutex::new(Recorded::default()),
            prompt_answers: Mutex::new(VecDeque::new()),
            box_answers: Mutex::new(VecDeque::new()),
            connector: Mutex::new(None),
            feeder: Arc::new(OnceLock::new()),
            tx: Mutex::new(tx),
        });
        let weak = Arc::downgrade(&host);
        let feeder = host.feeder.clone();
        std::thread::spawn(move || simulator(weak, feeder, rx));
        host
    }

    /// Startar ett skript mot värden och kopplar in inmatningen.
    pub fn run(self: &Arc<Self>, options: ScriptOptions) -> ScriptRun {
        self.run_with(ScriptRun::start_with, options)
    }

    /// Som [`run`](Self::run) men med valfri startfunktion (t.ex.
    /// `ScriptRun::start_vbscript`).
    pub fn run_with(
        self: &Arc<Self>,
        start: fn(ScriptOptions, Arc<dyn ScriptHost>) -> ScriptRun,
        options: ScriptOptions,
    ) -> ScriptRun {
        let run = start(options, self.clone());
        let _ = self.feeder.set(run.feeder());
        run
    }

    pub fn run_source(self: &Arc<Self>, source: &str) -> ScriptRun {
        self.run(ScriptOptions {
            source: source.into(),
            path: "test.py".into(),
            ..Default::default()
        })
    }

    /// Enhetsutdata "från nätet" (asynkront via simulatortråden).
    pub fn emit(&self, tab: usize, text: &str) {
        let _ = self.tx.lock().unwrap().send((tab, text.to_owned()));
    }

    pub fn sent(&self, tab: usize) -> String {
        self.tabs.lock().unwrap()[tab].sent_str()
    }

    pub fn set_connected(&self, tab: usize, c: bool) {
        self.tabs.lock().unwrap()[tab].connected = c;
    }

    pub fn answer_prompt(&self, a: Option<&str>) {
        self.prompt_answers.lock().unwrap().push_back(a.map(str::to_owned));
    }

    pub fn answer_box(&self, a: i32) {
        self.box_answers.lock().unwrap().push_back(a);
    }

    pub fn set_connector(
        &self,
        f: impl FnMut(&str) -> Result<(String, Device, String), String> + Send + 'static,
    ) {
        *self.connector.lock().unwrap() = Some(Box::new(f));
    }

    pub fn messages(&self) -> Vec<String> {
        self.rec.lock().unwrap().messages.iter().map(|m| m.0.clone()).collect()
    }

    pub fn wait_until(&self, what: &str, timeout: Duration, mut f: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + timeout;
        while !f(self) {
            assert!(Instant::now() < deadline, "tidsgräns: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn simulator(
    host: std::sync::Weak<FakeHost>,
    feeder: Arc<OnceLock<ScriptFeeder>>,
    rx: Receiver<(usize, String)>,
) {
    while let Ok((tab, text)) = rx.recv() {
        let Some(host) = host.upgrade() else { return };
        // Vänta tills skriptet startats och inmatningen kopplats in.
        while feeder.get().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
        host.tabs.lock().unwrap()[tab].put(&text);
        feeder.get().unwrap().feed(tab, &text);
    }
}

impl ScriptHost for FakeHost {
    fn send(&self, tab: usize, data: &[u8]) {
        let mut outputs = Vec::new();
        {
            let mut tabs = self.tabs.lock().unwrap();
            let t = &mut tabs[tab];
            t.sent.extend_from_slice(data);
            for c in String::from_utf8_lossy(data).chars() {
                let was_cr = std::mem::replace(&mut t.last_cr, c == '\r');
                if c == '\r' || c == '\n' {
                    if c == '\n' && was_cr {
                        continue;
                    }
                    let line = std::mem::take(&mut t.line_buf);
                    if let Some(d) = t.device.as_mut() {
                        outputs.push(d(&line));
                    }
                } else {
                    t.line_buf.push(c);
                }
            }
        }
        for o in outputs {
            self.emit(tab, &o);
        }
    }

    fn tab_count(&self) -> usize {
        self.tabs.lock().unwrap().len()
    }

    fn active_tab(&self) -> usize {
        *self.active.lock().unwrap()
    }

    fn activate_tab(&self, tab: usize) {
        *self.active.lock().unwrap() = tab;
        self.rec.lock().unwrap().activations.push(tab);
    }

    fn tab_caption(&self, tab: usize) -> String {
        self.tabs.lock().unwrap()[tab].caption.clone()
    }

    fn connected(&self, tab: usize) -> bool {
        self.tabs.lock().unwrap().get(tab).is_some_and(|t| t.connected)
    }

    fn screen_text(&self, tab: usize) -> String {
        self.tabs.lock().unwrap()[tab].lines.join("\n")
    }

    fn screen_rows(&self, _tab: usize) -> usize {
        ROWS
    }

    fn screen_cols(&self, _tab: usize) -> usize {
        COLS
    }

    fn cursor(&self, tab: usize) -> (usize, usize) {
        let tabs = self.tabs.lock().unwrap();
        let t = &tabs[tab];
        (t.lines.len(), t.lines.last().map_or(0, |l| l.chars().count()) + 1)
    }

    fn selection(&self, tab: usize) -> String {
        self.tabs.lock().unwrap()[tab].selection.clone()
    }

    fn log(&self, msg: &str) {
        self.rec.lock().unwrap().logs.push(msg.to_owned());
    }

    fn message_box(&self, msg: &str, title: &str, buttons: u32) -> i32 {
        self.rec.lock().unwrap().messages.push((msg.into(), title.into(), buttons));
        self.box_answers.lock().unwrap().pop_front().unwrap_or(consts::IDOK)
    }

    fn prompt(&self, msg: &str, title: &str, default: &str, password: bool) -> Option<String> {
        self.rec
            .lock()
            .unwrap()
            .prompts
            .push((msg.into(), title.into(), default.into(), password));
        self.prompt_answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Some(default.to_owned()))
    }

    fn clipboard_set(&self, text: &str) {
        self.rec.lock().unwrap().clipboard = text.to_owned();
    }

    fn clipboard_get(&self) -> String {
        self.rec.lock().unwrap().clipboard.clone()
    }

    fn connect(&self, spec: &str, target: ConnectTarget) -> Result<usize, String> {
        self.rec.lock().unwrap().connects.push((spec.into(), target));
        let (caption, device, banner) = {
            let mut c = self.connector.lock().unwrap();
            let f = c.as_mut().ok_or("ingen anslutare")?;
            f(spec)?
        };
        let tab = {
            let mut tabs = self.tabs.lock().unwrap();
            let reuse = match target {
                ConnectTarget::Tab(t) if !tabs[t].connected => Some(t),
                _ => None,
            };
            let new = FakeTab::new(&caption, true).with_device(device);
            match reuse {
                Some(t) => {
                    tabs[t] = new;
                    t
                }
                None => {
                    tabs.push(new);
                    tabs.len() - 1
                }
            }
        };
        *self.active.lock().unwrap() = tab;
        self.emit(tab, &banner);
        Ok(tab)
    }

    fn disconnect(&self, tab: usize) {
        self.tabs.lock().unwrap()[tab].connected = false;
    }

    fn log_file(&self, tab: usize) -> Option<PathBuf> {
        self.tabs.lock().unwrap()[tab].log_file.clone()
    }

    fn logging(&self, tab: usize) -> bool {
        self.tabs.lock().unwrap()[tab].logging
    }

    fn set_logging(&self, tab: usize, enabled: bool, append: bool, _raw: bool) -> Result<(), String> {
        self.rec.lock().unwrap().logging_calls.push((tab, enabled, append));
        self.tabs.lock().unwrap()[tab].logging = enabled;
        Ok(())
    }

    fn open_path(&self, path: &Path) {
        self.rec.lock().unwrap().opened.push(path.to_owned());
    }

    fn quit(&self) {
        self.rec.lock().unwrap().quit = true;
    }
    fn ext(&self, tab: usize, name: &str, args: &[String]) -> Result<remotish_pyscript::ExtValue, String> {
        use remotish_pyscript::{ExtValue, ext_names as n};
        self.rec.lock().unwrap().ext_calls.push((tab, name.to_string(), args.to_vec()));
        Ok(match name {
            n::TAB_CLONE | n::TAB_CONNECT_SFTP => ExtValue::Int(self.tabs.lock().unwrap().len() as i64 - 1),
            n::SESSION_REMOTE_PORT => ExtValue::Int(2222),
            n::SESSION_LOCKED => ExtValue::Bool(true),
            n::SESSION_PATH => ExtValue::Str("Nät/router1".into()),
            n::COMMAND_WINDOW_GET => ExtValue::Str(format!("cw:{}", args.first().cloned().unwrap_or_default())),
            n::CONFIG_GET => match args.get(1).map(String::as_str) {
                Some("Hostname") => ExtValue::Str("router1".into()),
                Some("[SSH2] Port") => ExtValue::Int(22),
                Some("Port Forward Table V3") => ExtValue::List(vec!["a".into(), "b".into()]),
                Some("Protocol Name") if args[0] == "finns-inte" => return Err("Sessionen finns inte: finns-inte".into()),
                Some(_) => ExtValue::Str(String::new()),
                None => return Err("alternativ saknas".into()),
            },
            n::CONFIG_CONNECT => ExtValue::Int(0),
            n::FILE_TRANSFER if args.first().map(String::as_str) == Some("DownloadFolder") => ExtValue::Str("C:\\Hämtat".into()),
            n::ACTIVE_PRINTER => ExtValue::Str("Microsoft Print to PDF".into()),
            n::WINDOW_GET => match args.first().map(String::as_str) {
                Some("Caption") => ExtValue::Str("Remotish fejk".into()),
                Some("State") => ExtValue::Int(3),
                Some("Active") => ExtValue::Bool(false),
                _ => return Err("Window: okänd egenskap".into()),
            },
            n::GLOBAL_CONFIG_GET => match args.first().map(String::as_str) {
                Some("Paste On Right Button") => ExtValue::Int(1),
                Some("Upload Directory V2") => ExtValue::Str("C:\\Upp".into()),
                other => return Err(format!("Okänt globalt alternativ: {}", other.unwrap_or_default())),
            },
            n::HOST_KEY_DATABASE => ExtValue::Str(fake_known_hosts().display().to_string()),
            _ => ExtValue::None,
        })
    }
}

/// Fejkvärdens värdnyckeldatabas (VRALib `GlobalConfig.HostKeyDatabase`); appens riktiga rörs aldrig.
pub fn fake_known_hosts() -> PathBuf {
    std::env::temp_dir().join(format!("remotish-pyscript-fake-known_hosts-{}", std::process::id()))
}

/// Unik temporär katalog för ett test.
pub fn temp_dir(name: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("remotish-pyscript-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Väntar på att ett skript avslutas (med generös tidsgräns).
pub fn finish(run: &ScriptRun) -> Result<(), String> {
    run.wait(Duration::from_secs(60)).expect("skriptet blev inte klart i tid")
}

/// Finns VBScript-motorn? Saknas den hoppas testet över med ett
/// meddelande – utom när `REMOTISH_REQUIRE_INTEGRATION` är satt, då är det
/// ett fel.
pub fn vbscript_or_skip() -> bool {
    if remotish_pyscript::vbscript_available() {
        return true;
    }
    if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
        panic!("VBScript-motorn saknas (vbscript.dll) men REMOTISH_REQUIRE_INTEGRATION är satt");
    }
    eprintln!("hoppar över: VBScript-motorn saknas på den här datorn");
    false
}

impl FakeHost {
    /// Kör ett VBScript (`test.vbs`).
    pub fn run_vbs(self: &Arc<Self>, source: &str) -> ScriptRun {
        self.run_vbs_with(ScriptOptions { source: source.into(), path: "test.vbs".into(), ..Default::default() })
    }

    pub fn run_vbs_with(self: &Arc<Self>, options: ScriptOptions) -> ScriptRun {
        self.run_with(ScriptRun::start_vbscript, options)
    }
}
