//! VBScript och JScript via Windows egna motorer (Active Scripting, `vbscript.dll` och
//! `jscript.dll`, "ActiveX script engines").
//!
//! Motorn skapas på skripttråden (COM STA). Objektet `crt` läggs till som
//! namngivet objekt, och en liten inledning ([`PRELUDE`]) skuggar
//! `MsgBox`, `InputBox` och `CreateObject` så att dialoger och
//! `WScript.Shell.Run` går via [`ScriptHost`](crate::ScriptHost) i stället
//! för att visa Windows-dialoger eller starta processer.
//!
//! I JScript ersätter inledningen `ActiveXObject` på samma sätt (`new
//! ActiveXObject("WScript.Shell")` och `"VRALib.Connection"`).
//!
//! Som kompatibla skript förväntar sig körs först skriptets globala kod och därefter `Main`
//! (JScript: `Main` eller `main`) om en sådan finns. Rubrikrader (`# $language = "VBScript"`) i början
//! ersätts med tomma rader så att radnumren i felmeddelanden stämmer.

mod objects;
mod variant;

use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{E_NOTIMPL, TYPE_E_ELEMENTNOTFOUND};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize, DISPATCH_METHOD, DISPPARAMS, EXCEPINFO, IDispatch, ITypeInfo,
};
use windows::Win32::System::Diagnostics::Debug::ActiveScript::{
    IActiveScript, IActiveScriptError, IActiveScriptParse64, IActiveScriptSite,
    IActiveScriptSite_Impl, IActiveScriptSiteUIControl, IActiveScriptSiteUIControl_Impl,
    SCRIPTINFO_ITYPEINFO, SCRIPTINFO_IUNKNOWN, SCRIPTITEM_ISVISIBLE,
    SCRIPTSTATE, SCRIPTSTATE_CLOSED, SCRIPTSTATE_STARTED, SCRIPTTEXT_ISVISIBLE,
    SCRIPTUICHANDLING, SCRIPTUICHANDLING_NOUIERROR, SCRIPTUICITEM,
};
use windows::Win32::System::Variant::{VARIANT, VariantClear};
use windows_core::{BSTR, GUID, HSTRING, IUnknown, Interface, OutRef, PCWSTR, Ref, implement, w};

use crate::{STOPPED_MESSAGE, ScriptOptions, Shared, lock};
use objects::{Ctx, GLOBALS_ITEM, Obj, new_obj};

/// `SCRIPTTHREADID_BASE`: tråden som äger motorn.
const SCRIPTTHREADID_BASE: u32 = 0xFFFF_FFFE;
/// `LOCALE_USER_DEFAULT`.
const LCID: u32 = 0x0400;

/// Active Scripting-språken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    VBScript,
    JScript,
}

impl Lang {
    fn prog_id(self) -> PCWSTR {
        match self {
            Lang::VBScript => w!("VBScript"),
            Lang::JScript => w!("JScript"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Lang::VBScript => "VBScript",
            Lang::JScript => "JScript",
        }
    }

    /// Felmeddelande när motorn saknas (VBScript är en valfri
    /// Windows-funktion i nyare versioner).
    fn unavailable(self) -> String {
        format!("{} är inte tillgängligt på den här datorn", self.name())
    }

    fn prelude(self) -> &'static str {
        match self {
            Lang::VBScript => PRELUDE,
            Lang::JScript => JS_PRELUDE,
        }
    }
}

/// Finns motorn registrerad?
pub(crate) fn available(lang: Lang) -> bool {
    unsafe { CLSIDFromProgID(lang.prog_id()).is_ok() }
}

/// Motorpekare som kan avbrytas från en annan tråd.
/// `IActiveScript::InterruptScriptThread` får uttryckligen anropas från
/// valfri tråd utan marshalling.
struct SendScript(IActiveScript);
// SAFETY: endast InterruptScriptThread anropas utanför motorns tråd, vilket
// Active Scripting tillåter; pekaren släpps alltid på motorns tråd.
unsafe impl Send for SendScript {}

/// Källkontext (cookie) för skriptets egen kod; inledningen har en annan.
const USER_CODE: u32 = 1;
const PRELUDE_CODE: u32 = 2;

/// Avbryter en körande VBScript-/JScript-motor (`ScriptRun::stop`).
#[derive(Default)]
pub(crate) struct Interrupter(Mutex<Option<SendScript>>);

