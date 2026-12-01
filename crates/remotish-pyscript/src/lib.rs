//! Kör kompatibla Python-skript (crt-skript-API:t, objektmodellen `crt`) i Remotish.
//!
//! Tolken är RustPython (ren Rust, inbäddat standardbibliotek) – ingen
//! system-Python behövs.
//!
//! Översikt:
//! - Applikationen implementerar [`ScriptHost`].
//! - [`ScriptRun::start`] kör ett skript på en egen tråd.
//! - Inkommande sessionsdata matas in med [`ScriptRun::feed`] (eller via en
//!   klonbar [`ScriptFeeder`]) så att `WaitForString`/`ReadString` fungerar.
//! - [`ScriptRun::stop`] avbryter, [`ScriptRun::finished`] ger resultatet.
//!
//! VBScript-skript (crt-skript-API:ts andra skriptspråk) körs på Windows i
//! systemets egen VBScript-motor via Active Scripting, med samma
//! objektmodell, värd och väntesemantik: [`ScriptRun::start_vbscript`]
//! eller [`ScriptRun::start_auto`] som väljer språk utifrån skriptet.
//! JScript (`.js`, `# $language = "JScript"`) körs på samma sätt i
//! Windows JScript-motor: [`ScriptRun::start_jscript`].

mod host;
mod input;
mod runtime;
#[cfg(windows)]
mod vbs;
mod vralib;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use host::{ConnectTarget, ExtValue, ScriptHost, consts, ext_names};

use input::InputState;

/// Felmeddelandet i [`ScriptRun::finished`] när skriptet stoppats.
pub const STOPPED_MESSAGE: &str = "skriptet stoppades";

/// Version som skript ser i `crt.Version`.
pub const CRT_VERSION: &str = "9.7.0 (Remotish)";

/// Skriptspråk som stöds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptLanguage {
    Python,
    VBScript,
    /// Microsofts JScript (Active Scripting).
    JScript,
}

impl ScriptLanguage {
    /// Väljer språk som kompatibla skript förväntar sig: rubrikraden `# $language = "…"` i
    /// början av skriptet avgör, annars filändelsen (`.vbs` = VBScript,
    /// `.py` = Python, `.js` = JScript). `None` om inget av dem ger svar.
    pub fn detect(source: &str, path: &Path) -> Option<Self> {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        for line in source.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let Some(rest) = t.strip_prefix('#') else { break };
            let value = rest
                .trim_start()
                .strip_prefix("$language")
                .and_then(|r| r.trim_start().strip_prefix('='))
                .map(|v| v.trim().trim_matches('"').trim().to_ascii_lowercase());
            match value.as_deref() {
                Some("vbscript") => return Some(Self::VBScript),
                Some("python" | "python3") => return Some(Self::Python),
                Some("jscript" | "javascript") => return Some(Self::JScript),
                _ => {}
            }
        }
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "vbs" => Some(Self::VBScript),
            "py" => Some(Self::Python),
            "js" => Some(Self::JScript),
            _ => None,
        }
    }
}

