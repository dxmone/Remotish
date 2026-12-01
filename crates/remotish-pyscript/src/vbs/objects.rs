//! crt-skript-API:ts objektmodell (`crt`, `Screen`, `Session`, `Tab` …) som
//! `IDispatch`-objekt för VBScript. Allt delegerar till samma
//! [`ScriptHost`](crate::ScriptHost) och väntelogik som Python-motorn.
//!
//! Objekten lever enbart på skripttråden (COM STA) och delar körningens
//! [`Ctx`] via `Rc`. Medlemmar slås upp skiftlägesokänsligt; DISPID är
//! index i medlemstabellen + 1 (0 = standardvärdet).

use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::{
    DISP_E_EXCEPTION, DISP_E_MEMBERNOTFOUND, DISP_E_UNKNOWNNAME, E_FAIL, E_INVALIDARG, E_NOTIMPL,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CLSIDFromProgID, CoCreateInstance,
    DISPATCH_FLAGS, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPATCH_PROPERTYPUTREF, DISPPARAMS, EXCEPINFO,
    IDispatch, IDispatch_Impl, ITypeInfo,
};
use windows::Win32::System::Diagnostics::Debug::ActiveScript::IActiveScript;
use windows::Win32::System::Variant::{VARIANT, VariantClear};
use windows_core::{BSTR, GUID, Interface, PCWSTR, implement};

use super::variant::{Val, from_variant, write_result};
use crate::host::{ConnectTarget, ExtValue, ext_names};
use crate::{CRT_VERSION, STOPPED_MESSAGE, Shared, WaitOutcome, lock};

/// Ett `SessionConfiguration`-objekt: sessionens namn (eller fliken för `Session.Config`) och
/// ändringar som ännu inte sparats.
pub(crate) struct ConfigState {
    name: String,
    tab: Option<usize>,
    pending: RefCell<Vec<(String, Val)>>,
}

/// Argument till [`crate::ScriptHost::ext`]: listor kodas, sant/falskt blir 1/0.
fn ext_arg(v: &Val) -> String {
    match v {
        Val::Array(a) => ExtValue::encode_list(&a.iter().map(Val::to_text).collect::<Vec<_>>()),
        Val::Bool(b) => if *b { "1".into() } else { "0".into() },
        other => other.to_text(),
    }
}

fn ext_val(v: ExtValue) -> Val {
    match v {
        ExtValue::None => Val::Empty,
        ExtValue::Bool(b) => Val::Bool(b),
        ExtValue::Int(i) => Val::Int(i),
        ExtValue::Str(s) => Val::Str(s),
        ExtValue::List(l) => Val::Array(l.into_iter().map(Val::Str).collect()),
    }
}

/// `SCRIPTTHREADID_CURRENT` (saknas som konstant i `windows`).
const SCRIPTTHREADID_CURRENT: u32 = 0xFFFF_FFFF;

/// Namnet på det dolda objekt som ger inledningen ersättare för
/// `MsgBox`, `InputBox` och `CreateObject`.
pub(crate) const GLOBALS_ITEM: &str = "RemotishGlobals";

/// Läge för en körning som delas av alla objekt.
pub(crate) struct Ctx {
    pub shared: Arc<Shared>,
    pub path: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub script_tab: Rc<Cell<usize>>,
    /// Satt när skriptet anropat `crt.Quit` (räknas som lyckat slut).
    pub quit: Cell<bool>,
    /// Motorn (för att avbryta vid `crt.Quit`). Töms när körningen slutar
    /// så att referenscykeln motor → objekt → `Ctx` bryts.
    pub engine: RefCell<Option<IActiveScript>>,
    clipboard_format: RefCell<String>,
    /// VRALib-objektens `IDispatch` (för att känna igen dem som argument, t.ex.
    /// `PortForwards.Add pf`). Töms när körningen slutar.
    pub vra_objs: RefCell<Vec<(IDispatch, crate::vralib::VObj)>>,
}

impl Ctx {
    pub fn new(
        shared: Arc<Shared>,
        path: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        script_tab: usize,
    ) -> Self {
        Self {
            shared,
            path,
            args,
            env,
            script_tab: Rc::new(Cell::new(script_tab)),
            quit: Cell::new(false),
            engine: RefCell::new(None),
            clipboard_format: RefCell::new("CF_TEXT".into()),
            vra_objs: RefCell::new(Vec::new()),
        }
    }

    /// Avbryter skriptet från dess egen tråd. Till skillnad från ett
    /// körfel går det inte att fånga med `On Error Resume Next`.
    pub fn abort(&self) {
        if let Some(e) = self.engine.borrow().as_ref() {
            let ei = EXCEPINFO::default();
            unsafe {
                let _ = e.InterruptScriptThread(SCRIPTTHREADID_CURRENT, &ei, 0);
            }
        }
    }