impl Interrupter {
    pub fn interrupt(&self) {
        if let Some(s) = lock(&self.0).as_ref() {
            let ei = EXCEPINFO::default();
            unsafe {
                let _ = s.0.InterruptScriptThread(SCRIPTTHREADID_BASE, &ei, 0);
            }
        }
    }

    fn set(&self, e: Option<IActiveScript>) {
        let old = std::mem::replace(&mut *lock(&self.0), e.map(SendScript));
        drop(old);
    }
}

/// Körs före skriptet. VBScript:s inbyggda funktioner går inte att skugga
/// med globala medlemmar från värden, men väl med skriptvariabler. Varje
/// variabel håller ett objekt vars standardmedlem tar valfritt antal
/// argument, så `MsgBox "x"` och `MsgBox(x, 4, "t")` fungerar båda.
const PRELUDE: &str = concat!(
    "Dim MsgBox, InputBox, CreateObject
",
    "Set MsgBox = RemotishGlobals.MsgBox
",
    "Set InputBox = RemotishGlobals.InputBox
",
    "Set CreateObject = RemotishGlobals.CreateObject
",
);

/// JScript saknar `MsgBox`/`CreateObject`; kompatibla skript i JScript använder
/// `crt.Dialog` och `new ActiveXObject(...)`. `ActiveXObject` ersätts så att
/// objekten skapas av värden (WScript.Shell med `Run` via värden, VRALib).
/// En konstruktor som returnerar ett objekt ger det objektet till `new`.
const JS_PRELUDE: &str = concat!(
    "var __remotishCreate = RemotishGlobals.CreateObject;
",
    "function ActiveXObject(progId, server) { return __remotishCreate(progId, server); }
",
);

/// Ersätter skriptets rubrikrader (`#`-rader överst) med tomma rader.
pub(crate) fn prepare_source(src: &str) -> String {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut out = String::with_capacity(src.len());
    let mut header = true;
    for line in src.split_inclusive('\n') {
        if header {
            let t = line.trim();
            if t.starts_with('#') {
                out.push_str(if line.ends_with("\r\n") { "\r\n" } else { "\n" });
                continue;
            }
            if !t.is_empty() {
                header = false;
            }
        }
        out.push_str(line);
    }
    out
}

/// Kör ett VBScript eller JScript till slut på den aktuella tråden.
pub(crate) fn run(
    opts: ScriptOptions,
    shared: Arc<Shared>,
    interrupter: Arc<Interrupter>,
    lang: Lang,
) -> Result<(), String> {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_err() {
        return Err(format!("COM kunde inte initieras: {}", hr.message()));
    }
    let r = run_inner(opts, &shared, &interrupter, lang);
    interrupter.set(None);
    unsafe { CoUninitialize() };
    r
}

fn run_inner(
    opts: ScriptOptions,
    shared: &Arc<Shared>,
    interrupter: &Interrupter,
    lang: Lang,
) -> Result<(), String> {
    let script_tab = opts.script_tab.unwrap_or_else(|| shared.host.active_tab());
    let path = opts.path.to_string_lossy().into_owned();

    let engine: IActiveScript = unsafe {
        let clsid = CLSIDFromProgID(lang.prog_id()).map_err(|e| format!("{}: {e}", lang.unavailable()))?;
        CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("{}: {e}", lang.unavailable()))?
    };
    let parse: IActiveScriptParse64 = engine
        .cast()
        .map_err(|e| format!("{}-motorn saknar IActiveScriptParse: {e}", lang.name()))?;

    let ctx = Rc::new(Ctx::new(shared.clone(), path.clone(), opts.args, opts.env, script_tab));
    *ctx.engine.borrow_mut() = Some(engine.clone());
    let errors = Rc::new(RefCell::new(None));
    let site: IActiveScriptSite = Site {
        crt: new_obj(Obj::Crt, &ctx),
        globals: new_obj(Obj::Globals, &ctx),
        error: errors.clone(),
        path: path.clone(),
        lines: prepare_source(&opts.source).lines().map(str::to_owned).collect(),
    }
    .into();

    let failure = unsafe {
        execute(&engine, &parse, &site, &opts.source, shared, interrupter, &path, lang)
    };

    // Stäng motorn: släpper namngivna objekt och bryter cykeln till `ctx`.
    interrupter.set(None);
    unsafe {
        let _ = engine.SetScriptState(SCRIPTSTATE_CLOSED);
        let _ = engine.Close();
    }
    ctx.engine.borrow_mut().take();
    // Bryter cykeln VRALib-objekt → Ctx och stänger kvarlämnade förbindelser.
    ctx.vra_objs.borrow_mut().clear();

    if ctx.quit.get() {
        return Ok(());
    }
    if shared.stopped() {
        return Err(STOPPED_MESSAGE.to_owned());
    }
    if let Some(e) = errors.borrow_mut().take() {
        return Err(e);
    }
    failure.map_or(Ok(()), Err)
}