/// Finns en VBScript-motor på den här datorn? (Alltid `false` utanför
/// Windows; på nyare Windows är VBScript en valfri funktion.)
pub fn vbscript_available() -> bool {
    #[cfg(windows)]
    {
        vbs::available(vbs::Lang::VBScript)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Finns Windows JScript-motor på den här datorn? (Alltid `false` utanför Windows.)
pub fn jscript_available() -> bool {
    #[cfg(windows)]
    {
        vbs::available(vbs::Lang::JScript)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Alla parametrar för en skriptkörning.
#[derive(Debug, Clone, Default)]
pub struct ScriptOptions {
    /// Skriptets källkod.
    pub source: String,
    /// Sökväg (för `crt.ScriptFullName`, `__file__` och felmeddelanden).
    pub path: PathBuf,
    /// Argument (`crt.Arguments`, `sys.argv[1:]`).
    pub args: Vec<String>,
    /// Fliken skriptet startades i (`crt.GetScriptTab()`); `None` = värdens
    /// aktiva flik vid start.
    pub script_tab: Option<usize>,
    /// Miljövariabler som bara skriptet ser. När listan inte är tom ersätts
    /// `os.environ` av en kopia (processens miljö ändras aldrig).
    pub env: Vec<(String, String)>,
}

/// Läge som delas mellan skripttråden, värden och [`ScriptRun`].
pub(crate) struct Shared {
    pub host: Arc<dyn ScriptHost>,
    pub stop: AtomicBool,
    pub input: Mutex<InputState>,
    pub cond: Condvar,
    pub result: Mutex<Option<Result<(), String>>>,
    pub done: Condvar,
    pub last_error: Mutex<String>,
}

/// Utfall av en väntan.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WaitOutcome {
    /// 1-baserat index (0 för `ReadString` utan strängar) och fångad text.
    Matched(usize, String),
    Timeout,
    NotConnected,
    Stopped,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Hur länge en väntan sover mellan kontroller av stopp/anslutning.
const POLL: Duration = Duration::from_millis(50);

impl Shared {
    fn new(host: Arc<dyn ScriptHost>) -> Self {
        Self {
            host,
            stop: AtomicBool::new(false),
            input: Mutex::new(InputState::default()),
            cond: Condvar::new(),
            result: Mutex::new(None),
            done: Condvar::new(),
            last_error: Mutex::new(String::new()),
        }
    }

    /// `Screen.SendSpecial` via värdens `ext` (fel blir skriptfel), annars `send_special`.
    pub fn send_special(&self, tab: usize, name: &str) -> Result<(), String> {
        match self.host.ext(tab, ext_names::SCREEN_SEND_SPECIAL, &[name.to_string()]) {
            Err(e) if e.ends_with("stöds inte av värden") => {
                self.host.send_special(tab, name);
                Ok(())
            }
            r => r.map(|_| ()),
        }
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn input(&self) -> MutexGuard<'_, InputState> {
        lock(&self.input)
    }

    fn feed(&self, tab: usize, data: &str) {
        self.input().tab(tab).feed(data);
        self.cond.notify_all();
    }

    /// Blockerar skripttråden tills någon av `patterns` dykt upp i flikens
    /// buffert, tidsgränsen löpt ut, sessionen kopplats ner eller skriptet
    /// stoppats. `timeout == None` väntar för evigt.
    pub fn wait_for(
        &self,
        tab: usize,
        patterns: &[String],
        timeout: Option<Duration>,
        ignore_case: Option<bool>,
    ) -> WaitOutcome {
        let deadline = timeout.map(|d| Instant::now() + d);
        self.input().tab(tab).waiters += 1;
        let outcome = loop {
            // Värden anropas utanför vårt lås.
            let connected = self.host.connected(tab);
            let mut st = self.input();
            let t = st.tab(tab);
            let ci = ignore_case.unwrap_or(t.ignore_case);
            if let Some((idx, text)) = t.try_take(patterns, ci) {
                break WaitOutcome::Matched(idx, text);
            }
            if self.stopped() {
                break WaitOutcome::Stopped;
            }
            if !connected {
                t.match_index = 0;
                break WaitOutcome::NotConnected;
            }
            let mut slice = POLL;
            if let Some(dl) = deadline {
                let now = Instant::now();
                if now >= dl {
                    t.match_index = 0;
                    break WaitOutcome::Timeout;
                }
                slice = slice.min(dl - now);
            }
            drop(self.cond.wait_timeout(st, slice));
        };
        let mut st = self.input();
        let t = st.tab(tab);
        t.waiters -= 1;
        if !t.synchronous {
            // Utan Synchronous ser skriptet bara data som kommer under väntan.
            t.buf.clear();
        }
        outcome
    }

    /// `Screen.WaitForCursor`: sant om markören flyttats inom tidsgränsen.
    pub fn wait_cursor(&self, tab: usize, timeout: Option<Duration>) -> Result<bool, ()> {
        let start = self.host.cursor(tab);
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            if self.host.cursor(tab) != start {
                return Ok(true);
            }
            if self.stopped() {
                return Err(());
            }
            let mut slice = Duration::from_millis(20);
            if let Some(dl) = deadline {
                let now = Instant::now();
                if now >= dl {
                    return Ok(false);
                }
                slice = slice.min(dl - now);
            }
            let st = self.input();
            drop(self.cond.wait_timeout(st, slice));
        }
    }

    /// `crt.Sleep`: sover men vaknar direkt vid stopp. `Err` = stoppad.
    pub fn sleep(&self, d: Duration) -> Result<(), ()> {
        let deadline = Instant::now() + d;
        loop {
            if self.stopped() {
                return Err(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            let st = self.input();
            drop(self.cond.wait_timeout(st, (deadline - now).min(POLL)));
        }
    }

    fn finish(&self, r: Result<(), String>) {
        *lock(&self.result) = Some(r);
        self.done.notify_all();
    }
}

/// Klonbart handtag för att mata in sessionsdata till ett körande skript
/// från valfri tråd (t.ex. applikationens nätverkstråd).
#[derive(Clone)]
pub struct ScriptFeeder(Arc<Shared>);

impl ScriptFeeder {
    /// Data som tagits emot från fjärrsystemet på fliken (0-baserad).
    /// Blockerar aldrig länge och anropar aldrig värden.
    pub fn feed(&self, tab: usize, data: &str) {
        self.0.feed(tab, data);
    }

    /// Väntar skriptet just nu på data från fliken?
    pub fn is_waiting(&self, tab: usize) -> bool {
        self.0.input().tabs.get(&tab).is_some_and(|t| t.waiters > 0)
    }

    /// Ska data från fliken matas in just nu? (Synchronous eller en väntan
    /// pågår.) Värden kan använda detta för att slippa onödig kopiering.
    pub fn wants_data(&self, tab: usize) -> bool {
        self.0
            .input()
            .tabs
            .get(&tab)
            .is_some_and(|t| t.synchronous || t.waiters > 0)
    }
}

/// En körning av ett skript på en egen tråd.
pub struct ScriptRun {
    shared: Arc<Shared>,
    /// Avbryter motorn (Python: `KeyboardInterrupt`, VBScript:
    /// `InterruptScriptThread`). Anropas upprepat tills skriptet slutat.
    interrupt: Arc<dyn Fn() + Send + Sync>,
    thread: Option<JoinHandle<()>>,
}

impl ScriptRun {
    /// Startar `source` (skriptfil `path`, argument `args`) på en ny tråd.
    pub fn start(
        source: impl Into<String>,
        path: impl Into<PathBuf>,
        args: Vec<String>,
        host: Arc<dyn ScriptHost>,
    ) -> ScriptRun {
        Self::start_with(
            ScriptOptions {
                source: source.into(),
                path: path.into(),
                args,
                ..Default::default()
            },
            host,
        )
    }

    /// Startar med fullständiga [`ScriptOptions`] (Python).
    pub fn start_with(options: ScriptOptions, host: Arc<dyn ScriptHost>) -> ScriptRun {
        let (interrupter, receiver) = runtime::interrupt_channel();
        let interrupter = Mutex::new(interrupter);
        Self::spawn(
            host,
            "remotish-pyscript",
            // RustPython rekurserar djupt; ge tråden gott om stack.
            16 * 1024 * 1024,
            Arc::new(move || lock(&interrupter).interrupt()),
            move |s| runtime::run(options, s, receiver),
        )
    }

    /// Startar ett kompatibelt VBScript (crt-skript-API:t) i Windows egen motor
    /// (egen tråd med COM STA). Utanför Windows, eller om motorn saknas,
    /// slutar körningen direkt med ett fel.
    pub fn start_vbscript(options: ScriptOptions, host: Arc<dyn ScriptHost>) -> ScriptRun {
        Self::start_active_script(options, host, false)
    }

    /// Startar ett kompatibelt JScript (crt-skript-API:t) i Windows JScript-motor, med samma
    /// objektmodell som VBScript och Python.
    pub fn start_jscript(options: ScriptOptions, host: Arc<dyn ScriptHost>) -> ScriptRun {
        Self::start_active_script(options, host, true)
    }

    fn start_active_script(options: ScriptOptions, host: Arc<dyn ScriptHost>, js: bool) -> ScriptRun {
        let name = if js { "remotish-jscript" } else { "remotish-vbscript" };
        #[cfg(windows)]
        {
            let lang = if js { vbs::Lang::JScript } else { vbs::Lang::VBScript };
            let interrupter = Arc::new(vbs::Interrupter::default());
            let i = interrupter.clone();
            Self::spawn(
                host,
                name,
                8 * 1024 * 1024,
                Arc::new(move || i.interrupt()),
                move |s| vbs::run(options, s, interrupter, lang),
            )
        }
        #[cfg(not(windows))]
        {
            let _ = options;
            Self::spawn(host, name, 1024 * 1024, Arc::new(|| {}), move |_| {
                Err(format!("{} stöds bara på Windows", if js { "JScript" } else { "VBScript" }))
            })
        }
    }

    /// Startar med språk enligt [`ScriptLanguage::detect`] (Python om
    /// inget avgör).
    pub fn start_auto(options: ScriptOptions, host: Arc<dyn ScriptHost>) -> ScriptRun {
        match ScriptLanguage::detect(&options.source, &options.path) {
            Some(ScriptLanguage::VBScript) => Self::start_vbscript(options, host),
            Some(ScriptLanguage::JScript) => Self::start_jscript(options, host),
            _ => Self::start_with(options, host),
        }
    }

    fn spawn(
        host: Arc<dyn ScriptHost>,
        name: &str,
        stack: usize,
        interrupt: Arc<dyn Fn() + Send + Sync>,
        body: impl FnOnce(Arc<Shared>) -> Result<(), String> + Send + 'static,
    ) -> ScriptRun {
        let shared = Arc::new(Shared::new(host));
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .stack_size(stack)
            .spawn(move || {
                let s = thread_shared.clone();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(s)))
                    .unwrap_or_else(|e| {
                        let why = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_default();
                        Err(format!("intern panik i skriptmotorn: {why}"))
                    });
                thread_shared.finish(r);
            })
            .expect("kunde inte starta skripttråd");
        ScriptRun {
            shared,
            interrupt,
            thread: Some(thread),
        }
    }

    /// Matar in data som tagits emot på fliken (se [`ScriptFeeder::feed`]).
    pub fn feed(&self, tab: usize, data: &str) {
        self.shared.feed(tab, data);
    }

    /// Klonbart inmatningshandtag.
    pub fn feeder(&self) -> ScriptFeeder {
        ScriptFeeder(self.shared.clone())
    }

    /// Avbryter skriptet: väntande anrop vaknar direkt och ren skriptkod
    /// avbryts (Python: `KeyboardInterrupt` vid nästa bytekodsinstruktion,
    /// VBScript: `InterruptScriptThread`, som inte kan fångas med
    /// `On Error Resume Next`).
    pub fn stop(&self) {
        if self.shared.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.cond.notify_all();
        // RustPythons avbrottsflagga är processglobal och kan "stjälas" av
        // en annan tolk, och en VBScript-motor som ännu inte börjat köra
        // missar avbrottet; skicka därför om tills skriptet avslutats.
        let shared = self.shared.clone();
        let interrupt = self.interrupt.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            while lock(&shared.result).is_none() && Instant::now() < deadline {
                interrupt();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }

    /// `None` medan skriptet kör, annars resultatet. Fel innehåller
    /// Python-traceback, eller [`STOPPED_MESSAGE`] efter [`stop`](Self::stop).
    pub fn finished(&self) -> Option<Result<(), String>> {
        lock(&self.shared.result).clone()
    }

    /// Väntar högst `timeout` på att skriptet ska bli klart.
    pub fn wait(&self, timeout: Duration) -> Option<Result<(), String>> {
        let deadline = Instant::now() + timeout;
        let mut r = lock(&self.shared.result);
        while r.is_none() {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            r = self
                .shared
                .done
                .wait_timeout(r, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        r.clone()
    }

    /// Väntar på att skripttråden avslutas och returnerar resultatet.
    pub fn join(mut self) -> Result<(), String> {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.finished()
            .unwrap_or_else(|| Err("skripttråden avslutades utan resultat".into()))
    }
}

impl Drop for ScriptRun {
    /// Ett skript som släpps utan att vara klart stoppas (tråden kopplas
    /// loss och avslutas själv).
    fn drop(&mut self) {
        if self.thread.is_some() && self.finished().is_none() {
            self.stop();
        }
    }
}