    fn env_var(&self, name: &str) -> Option<&str> {
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Vilken flik ett `Screen`/`Session`-objekt gäller.
#[derive(Clone)]
pub(crate) enum TabRef {
    /// `crt.Screen`/`crt.Session`: den aktiva fliken vid varje anrop.
    Active,
    /// Bunden till en flik (`Tab.Screen`); kan flyttas av `Session.Connect`.
    Bound(Rc<Cell<usize>>),
}

/// Objekttyperna i modellen.
pub(crate) enum Obj {
    Crt,
    Screen(TabRef),
    Session(TabRef),
    Tab(Rc<Cell<usize>>),
    Dialog,
    Clipboard,
    Arguments,
    Window,
    /// Ger ersättare för `MsgBox`, `InputBox` och `CreateObject`.
    Globals,
    /// En sådan ersättare: standardmedlemmen anropar funktionen.
    Func(&'static str),
    /// `crt.CommandWindow`.
    CommandWindow,
    /// `crt.FileTransfer`.
    FileTransfer,
    /// `SessionConfiguration` (`crt.OpenSessionConfiguration`, `Session.Config`).
    Config(Rc<ConfigState>),
    /// `WScript.Shell` där `Run` och `SpecialFolders` går via värden;
    /// övriga medlemmar skickas vidare till det riktiga objektet.
    Shell(IDispatch),
    /// `crt.Config` (GlobalConfiguration).
    GlobalConfiguration,
    /// Ett VRALib-objekt (`CreateObject("VRALib.Connection")` …), se `vralib.rs`.
    Vra(crate::vralib::VObj),
}

const CRT: &[&str] = &[
    "Screen", "Session", "Dialog", "Clipboard", "Arguments", "Window", "ScriptFullName", "Version",
    "Sleep", "GetTab", "GetActiveTab", "GetScriptTab", "GetTabCount", "Quit", "GetLastError",
    "GetLastErrorMessage", "ClearLastError", "CommandWindow", "FileTransfer", "ActivePrinter",
    "OpenSessionConfiguration", "Config",
];
const SCREEN: &[&str] = &[
    "Send", "SendKeys", "SendSpecial", "WaitForString", "WaitForStrings", "ReadString",
    "WaitForCursor", "WaitForKey", "Get", "Get2", "Clear", "CurrentRow", "CurrentColumn", "Rows",
    "Columns", "Selection", "MatchIndex", "Synchronous", "IgnoreCase", "IgnoreEscape", "Print",
];
const SESSION: &[&str] = &[
    "Connected", "Connect", "ConnectInTab", "Disconnect", "Log", "LogUsingSessionOptions",
    "Logging", "LogFileName", "RemoteAddress", "RemotePort", "LocalAddress", "Path", "Label",
    "Locked", "Lock", "Unlock", "SetStatusText", "Print", "Config",
];
const TAB: &[&str] = &[
    "Screen", "Session", "Index", "Caption", "Activate", "Clone", "Close", "ConnectSftp", "ResetCaption",
];
const DIALOG: &[&str] = &["MessageBox", "Prompt", "FileOpenDialog", "FileSaveDialog"];
const CLIPBOARD: &[&str] = &[
    "Text", "Format", "CF_TEXT", "CF_OEMTEXT", "CF_UNICODETEXT", "VDS_TEXT", "DEFAULTFORMAT",
];
const COMMAND_WINDOW: &[&str] = &[
    "Text", "Visible", "SendToAllSessions", "SendToAllSessons", "SendCharactersImmediately", "Send",
];
const FILE_TRANSFER: &[&str] = &[
    "DownloadFolder", "ZmodemUploadAscii", "AddToUploadList", "ClearUploadList", "SendXmodem",
    "ReceiveXmodem", "SendYmodem", "ReceiveYmodem", "SendKermit", "ReceiveKermit",
];
const CONFIG: &[&str] = &["GetOption", "SetOption", "Save", "ConnectInTab"];
const GLOBAL_CONFIGURATION: &[&str] = &["Config", "GetOption", "SetOption", "Save"];
const ARGUMENTS: &[&str] = &["Count", "GetArg", "Item"];
const WINDOW: &[&str] = &["Caption", "State", "Active", "Show", "Activate"];
const GLOBALS: &[&str] = &["MsgBox", "InputBox", "CreateObject"];
const SHELL: &[&str] = &["Run", "SpecialFolders"];

/// DISPID-bas för de medlemmar `Shell` tar över (krockar inte med
/// WScript.Shell:s egna).
const SHELL_BASE: i32 = 0x5245_0000;

impl Obj {
    fn members(&self) -> std::borrow::Cow<'static, [&'static str]> {
        if let Obj::Vra(o) = self {
            let (p, m) = o.members();
            return std::borrow::Cow::Owned(p.iter().chain(m).copied().collect());
        }
        std::borrow::Cow::Borrowed(match self {
            Obj::Crt => CRT,
            Obj::Screen(_) => SCREEN,
            Obj::Session(_) => SESSION,
            Obj::Tab(_) => TAB,
            Obj::Dialog => DIALOG,
            Obj::Clipboard => CLIPBOARD,
            Obj::Arguments => ARGUMENTS,
            Obj::Window => WINDOW,
            Obj::Globals => GLOBALS,
            Obj::Func(_) => &[],
            Obj::Shell(_) => SHELL,
            Obj::CommandWindow => COMMAND_WINDOW,
            Obj::FileTransfer => FILE_TRANSFER,
            Obj::Config(_) => CONFIG,
            Obj::GlobalConfiguration => GLOBAL_CONFIGURATION,
            Obj::Vra(_) => &[],
        })
    }
}

/// Fel från en metod; blir ett VBScript-körfel (`Err.Description`).
pub(crate) enum Fail {
    Msg(String),
    Stopped,
    NotFound,
}

impl Fail {
    fn msg(s: impl Into<String>) -> Self {
        Fail::Msg(s.into())
    }
}

type Res = Result<Val, Fail>;

/// Ett COM-objekt i modellen.
#[implement(IDispatch)]
pub(crate) struct Disp {
    obj: Obj,
    ctx: Rc<Ctx>,
}

pub(crate) fn new_obj(obj: Obj, ctx: &Rc<Ctx>) -> IDispatch {
    Disp { obj, ctx: ctx.clone() }.into()
}

/// `IDispatch` för ett VRALib-objekt (registreras så att det känns igen som argument).
fn vra_disp(o: crate::vralib::VObj, ctx: &Rc<Ctx>) -> IDispatch {
    let d = new_obj(Obj::Vra(o.clone()), ctx);
    ctx.vra_objs.borrow_mut().push((d.clone(), o));
    d
}

fn obj(o: Obj, ctx: &Rc<Ctx>) -> Res {
    Ok(Val::Obj(new_obj(o, ctx)))
}

/// Argument `i` (saknas = `Empty`).
fn arg(args: &[Val], i: usize) -> Val {
    args.get(i).cloned().unwrap_or_default()
}

fn text(args: &[Val], i: usize) -> String {
    arg(args, i).to_text()
}

fn flag(args: &[Val], i: usize) -> bool {
    !arg(args, i).is_missing() && arg(args, i).to_bool()
}

/// Tidsgräns i sekunder (eller ms), 0 = för evigt.
fn timeout(t: &Val, ms: bool) -> Option<Duration> {
    let t = t.to_f64();
    if t <= 0.0 {
        return None;
    }
    let ms = if ms { t } else { t * 1000.0 };
    Some(Duration::from_millis((ms as u64).max(1)))
}

/// Tolkar `(array, [timeout], [ci], [ms])` eller `(s1, s2, …, [timeout] …)`.
fn wait_args(args: &[Val]) -> (Vec<String>, Option<Duration>, Option<bool>) {
    let (strings, rest): (Vec<String>, &[Val]) = match args.first() {
        Some(Val::Array(a)) => (a.iter().map(Val::to_text).collect(), &args[1..]),
        _ => {
            let n = args.iter().take_while(|a| matches!(a, Val::Str(_))).count();
            (args[..n].iter().map(Val::to_text).collect(), &args[n..])
        }
    };
    let ms = flag(rest, 2);
    let ci = (!arg(rest, 1).is_missing()).then(|| arg(rest, 1).to_bool());
    (strings, timeout(&arg(rest, 0), ms), ci)
}

impl Disp {
    fn shared(&self) -> &Shared {
        &self.ctx.shared
    }

    fn tab_of(&self, r: &TabRef) -> usize {
        match r {
            TabRef::Active => self.shared().host.active_tab(),
            TabRef::Bound(c) => c.get(),
        }
    }

    fn new_tab(&self, idx: usize) -> Res {
        obj(Obj::Tab(Rc::new(Cell::new(idx))), &self.ctx)
    }

    /// Anropar värdens [`crate::ScriptHost::ext`]; ett fel blir ett körfel i skriptet.
    fn ext(&self, tab: usize, name: &str, args: &[String]) -> Res {
        let r = self.shared().host.ext(tab, name, args);
        if self.shared().stopped() {
            return Err(Fail::Stopped);
        }
        r.map(ext_val).map_err(Fail::Msg)
    }

    fn command_window(&self, name: &str, args: &[Val], put: bool) -> Res {
        let tab = self.shared().host.active_tab();
        match (name, put) {
            ("Send", _) => self.ext(tab, ext_names::COMMAND_WINDOW_SEND, &[]),
            (_, true) => {
                let prop = if name == "SendToAllSessons" { "SendToAllSessions" } else { name };
                self.ext(tab, ext_names::COMMAND_WINDOW_SET, &[prop.into(), ext_arg(&args.last().cloned().unwrap_or_default())])
            }
            (_, false) => {
                let prop = if name == "SendToAllSessons" { "SendToAllSessions" } else { name };
                self.ext(tab, ext_names::COMMAND_WINDOW_GET, &[prop.into()])
            }
        }
    }

    fn file_transfer(&self, name: &str, args: &[Val], put: bool) -> Res {
        let tab = self.shared().host.active_tab();
        let op = match (name, put) {
            ("DownloadFolder", true) => "SetDownloadFolder",
            ("ZmodemUploadAscii", true) => "SetZmodemUploadAscii",
            (n, _) => n,
        };
        let mut a = vec![op.to_string()];
        a.extend(args.iter().map(ext_arg));
        self.ext(tab, ext_names::FILE_TRANSFER, &a)
    }

    fn config(&self, c: &Rc<ConfigState>, name: &str, args: &[Val]) -> Res {
        let tab = c.tab.unwrap_or_else(|| self.shared().host.active_tab());
        let pairs = || {
            let mut out = vec![c.name.clone()];
            for (k, v) in c.pending.borrow().iter() {
                out.push(k.clone());
                out.push(ext_arg(v));
            }
            out
        };
        match name {
            "GetOption" => {
                let opt = text(args, 0);
                if let Some((_, v)) = c.pending.borrow().iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(&opt)) {
                    return Ok(v.clone());
                }
                self.ext(tab, ext_names::CONFIG_GET, &[c.name.clone(), opt])
            }
            "SetOption" => {
                c.pending.borrow_mut().push((text(args, 0), arg(args, 1)));
                Ok(Val::Empty)
            }
            "Save" => {
                let r = self.ext(tab, ext_names::CONFIG_SAVE, &pairs());
                c.pending.borrow_mut().clear();
                r
            }
            "ConnectInTab" => match self.ext(tab, ext_names::CONFIG_CONNECT, &pairs())? {
                Val::Int(t) => self.new_tab(t as usize),
                _ => Err(Fail::msg("ConnectInTab: ingen flik")),
            },
            _ => Err(Fail::NotFound),
        }
    }

    /// Anropar medlemmen `name` ("" = standardvärdet). `put` = tilldelning,
    /// då är värdet sista argumentet.
    fn call(&self, name: &str, args: Vec<Val>, put: bool) -> Res {
        match &self.obj {
            Obj::Crt => self.crt(name, &args),
            Obj::Screen(r) => self.screen(self.tab_of(r), name, &args, put),
            Obj::Session(r) => self.session(r, name, &args, put),
            Obj::Tab(c) => self.tab(c, name, &args, put),
            Obj::CommandWindow => self.command_window(name, &args, put),
            Obj::FileTransfer => self.file_transfer(name, &args, put),
            Obj::Config(c) => self.config(c, name, &args),
            Obj::Dialog => self.dialog(name, &args),
            Obj::Clipboard => self.clipboard(name, &args, put),
            Obj::Arguments => self.arguments(name, &args),
            Obj::Window => self.window(name, &args, put),
            Obj::Globals => match GLOBALS.iter().find(|g| **g == name) {
                Some(g) => obj(Obj::Func(g), &self.ctx),
                None => Err(Fail::NotFound),
            },
            Obj::Func(f) if name.is_empty() => self.function(f, &args),
            Obj::Func(_) => Err(Fail::NotFound),
            Obj::Shell(_) => self.shell(name, &args),
            Obj::GlobalConfiguration => self.global_configuration(name, &args),
            Obj::Vra(o) => self.vra(o, name, args, put),
        }
    }

    /// `crt.Config`: globala alternativ (namnen i `Global.ini`) via värden.
    fn global_configuration(&self, name: &str, args: &[Val]) -> Res {
        let tab = self.shared().host.active_tab();
        match name {
            "Config" => obj(Obj::GlobalConfiguration, &self.ctx),
            "GetOption" => self.ext(tab, ext_names::GLOBAL_CONFIG_GET, &[text(args, 0)]),
            "SetOption" => self.ext(tab, ext_names::GLOBAL_CONFIG_SET, &[text(args, 0), ext_arg(&arg(args, 1))]),
            "Save" => self.ext(tab, ext_names::GLOBAL_CONFIG_SAVE, &[]),
            _ => Err(Fail::NotFound),
        }
    }

    /// Anrop till ett VRALib-objekt (samma kod som i Python).
    fn vra(&self, o: &crate::vralib::VObj, name: &str, args: Vec<Val>, put: bool) -> Res {
        use crate::vralib::{V, VErr};
        fn to_v(v: Val, ctx: &Ctx) -> V {
            match v {
                Val::Obj(d) => ctx
                    .vra_objs
                    .borrow()
                    .iter()
                    .find(|(x, _)| x.as_raw() == d.as_raw())
                    .map_or(V::Empty, |(_, o)| V::Obj(o.clone())),
                Val::Empty | Val::Null => V::Empty,
                Val::Bool(b) => V::Bool(b),
                Val::Int(i) => V::Int(i),
                Val::Num(f) => V::Num(f),
                Val::Str(s) => V::Str(s),
                Val::Array(a) => V::List(a.into_iter().map(|x| to_v(x, ctx)).collect()),
                Val::Bytes(b) => V::Bytes(b),
                Val::Date(d) => super::variant::ole_to_unix(d).map_or(V::Empty, V::Date),
            }
        }
        fn from_v(v: V, ctx: &Rc<Ctx>) -> Val {
            match v {
                V::Empty => Val::Empty,
                V::Bool(b) => Val::Bool(b),
                V::Int(i) => Val::Int(i),
                V::Num(f) => Val::Num(f),
                V::Str(s) => Val::Str(s),
                V::List(l) => Val::Array(l.into_iter().map(|x| from_v(x, ctx)).collect()),
                V::Obj(o) => Val::Obj(vra_disp(o, ctx)),
                V::Bytes(b) => Val::Bytes(b),
                V::Date(t) => Val::Date(super::variant::unix_to_ole(t)),
            }
        }
        let args = args.into_iter().map(|a| to_v(a, &self.ctx)).collect();
        match o.invoke(name, args, put, self.shared()) {
            Ok(v) => Ok(from_v(v, &self.ctx)),
            Err(VErr::Msg(m)) => Err(Fail::Msg(m)),
            Err(VErr::Stopped) => Err(Fail::Stopped),
            Err(VErr::NotFound) => Err(Fail::NotFound),
        }
    }

    fn crt(&self, name: &str, args: &[Val]) -> Res {
        let s = self.shared();
        let ctx = &self.ctx;
        match name {
            "Screen" => obj(Obj::Screen(TabRef::Active), ctx),
            "Session" => obj(Obj::Session(TabRef::Active), ctx),
            "Dialog" => obj(Obj::Dialog, ctx),
            "Clipboard" => obj(Obj::Clipboard, ctx),
            "Arguments" if !args.is_empty() => self.arguments("GetArg", args),
            "Arguments" => obj(Obj::Arguments, ctx),
            "Window" => obj(Obj::Window, ctx),
            "ScriptFullName" => Ok(Val::Str(ctx.path.clone())),
            "Version" => Ok(Val::Str(CRT_VERSION.into())),
            "Sleep" => {
                let ms = arg(args, 0).to_f64().max(0.0);
                s.sleep(Duration::from_secs_f64(ms / 1000.0)).map_err(|()| Fail::Stopped)?;
                Ok(Val::Empty)
            }
            "GetTabCount" => Ok(Val::Int(s.host.tab_count() as i64)),
            "GetTab" => {
                let i = arg(args, 0).to_i64();
                if i < 1 || i > s.host.tab_count() as i64 {
                    return Err(Fail::msg(format!("GetTab: invalid tab index {i}")));
                }
                self.new_tab(i as usize - 1)
            }
            "GetActiveTab" => self.new_tab(s.host.active_tab()),
            "GetScriptTab" => obj(Obj::Tab(ctx.script_tab.clone()), ctx),
            "Quit" => {
                s.host.quit();
                ctx.quit.set(true);
                ctx.abort();
                Err(Fail::msg("crt.Quit"))
            }
            "GetLastError" => Ok(Val::Int(if lock(&s.last_error).is_empty() { 0 } else { 1 })),
            "GetLastErrorMessage" => Ok(Val::Str(lock(&s.last_error).clone())),
            "ClearLastError" => {
                lock(&s.last_error).clear();
                Ok(Val::Empty)
            }
            "CommandWindow" => obj(Obj::CommandWindow, ctx),
            "Config" => obj(Obj::GlobalConfiguration, ctx),
            "FileTransfer" => obj(Obj::FileTransfer, ctx),
            // `crt.ActivePrinter = "namn"` (värdet är sista argumentet) eller läsning.
            "ActivePrinter" => {
                let a: Vec<String> = args.last().map(|v| vec![v.to_text()]).unwrap_or_default();
                self.ext(s.host.active_tab(), ext_names::ACTIVE_PRINTER, &a)
            }
            "OpenSessionConfiguration" => {
                let name = text(args, 0);
                if !name.is_empty() {
                    self.ext(s.host.active_tab(), ext_names::CONFIG_GET, &[name.clone(), "Protocol Name".into()])?;
                }
                obj(Obj::Config(Rc::new(ConfigState { name, tab: None, pending: RefCell::new(Vec::new()) })), ctx)
            }
            _ => Err(Fail::NotFound),
        }
    }

    fn wait(&self, tab: usize, args: &[Val], first_only: bool) -> Result<(usize, String), Fail> {
        let (mut strings, timeout, ci) = wait_args(args);
        if first_only {
            strings.truncate(1);
        }
        match self.shared().wait_for(tab, &strings, timeout, ci) {
            WaitOutcome::Matched(i, t) => Ok((i, t)),
            WaitOutcome::Timeout => Ok((0, String::new())),
            WaitOutcome::NotConnected => Err(Fail::msg("Screen: Session is not connected")),
            WaitOutcome::Stopped => Err(Fail::Stopped),
        }
    }

    fn screen(&self, tab: usize, name: &str, args: &[Val], put: bool) -> Res {
        let s = self.shared();
        let host = &s.host;
        match name {
            "Synchronous" | "IgnoreCase" | "IgnoreEscape" => {
                let mut st = s.input();
                let t = st.tab(tab);
                let field = match name {
                    "Synchronous" => &mut t.synchronous,
                    "IgnoreCase" => &mut t.ignore_case,
                    _ => &mut t.ignore_escape,
                };
                if put {
                    let v = args.last().is_some_and(Val::to_bool);
                    *field = v;
                    if name == "Synchronous" && !v {
                        t.buf.clear();
                    }
                    Ok(Val::Empty)
                } else {
                    Ok(Val::Bool(*field))
                }
            }
            "Send" => {
                let data = text(args, 0);
                if flag(args, 1) {
                    host.print_to_screen(tab, &data);
                } else {
                    host.send(tab, data.as_bytes());
                }
                Ok(Val::Empty)
            }
            "SendKeys" => {
                host.send(tab, translate_keys(&text(args, 0)).as_bytes());
                Ok(Val::Empty)
            }
            "SendSpecial" => {
                s.send_special(tab, &text(args, 0)).map_err(Fail::Msg)?;
                Ok(Val::Empty)
            }
            "Clear" => {
                host.send_special(tab, "MENU_CLEAR_SCREEN");
                Ok(Val::Empty)
            }
            "WaitForString" => Ok(Val::Bool(self.wait(tab, args, true)?.0 > 0)),
            "WaitForStrings" => Ok(Val::Int(self.wait(tab, args, false)?.0 as i64)),
            "ReadString" => Ok(Val::Str(self.wait(tab, args, false)?.1)),
            "WaitForCursor" => {
                let t = timeout(&arg(args, 0), flag(args, 1));
                Ok(Val::Bool(s.wait_cursor(tab, t).map_err(|()| Fail::Stopped)?))
            }
            "WaitForKey" => {
                // Tangentbordsinmatning till skript stöds inte; vänta ut tidsgränsen.
                if let Some(t) = timeout(&arg(args, 0), flag(args, 1)) {
                    s.sleep(t).map_err(|()| Fail::Stopped)?;
                }
                Ok(Val::Bool(false))
            }
            "Get" | "Get2" => {
                let n = |i| arg(args, i).to_i64();
                let region = screen_region(
                    &host.screen_text(tab),
                    host.screen_rows(tab),
                    host.screen_cols(tab),
                    (n(0), n(1), n(2), n(3)),
                );
                Ok(Val::Str(region.join(if name == "Get" { "" } else { "\r\n" })))
            }
            "CurrentRow" => Ok(Val::Int(host.cursor(tab).0 as i64)),
            "CurrentColumn" => Ok(Val::Int(host.cursor(tab).1 as i64)),
            "Rows" => Ok(Val::Int(host.screen_rows(tab) as i64)),
            "Columns" => Ok(Val::Int(host.screen_cols(tab) as i64)),
            "Selection" => Ok(Val::Str(host.selection(tab))),
            "MatchIndex" => Ok(Val::Int(s.input().tab(tab).match_index as i64)),
            "Print" => self.ext(tab, ext_names::SCREEN_PRINT, &[]),
            _ => Err(Fail::NotFound),
        }
    }

    fn connect(&self, spec: &str, target: ConnectTarget) -> Result<usize, Fail> {
        let s = self.shared();
        match s.host.connect(spec, target) {
            Ok(t) => {
                lock(&s.last_error).clear();
                Ok(t)
            }
            Err(e) => {
                *lock(&s.last_error) = e.clone();
                Err(Fail::Msg(if e.is_empty() { "Connection failed".into() } else { e }))
            }
        }
    }

    fn session(&self, r: &TabRef, name: &str, args: &[Val], put: bool) -> Res {
        let host = &self.shared().host;
        let tab = self.tab_of(r);
        match name {
            "Connected" => Ok(Val::Bool(host.connected(tab))),
            "Connect" => {
                let t = self.connect(&text(args, 0), ConnectTarget::Tab(tab))?;
                if let TabRef::Bound(c) = r {
                    c.set(t);
                }
                Ok(Val::Empty)
            }
            "ConnectInTab" => {
                let t = self.connect(&text(args, 0), ConnectTarget::NewTab)?;
                self.new_tab(t)
            }
            "Disconnect" => {
                host.disconnect(tab);
                Ok(Val::Empty)
            }
            "Log" | "LogUsingSessionOptions" => {
                let (start, append, raw) = if name == "Log" {
                    (flag(args, 0), flag(args, 1), flag(args, 2))
                } else {
                    (true, true, false)
                };
                host.set_logging(tab, start, append, raw).map_err(Fail::Msg)?;
                Ok(Val::Empty)
            }
            "Logging" => Ok(Val::Bool(host.logging(tab))),
            "LogFileName" if put => {
                host.set_log_file(tab, &args.last().map(Val::to_text).unwrap_or_default());
                Ok(Val::Empty)
            }
            "LogFileName" => Ok(Val::Str(
                host.log_file(tab).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            )),
            "RemoteAddress" => Ok(Val::Str(host.remote_address(tab))),
            "RemotePort" => self.ext(tab, ext_names::SESSION_REMOTE_PORT, &[]),
            "LocalAddress" => self.ext(tab, ext_names::SESSION_LOCAL_ADDRESS, &[]),
            "Path" => self.ext(tab, ext_names::SESSION_PATH, &[]),
            "Label" => self.ext(tab, ext_names::SESSION_LABEL, &[]),
            "Locked" => self.ext(tab, ext_names::SESSION_LOCKED, &[]),
            "Lock" => self.ext(tab, ext_names::SESSION_LOCK, &[text(args, 0), ext_arg(&Val::Bool(flag(args, 1)))]),
            "Unlock" => self.ext(tab, ext_names::SESSION_UNLOCK, &[text(args, 0)]),
            "SetStatusText" => self.ext(tab, ext_names::SESSION_SET_STATUS_TEXT, &[text(args, 0)]),
            "Print" => self.ext(tab, ext_names::SESSION_PRINT, &[]),
            "Config" => obj(Obj::Config(Rc::new(ConfigState { name: String::new(), tab: Some(tab), pending: RefCell::new(Vec::new()) })), &self.ctx),
            _ => Err(Fail::NotFound),
        }
    }

    fn tab(&self, idx: &Rc<Cell<usize>>, name: &str, args: &[Val], put: bool) -> Res {
        let ctx = &self.ctx;
        match name {
            "Caption" if put => self.ext(idx.get(), ext_names::TAB_SET_CAPTION, &[args.last().map(Val::to_text).unwrap_or_default()]),
            "Clone" => match self.ext(idx.get(), ext_names::TAB_CLONE, &[])? {
                Val::Int(t) => self.new_tab(t as usize),
                _ => Err(Fail::msg("Clone: ingen flik")),
            },
            "ConnectSftp" => match self.ext(idx.get(), ext_names::TAB_CONNECT_SFTP, &[])? {
                Val::Int(t) => self.new_tab(t as usize),
                _ => Err(Fail::msg("ConnectSftp: ingen flik")),
            },
            "Close" => self.ext(idx.get(), ext_names::TAB_CLOSE, &[]),
            "ResetCaption" => self.ext(idx.get(), ext_names::TAB_RESET_CAPTION, &[]),
            "Screen" => obj(Obj::Screen(TabRef::Bound(idx.clone())), ctx),
            "Session" => obj(Obj::Session(TabRef::Bound(idx.clone())), ctx),
            "Index" => Ok(Val::Int(idx.get() as i64 + 1)),
            "Caption" => Ok(Val::Str(self.shared().host.tab_caption(idx.get()))),
            "Activate" => {
                self.shared().host.activate_tab(idx.get());
                Ok(Val::Empty)
            }
            _ => Err(Fail::NotFound),
        }
    }

    fn dialog(&self, name: &str, args: &[Val]) -> Res {
        let host = &self.shared().host;
        match name {
            "MessageBox" => {
                let r = host.message_box(&text(args, 0), &text(args, 1), arg(args, 2).to_i64() as u32);
                Ok(Val::Int(r as i64))
            }
            "Prompt" => Ok(Val::Str(
                host.prompt(&text(args, 0), &text(args, 1), &text(args, 2), flag(args, 3))
                    .unwrap_or_default(),
            )),
            "FileOpenDialog" => Ok(Val::Str(
                host.file_open_dialog(&text(args, 0), &text(args, 1), &text(args, 2), &text(args, 3))
                    .unwrap_or_default(),
            )),
            // FileSaveDialog(title, filter, defaultFilename).
            "FileSaveDialog" => self.ext(host.active_tab(), ext_names::DIALOG_FILE_SAVE, &[text(args, 0), text(args, 2), text(args, 1)]),
            _ => Err(Fail::NotFound),
        }
    }

    fn clipboard(&self, name: &str, args: &[Val], put: bool) -> Res {
        let value = || args.last().map(Val::to_text).unwrap_or_default();
        match (name, put) {
            ("Text", true) => {
                self.shared().host.clipboard_set(&value());
                Ok(Val::Empty)
            }
            ("Text", false) => Ok(Val::Str(self.shared().host.clipboard_get())),
            ("Format", true) => {
                *self.ctx.clipboard_format.borrow_mut() = value();
                Ok(Val::Empty)
            }
            ("Format", false) => Ok(Val::Str(self.ctx.clipboard_format.borrow().clone())),
            ("CF_TEXT" | "DEFAULTFORMAT", false) => Ok(Val::Str("CF_TEXT".into())),
            ("CF_OEMTEXT" | "CF_UNICODETEXT" | "VDS_TEXT", false) => Ok(Val::Str(name.into())),
            _ => Err(Fail::NotFound),
        }
    }

    fn arguments(&self, name: &str, args: &[Val]) -> Res {
        let list = &self.ctx.args;
        match name {
            "Count" => Ok(Val::Int(list.len() as i64)),
            "GetArg" | "Item" | "" => {
                let i = arg(args, 0).to_i64();
                usize::try_from(i)
                    .ok()
                    .and_then(|i| list.get(i))
                    .map(|a| Val::Str(a.clone()))
                    .ok_or_else(|| Fail::msg(format!("Arguments: index {i} out of range")))
            }
            _ => Err(Fail::NotFound),
        }
    }

    /// `crt.Window`: appens huvudfönster via värden (rubrik, visa/dölj/minimera/maximera, aktivera).
    fn window(&self, name: &str, args: &[Val], put: bool) -> Res {
        let tab = self.shared().host.active_tab();
        match (name, put) {
            ("Caption", true) => self.ext(tab, ext_names::WINDOW_SET_CAPTION, &[args.last().map(Val::to_text).unwrap_or_default()]),
            ("State", true) | ("Active", true) => Err(Fail::msg(format!("Window.{name} är skrivskyddad"))),
            ("Caption" | "State" | "Active", false) => self.ext(tab, ext_names::WINDOW_GET, &[name.into()]),
            ("Show", _) => {
                let state = arg(args, 0).to_i64();
                if !(0..=3).contains(&state) {
                    return Err(Fail::msg(format!("Window.Show: ogiltigt läge {state} (0–3)")));
                }
                self.ext(tab, ext_names::WINDOW_SHOW, &[state.to_string()])
            }
            ("Activate", _) => self.ext(tab, ext_names::WINDOW_ACTIVATE, &[]),
            _ => Err(Fail::NotFound),
        }
    }

    fn function(&self, name: &str, args: &[Val]) -> Res {
        let host = &self.shared().host;
        match name {
            // MsgBox(prompt, [buttons], [title], …)
            "MsgBox" => {
                let r = host.message_box(&text(args, 0), &text(args, 2), arg(args, 1).to_i64() as u32);
                Ok(Val::Int(r as i64))
            }
            // InputBox(prompt, [title], [default], …); avbrutet = "".
            "InputBox" => Ok(Val::Str(
                host.prompt(&text(args, 0), &text(args, 1), &text(args, 2), false)
                    .unwrap_or_default(),
            )),
            "CreateObject" => self.create_object(&text(args, 0), &text(args, 1)),
            _ => Err(Fail::NotFound),
        }
    }

    fn create_object(&self, progid: &str, server: &str) -> Res {
        let fail = || Fail::msg(format!("ActiveX component can't create object: '{progid}'"));
        if !server.is_empty() {
            return Err(fail());
        }
        if let Some(r) = crate::vralib::create(progid, self.shared()) {
            return r.map(|o| Val::Obj(vra_disp(o, &self.ctx))).map_err(Fail::Msg);
        }
        let wide: Vec<u16> = progid.encode_utf16().chain(Some(0)).collect();
        let disp: IDispatch = unsafe {
            let clsid = CLSIDFromProgID(PCWSTR(wide.as_ptr())).map_err(|_| fail())?;
            CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER)
                .map_err(|_| fail())?
        };
        if progid.trim().eq_ignore_ascii_case("WScript.Shell") {
            return obj(Obj::Shell(disp), &self.ctx);
        }
        Ok(Val::Obj(disp))
    }