/// Kör global kod och sedan `Main`. Returnerar ett fel som inte redan
/// rapporterats via `OnScriptError`.
#[allow(clippy::too_many_arguments)]
unsafe fn execute(
    engine: &IActiveScript,
    parse: &IActiveScriptParse64,
    site: &IActiveScriptSite,
    source: &str,
    shared: &Shared,
    interrupter: &Interrupter,
    path: &str,
    lang: Lang,
) -> Option<String> {
    let setup = || -> windows_core::Result<()> {
        unsafe {
            engine.SetScriptSite(site)?;
            parse.InitNew()?;
            engine.AddNamedItem(w!("crt"), SCRIPTITEM_ISVISIBLE)?;
            engine.AddNamedItem(&HSTRING::from(GLOBALS_ITEM), SCRIPTITEM_ISVISIBLE)?;
        }
        Ok(())
    };
    if let Err(e) = setup() {
        return Some(format!("{}-motorn kunde inte startas: {e}", lang.name()));
    }
    interrupter.set(Some(engine.clone()));
    if shared.stopped() {
        return None;
    }
    unsafe {
        if let Err(e) = engine.SetScriptState(SCRIPTSTATE_STARTED) {
            return Some(format!("{}-motorn kunde inte startas: {e}", lang.name()));
        }
        for (cookie, code) in [(PRELUDE_CODE, lang.prelude().to_owned()), (USER_CODE, prepare_source(source))] {
            let code = HSTRING::from(code);
            let mut ei = EXCEPINFO::default();
            if let Err(e) = parse.ParseScriptText(
                &code,
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                cookie as u64,
                0,
                SCRIPTTEXT_ISVISIBLE,
                std::ptr::null_mut(),
                &mut ei,
            ) {
                return Some(excep_message(path, &mut ei, &e));
            }
        }

        // `Main` anropas efter den globala koden (JScript skiljer på
        // gemener och versaler: `Main` eller `main`).
        let Ok(disp) = engine.GetScriptDispatch(PCWSTR::null()) else { return None };
        let mut id = 0;
        let found = [w!("Main"), w!("main")]
            .iter()
            .any(|n| disp.GetIDsOfNames(&GUID::zeroed(), n, 1, LCID, &mut id).is_ok());
        if !found {
            return None;
        }
        let params = DISPPARAMS::default();
        let mut res = VARIANT::default();
        let mut ei = EXCEPINFO::default();
        let r = disp.Invoke(
            id,
            &GUID::zeroed(),
            LCID,
            DISPATCH_METHOD,
            &params,
            Some(&mut res),
            Some(&mut ei),
            None,
        );
        let _ = VariantClear(&mut res);
        r.err().map(|e| excep_message(path, &mut ei, &e))
    }
}

/// Tar ägarskap över strängarna i en `EXCEPINFO` (fyller i uppskjuten info).
fn take_excep(ei: &mut EXCEPINFO) -> (String, String) {
    if let Some(fill) = ei.pfnDeferredFillIn {
        unsafe {
            let _ = fill(ei);
        }
        ei.pfnDeferredFillIn = None;
    }
    let src = ManuallyDrop::into_inner(std::mem::take(&mut ei.bstrSource));
    let desc = ManuallyDrop::into_inner(std::mem::take(&mut ei.bstrDescription));
    drop(ManuallyDrop::into_inner(std::mem::take(&mut ei.bstrHelpFile)));
    (src.to_string(), desc.to_string())
}