    fn shell(&self, name: &str, args: &[Val]) -> Res {
        match name {
            "Run" => {
                let cmd = text(args, 0);
                let host = &self.shared().host;
                match shell_target(&cmd) {
                    Some(p) => host.open_path(Path::new(&p)),
                    None => host.log(&format!("WScript.Shell.Run stöds inte i Remotish: {cmd}")),
                }
                Ok(Val::Int(0))
            }
            "SpecialFolders" => {
                let folder = text(args, 0);
                let sub = match folder.to_ascii_lowercase().as_str() {
                    "mydocuments" => "Documents",
                    "desktop" => "Desktop",
                    _ => return Err(Fail::NotFound),
                };
                match self.ctx.env_var("USERPROFILE") {
                    Some(home) => Ok(Val::Str(
                        PathBuf::from(home).join(sub).to_string_lossy().into_owned(),
                    )),
                    None => Err(Fail::NotFound),
                }
            }
            _ => Err(Fail::NotFound),
        }
    }
}

/// Vad `WScript.Shell.Run` ska öppna: en ensam (citerad) sökväg/URL eller
/// `explorer [/e,][/select,]"sökväg"`. Skript startar aldrig processer
/// själva – värden avgör via [`ScriptHost::open_path`](crate::ScriptHost::open_path).
fn shell_target(cmd: &str) -> Option<String> {
    let s = cmd.trim();
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        return rest[end + 1..].trim().is_empty().then(|| rest[..end].to_owned());
    }
    let lower = s.to_ascii_lowercase();
    if let Some(sp) = s.find(char::is_whitespace) {
        let exe = &lower[..sp];
        if exe == "explorer" || exe == "explorer.exe" {
            let args = s[sp..].trim();
            let la = args.to_ascii_lowercase();
            if let Some(i) = la.rfind("/select,") {
                let p = args[i + 8..].trim().trim_matches('"');
                return Path::new(p).parent().map(|d| d.to_string_lossy().into_owned());
            }
            let p = match la.rfind(',') {
                Some(i) => &args[i + 1..],
                None => args,
            };
            return Some(p.trim().trim_matches('"').to_owned());
        }
        return None;
    }
    (!s.is_empty()).then(|| s.to_owned())
}

/// `Screen.Get`/`Get2`: rader `row1..=row2`, kolumner `col1..=col2`
/// (1-baserade, kantade till skärmen, rader utfyllda med blanksteg).
fn screen_region(text: &str, rows: usize, cols: usize, r: (i64, i64, i64, i64)) -> Vec<String> {
    let mut lines: Vec<Vec<char>> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').chars().take(cols).collect())
        .collect();
    lines.resize(lines.len().max(rows), Vec::new());
    lines.truncate(rows.max(1));
    for l in &mut lines {
        l.resize(cols, ' ');
    }
    let (r1, r2) = (r.0.max(1), r.2.min(lines.len() as i64));
    let (c1, c2) = (r.1.max(1), r.3.min(cols as i64));
    (r1..=r2)
        .map(|row| {
            let l = &lines[row as usize - 1];
            if c1 > c2 { String::new() } else { l[c1 as usize - 1..c2 as usize].iter().collect() }
        })
        .collect()
}

/// Virtuella tangenter för `Screen.SendKeys` (VB SendKeys-syntax).
fn key_code(name: &str) -> Option<&'static str> {
    Some(match name {
        "ENTER" => "\r",
        "TAB" => "\t",
        "ESC" | "ESCAPE" => "\x1b",
        "BS" | "BKSP" | "BACKSPACE" => "\x08",
        "DEL" | "DELETE" => "\x1b[3~",
        "INS" | "INSERT" => "\x1b[2~",
        "UP" => "\x1b[A",
        "DOWN" => "\x1b[B",
        "RIGHT" => "\x1b[C",
        "LEFT" => "\x1b[D",
        "HOME" => "\x1b[H",
        "END" => "\x1b[F",
        "PGUP" => "\x1b[5~",
        "PGDN" => "\x1b[6~",
        "F1" => "\x1bOP",
        "F2" => "\x1bOQ",
        "F3" => "\x1bOR",
        "F4" => "\x1bOS",
        "F5" => "\x1b[15~",
        "F6" => "\x1b[17~",
        "F7" => "\x1b[18~",
        "F8" => "\x1b[19~",
        "F9" => "\x1b[20~",
        "F10" => "\x1b[21~",
        "F11" => "\x1b[23~",
        "F12" => "\x1b[24~",
        _ => return None,
    })
}