fn excep_message(path: &str, ei: &mut EXCEPINFO, e: &windows_core::Error) -> String {
    let (src, desc) = take_excep(ei);
    let desc = if desc.is_empty() { e.message() } else { desc };
    if src.is_empty() { format!("{path}: {desc}") } else { format!("{path}: {src}: {desc}") }
}

/// `IActiveScriptSite`: ger motorn `crt` och tar emot skriptfel.
#[implement(IActiveScriptSite, IActiveScriptSiteUIControl)]
struct Site {
    crt: IDispatch,
    globals: IDispatch,
    error: Rc<RefCell<Option<String>>>,
    path: String,
    /// Skriptets rader (för felmeddelanden).
    lines: Vec<String>,
}

impl IActiveScriptSite_Impl for Site_Impl {
    fn GetLCID(&self) -> windows_core::Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn GetItemInfo(
        &self,
        name: &PCWSTR,
        mask: u32,
        unk: OutRef<IUnknown>,
        ti: OutRef<ITypeInfo>,
    ) -> windows_core::Result<()> {
        let name = unsafe { name.to_string() }.unwrap_or_default();
        let item = if name.eq_ignore_ascii_case("crt") {
            &self.crt
        } else if name.eq_ignore_ascii_case(GLOBALS_ITEM) {
            &self.globals
        } else {
            return Err(TYPE_E_ELEMENTNOTFOUND.into());
        };
        if mask & SCRIPTINFO_ITYPEINFO != 0 {
            ti.write(None)?;
        }
        if mask & SCRIPTINFO_IUNKNOWN != 0 {
            unk.write(Some(item.cast()?))?;
        }
        Ok(())
    }

    fn GetDocVersionString(&self) -> windows_core::Result<BSTR> {
        Err(E_NOTIMPL.into())
    }

    fn OnScriptTerminate(
        &self,
        _result: *const VARIANT,
        _excep: *const EXCEPINFO,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnStateChange(&self, _state: SCRIPTSTATE) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnScriptError(&self, err: Ref<IActiveScriptError>) -> windows_core::Result<()> {
        let Some(err) = err.as_ref() else { return Ok(()) };
        let mut ei = EXCEPINFO::default();
        let (mut ctx, mut line, mut col) = (0u32, 0u32, 0i32);
        unsafe {
            let _ = err.GetExceptionInfo(&mut ei);
            let _ = err.GetSourcePosition(&mut ctx, &mut line, &mut col);
        }
        let code = match unsafe { err.GetSourceLineText() } {
            Ok(b) if !b.is_empty() => b.to_string(),
            _ if ctx == USER_CODE => self.lines.get(line as usize).cloned().unwrap_or_default(),
            _ => String::new(),
        };
        let (src, desc) = take_excep(&mut ei);
        let desc = if desc.is_empty() {
            windows_core::HRESULT(ei.scode).message()
        } else {
            desc
        };
        // Samma form som cscript: "fil(rad, kolumn) källa: beskrivning".
        let file = if ctx == PRELUDE_CODE { "<remotish-prelude>" } else { self.path.as_str() };
        let mut msg = format!("{}({}, {}) {}: {}", file, line + 1, col + 1, src, desc);
        if !code.trim().is_empty() {
            msg.push_str(&format!("\n    {}", code.trim()));
        }
        self.error.borrow_mut().get_or_insert(msg);
        Ok(())
    }

    fn OnEnterScript(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnLeaveScript(&self) -> windows_core::Result<()> {
        Ok(())
    }
}

impl IActiveScriptSiteUIControl_Impl for Site_Impl {
    /// Motorn får aldrig visa egna dialoger (värden står för allt UI).
    fn GetUIBehavior(&self, _item: SCRIPTUICITEM) -> windows_core::Result<SCRIPTUICHANDLING> {
        Ok(SCRIPTUICHANDLING_NOUIERROR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_lines_become_blank() {
        let src = "\u{feff}# $language = \"VBScript\"\r\n#$interface = \"1.0\"\r\n\r\nSub Main\r\n' # inte rubrik\r\nEnd Sub\r\n";
        assert_eq!(
            prepare_source(src),
            "\r\n\r\n\r\nSub Main\r\n' # inte rubrik\r\nEnd Sub\r\n"
        );
        assert_eq!(prepare_source("x = 1\n# y\n"), "x = 1\n# y\n");
    }
}