/// Samma översättning som Python-motorns `Screen.SendKeys`.
fn translate_keys(keys: &str) -> String {
    let chars: Vec<char> = keys.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut ctrl = false;
    while i < chars.len() {
        let c = chars[i];
        let tok = match c {
            '{' => match (i + 2..chars.len()).find(|&j| chars[j] == '}') {
                None => {
                    i += 1;
                    "{".to_owned()
                }
                Some(end) => {
                    let name: String = chars[i + 1..end].iter().collect();
                    i = end + 1;
                    let mut parts = name.split(' ');
                    let key = parts.next().unwrap_or("");
                    let count = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
                    let base = match key_code(&key.to_ascii_uppercase()) {
                        Some(k) => k.to_owned(),
                        None if key.chars().count() == 1 => key.to_owned(),
                        None => String::new(),
                    };
                    base.repeat(count)
                }
            },
            '~' => {
                i += 1;
                "\r".to_owned()
            }
            '^' => {
                ctrl = true;
                i += 1;
                continue;
            }
            '+' | '%' => {
                // Shift/Alt saknar motsvarighet i en byteström; ignoreras.
                i += 1;
                continue;
            }
            c => {
                i += 1;
                c.to_string()
            }
        };
        let mut it = tok.chars();
        match (ctrl, it.next(), it.next()) {
            (true, Some(ch), None) if ch.is_ascii_alphabetic() => {
                out.push(char::from(ch.to_ascii_uppercase() as u8 - 64));
            }
            _ => out.push_str(&tok),
        }
        ctrl = false;
    }
    out
}

/// Läser argumenten (COM lagrar dem baklänges).
unsafe fn read_args(p: *const DISPPARAMS) -> Vec<Val> {
    if p.is_null() {
        return Vec::new();
    }
    unsafe {
        let p = &*p;
        (0..p.cArgs as usize).rev().map(|i| from_variant(&*p.rgvarg.add(i))).collect()
    }
}

/// JScript skickar fält (`["a", "b"]`) som objekt med `length` och index; läs dem som en
/// lista så att t.ex. `WaitForStrings(["a", "b"], 5)` fungerar som i VBScript och Python.
unsafe fn js_array(d: &IDispatch) -> Option<Vec<Val>> {
    let get = |name: &str| -> Option<Val> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mut id = 0;
        unsafe {
            d.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(wide.as_ptr()), 1, 0x0400, &mut id).ok()?;
            let params = DISPPARAMS::default();
            let mut res = VARIANT::default();
            d.Invoke(id, &GUID::zeroed(), 0x0400, DISPATCH_PROPERTYGET, &params, Some(&mut res), None, None).ok()?;
            let v = from_variant(&res);
            let _ = VariantClear(&mut res);
            Some(v)
        }
    };
    let n = match get("length")? {
        Val::Int(n) => n,
        Val::Num(f) if f >= 0.0 && f.fract() == 0.0 => f as i64,
        _ => return None,
    };
    (0..n.clamp(0, 100_000)).map(|i| get(&i.to_string()).or(Some(Val::Empty))).collect()
}

/// Skriver `value` till det sista argumentet om det skickats som referens (VBScript skickar
/// variabler `ByRef`; JScript skickar alltid värden och kan inte få utparametrar).
unsafe fn write_byref_last(p: *const DISPPARAMS, value: i64) {
    use windows::Win32::System::Variant::{VT_BYREF, VT_I4, VT_VARIANT};
    if p.is_null() {
        return;
    }
    unsafe {
        let p = &*p;
        // Argumenten ligger baklänges: det sista är index 0. Bara när fler än ett argument finns.
        if p.cArgs < 2 {
            return;
        }
        let v = &mut *p.rgvarg;
        let vt = v.Anonymous.Anonymous.vt.0;
        if vt & VT_BYREF.0 == 0 {
            return;
        }
        let u = &mut *v.Anonymous.Anonymous;
        let u = &mut u.Anonymous;
        if vt & !VT_BYREF.0 == VT_VARIANT.0 && !u.pvarVal.is_null() {
            let target = &mut *u.pvarVal;
            // En strängvariabel är ett av mönstren, inte MatchIndex.
            if matches!(from_variant(target), Val::Str(_) | Val::Array(_)) {
                return;
            }
            let _ = VariantClear(target);
            *target = super::variant::to_variant(Val::Int(value));
        } else if vt & !VT_BYREF.0 == VT_I4.0 && !u.plVal.is_null() {
            *u.plVal = value as i32;
        }
    }
}

/// Fyller i `EXCEPINFO` så att VBScript ser felet som `Err.Description`.
unsafe fn raise(excep: *mut EXCEPINFO, msg: &str) -> windows_core::Error {
    if !excep.is_null() {
        unsafe {
            *excep = EXCEPINFO {
                bstrSource: ManuallyDrop::new(BSTR::from("Remotish")),
                bstrDescription: ManuallyDrop::new(BSTR::from(msg)),
                scode: E_FAIL.0,
                ..Default::default()
            };
        }
    }
    DISP_E_EXCEPTION.into()
}

impl IDispatch_Impl for Disp_Impl {
    fn GetTypeInfoCount(&self) -> windows_core::Result<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _itinfo: u32, _lcid: u32) -> windows_core::Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        riid: *const GUID,
        names: *const PCWSTR,
        count: u32,
        lcid: u32,
        ids: *mut i32,
    ) -> windows_core::Result<()> {
        if count == 0 || names.is_null() || ids.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let name = unsafe { (*names).to_string() }.unwrap_or_default();
        let members = self.obj.members();
        let found = members.iter().position(|m| m.eq_ignore_ascii_case(&name));
        if let (Obj::Shell(inner), None) = (&self.obj, found) {
            return unsafe { inner.GetIDsOfNames(riid, names, count, lcid, ids) };
        }
        let base = if matches!(self.obj, Obj::Shell(_)) { SHELL_BASE } else { 0 };
        unsafe {
            for k in 1..count as usize {
                *ids.add(k) = -1;
            }
            match found {
                Some(i) => {
                    *ids = base + i as i32 + 1;
                    if count > 1 { Err(DISP_E_UNKNOWNNAME.into()) } else { Ok(()) }
                }
                None => {
                    *ids = -1;
                    Err(DISP_E_UNKNOWNNAME.into())
                }
            }
        }
    }

    fn Invoke(
        &self,
        id: i32,
        riid: *const GUID,
        lcid: u32,
        flags: DISPATCH_FLAGS,
        params: *const DISPPARAMS,
        result: *mut VARIANT,
        excep: *mut EXCEPINFO,
        argerr: *mut u32,
    ) -> windows_core::Result<()> {
        let base = if matches!(self.obj, Obj::Shell(_)) { SHELL_BASE } else { 0 };
        let members = self.obj.members();
        let name = match id - base {
            0 if base == 0 => "",
            n if n >= 1 && (n as usize) <= members.len() => members[n as usize - 1],
            _ => match &self.obj {
                Obj::Shell(inner) => return unsafe { forward(inner, id, riid, lcid, flags, params, result, excep, argerr) },
                _ => return Err(DISP_E_MEMBERNOTFOUND.into()),
            },
        };
        if self.ctx.shared.stopped() {
            self.ctx.abort();
            return Err(unsafe { raise(excep, STOPPED_MESSAGE) });
        }
        let args: Vec<Val> = unsafe { read_args(params) }
            .into_iter()
            .map(|a| match a {
                Val::Obj(d) => unsafe { js_array(&d) }.map(Val::Array).unwrap_or(Val::Obj(d)),
                other => other,
            })
            .collect();
        let put = flags.0 & (DISPATCH_PROPERTYPUT.0 | DISPATCH_PROPERTYPUTREF.0) != 0;
        match self.call(name, args, put) {
            Ok(v) => {
                unsafe { write_result(result, v) };
                // ITextStream.ReadUntil(…, MatchIndex): MatchIndex är en utparameter (VT_BYREF).
                if let Obj::Vra(o) = &self.obj
                    && name.eq_ignore_ascii_case("ReadUntil")
                {
                    unsafe { write_byref_last(params, o.last_match()) };
                }
                Ok(())
            }
            Err(Fail::NotFound) => match &self.obj {
                // T.ex. SpecialFolders utan överskuggning: låt originalet svara.
                Obj::Shell(inner) => {
                    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
                    let mut real = 0;
                    unsafe {
                        inner.GetIDsOfNames(riid, &PCWSTR(wide.as_ptr()), 1, lcid, &mut real)?;
                        forward(inner, real, riid, lcid, flags, params, result, excep, argerr)
                    }
                }
                _ => Err(DISP_E_MEMBERNOTFOUND.into()),
            },
            Err(Fail::Stopped) => {
                self.ctx.abort();
                Err(unsafe { raise(excep, STOPPED_MESSAGE) })
            }
            Err(Fail::Msg(m)) => Err(unsafe { raise(excep, &m) }),
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn forward(
    inner: &IDispatch,
    id: i32,
    riid: *const GUID,
    lcid: u32,
    flags: DISPATCH_FLAGS,
    params: *const DISPPARAMS,
    result: *mut VARIANT,
    excep: *mut EXCEPINFO,
    argerr: *mut u32,
) -> windows_core::Result<()> {
    let opt = |p: *mut VARIANT| (!p.is_null()).then_some(p);
    unsafe {
        inner.Invoke(
            id,
            riid,
            lcid,
            flags,
            params,
            opt(result),
            (!excep.is_null()).then_some(excep),
            (!argerr.is_null()).then_some(argerr),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_targets() {
        assert_eq!(shell_target("\"C:\\x\\a b.txt\""), Some("C:\\x\\a b.txt".into()));
        assert_eq!(shell_target("\"http://x/?q=a b\""), Some("http://x/?q=a b".into()));
        assert_eq!(
            shell_target("explorer /e,/select,\"C:\\d\\Command#01_Results.txt\""),
            Some("C:\\d".into())
        );
        assert_eq!(shell_target("explorer /e,\"C:\\d\""), Some("C:\\d".into()));
        assert_eq!(shell_target("notepad.exe C:\\x.txt"), None);
    }

    #[test]
    fn keys_translate_like_python() {
        assert_eq!(translate_keys("ls~{TAB}^c{UP}"), "ls\r\t\x03\x1b[A");
        assert_eq!(translate_keys("{x 3}+a"), "xxxa");
    }

    #[test]
    fn region_pads_and_clamps() {
        let r = screen_region("first line\nsecond line", 3, 12, (1, 1, 2, 6));
        assert_eq!(r, vec!["first ", "second"]);
        assert_eq!(screen_region("abc", 2, 5, (2, 0, 9, 3)), vec!["   "]);
    }
}
