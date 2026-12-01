//! RustPython-tolken: uppsättning, inbyggda funktioner och körning.
//!
//! `crt`-objektmodellen är skriven i Python (`prelude.py`) ovanpå ett litet
//! antal inbyggda funktioner (`_n_*`) som implementeras här. De inbyggda
//! funktionerna är vanliga `fn` (nollstora) och hittar körningens tillstånd
//! via en trådlokal variabel – skripttråden kör bara ett skript.

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustpython::InterpreterBuilderExt;
use rustpython_vm::builtins::PyTupleRef;
use rustpython_vm::signal::{UserSignalReceiver, UserSignalSender, user_signal_channel};
use rustpython_vm::{AsObject, Interpreter, PyResult, Settings, VirtualMachine};

use crate::host::ConnectTarget;
use crate::{CRT_VERSION, STOPPED_MESSAGE, ScriptOptions, Shared, WaitOutcome, lock};

const PRELUDE: &str = include_str!("prelude.py");

thread_local! {
    static CURRENT: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
    /// VRALib-objekt som skriptet håller (handtag i Python-omslaget `_VraObject`).
    static VRA: RefCell<crate::vralib::Handles> = RefCell::new(crate::vralib::Handles::default());
}

fn cur() -> Arc<Shared> {
    CURRENT.with(|c| c.borrow().clone().expect("ingen aktiv skriptkörning på tråden"))
}

/// Skickar avbrott in i tolken (körs vid nästa bytekodsinstruktion).
pub(crate) struct Interrupter(UserSignalSender);

impl Interrupter {
    pub fn interrupt(&self) {
        let _ = self.0.send(Box::new(|vm: &VirtualMachine| Err(stopped_exc(vm))));
    }
}

pub(crate) fn interrupt_channel() -> (Interrupter, UserSignalReceiver) {
    let (tx, rx) = user_signal_channel();
    (Interrupter(tx), rx)
}

fn stopped_exc(vm: &VirtualMachine) -> rustpython_vm::builtins::PyBaseExceptionRef {
    vm.new_exception_msg(
        vm.ctx.exceptions.keyboard_interrupt.to_owned(),
        STOPPED_MESSAGE.into(),
    )
}

fn timeout(ms: i64) -> Option<Duration> {
    (ms > 0).then(|| Duration::from_millis(ms as u64))
}

// ---------------------------------------------------------------------------
// Inbyggda funktioner (anropas från prelude.py). Flikindex är 0-baserade.
// ---------------------------------------------------------------------------

fn n_send(tab: usize, data: String) {
    cur().host.send(tab, data.as_bytes());
}

fn n_print_screen(tab: usize, data: String) {
    cur().host.print_to_screen(tab, &data);
}

/// Returnerar "" eller felmeddelandet.
fn n_send_special(tab: usize, name: String) -> String {
    cur().send_special(tab, &name).err().unwrap_or_default()
}

fn n_tab_count() -> usize {
    cur().host.tab_count()
}

fn n_active_tab() -> usize {
    cur().host.active_tab()
}

fn n_activate(tab: usize) {
    cur().host.activate_tab(tab);
}

fn n_caption(tab: usize) -> String {
    cur().host.tab_caption(tab)
}

fn n_connected(tab: usize) -> bool {
    cur().host.connected(tab)
}

fn n_screen_text(tab: usize) -> String {
    cur().host.screen_text(tab)
}

fn n_rows(tab: usize) -> usize {
    cur().host.screen_rows(tab)
}

fn n_cols(tab: usize) -> usize {
    cur().host.screen_cols(tab)
}

fn n_cursor_row(tab: usize) -> usize {
    cur().host.cursor(tab).0
}

fn n_cursor_col(tab: usize) -> usize {
    cur().host.cursor(tab).1
}

fn n_selection(tab: usize) -> String {
    cur().host.selection(tab)
}

fn n_log(msg: String) {
    cur().host.log(&msg);
}

fn n_message_box(msg: String, title: String, buttons: i64) -> i64 {
    cur().host.message_box(&msg, &title, buttons as u32) as i64
}

fn n_prompt(msg: String, title: String, default: String, password: bool) -> String {
    cur()
        .host
        .prompt(&msg, &title, &default, password)
        .unwrap_or_default()
}

fn n_file_dialog(title: String, button: String, default: String, filter: String) -> String {
    cur()
        .host
        .file_open_dialog(&title, &button, &default, &filter)
        .unwrap_or_default()
}

fn n_clipboard_set(text: String) {
    cur().host.clipboard_set(&text);
}

fn n_clipboard_get() -> String {
    cur().host.clipboard_get()
}

/// Returnerar fliken (>= 0) eller -1 vid fel (meddelandet i `last_error`).
fn n_connect(spec: String, tab: i64) -> i64 {
    let s = cur();
    let target = if tab < 0 { ConnectTarget::NewTab } else { ConnectTarget::Tab(tab as usize) };
    match s.host.connect(&spec, target) {
        Ok(t) => {
            lock(&s.last_error).clear();
            t as i64
        }
        Err(e) => {
            *lock(&s.last_error) = e;
            -1
        }
    }
}

fn n_last_error() -> String {
    lock(&cur().last_error).clone()
}

fn n_set_last_error(msg: String) {
    *lock(&cur().last_error) = msg;
}

fn n_disconnect(tab: usize) {
    cur().host.disconnect(tab);
}

fn n_remote_address(tab: usize) -> String {
    cur().host.remote_address(tab)
}

fn n_log_file(tab: usize) -> String {
    cur()
        .host
        .log_file(tab)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn n_set_log_file(tab: usize, path: String) {
    cur().host.set_log_file(tab, &path);
}

fn n_logging(tab: usize) -> bool {
    cur().host.logging(tab)
}

/// Returnerar "" vid lyckat anrop, annars felmeddelandet.
fn n_set_logging(tab: usize, enabled: bool, append: bool, raw: bool) -> String {
    match cur().host.set_logging(tab, enabled, append, raw) {
        Ok(()) => String::new(),
        Err(e) => e,
    }
}

fn n_open_path(path: String) {
    cur().host.open_path(Path::new(&path));
}

fn n_quit() {
    cur().host.quit();
}

fn n_sleep(ms: f64, vm: &VirtualMachine) -> PyResult<()> {
    let d = Duration::from_secs_f64((ms.max(0.0)) / 1000.0);
    cur().sleep(d).map_err(|()| stopped_exc(vm))
}

fn n_get_flag(tab: usize, name: String) -> bool {
    let s = cur();
    let mut st = s.input();
    let t = st.tab(tab);
    match name.as_str() {
        "Synchronous" => t.synchronous,
        "IgnoreCase" => t.ignore_case,
        "IgnoreEscape" => t.ignore_escape,
        _ => false,
    }
}

fn n_set_flag(tab: usize, name: String, value: bool) {
    let s = cur();
    let mut st = s.input();
    let t = st.tab(tab);
    match name.as_str() {
        "Synchronous" => {
            if !value {
                t.buf.clear();
            }
            t.synchronous = value;
        }
        "IgnoreCase" => t.ignore_case = value,
        "IgnoreEscape" => t.ignore_escape = value,
        _ => {}
    }
}

fn n_match_index(tab: usize) -> usize {
    cur().input().tab(tab).match_index
}

/// Väntan på strängar. `ignore_case`: -1 = använd `Screen.IgnoreCase`.
/// Returnerar `(status, index, text)` där status 0 = träff, 1 = timeout,
/// 2 = ej ansluten.
fn n_wait(
    tab: usize,
    patterns: Vec<String>,
    timeout_ms: i64,
    ignore_case: i64,
    vm: &VirtualMachine,
) -> PyResult<PyTupleRef> {
    let ci = (ignore_case >= 0).then_some(ignore_case > 0);
    let (status, idx, text) = match cur().wait_for(tab, &patterns, timeout(timeout_ms), ci) {
        WaitOutcome::Matched(i, t) => (0, i, t),
        WaitOutcome::Timeout => (1, 0, String::new()),
        WaitOutcome::NotConnected => (2, 0, String::new()),
        WaitOutcome::Stopped => return Err(stopped_exc(vm)),
    };
    Ok(vm.new_tuple((status, idx, text)))
}

/// Övriga delar av objektmodellen via [`crate::ScriptHost::ext`]. Returnerar
/// `(fel, typ, värde)`: fel = "" vid lyckat anrop; typ enligt `ExtValue::to_wire`.
fn n_ext(tab: i64, name: String, args: Vec<String>, vm: &VirtualMachine) -> PyResult<PyTupleRef> {
    let tab = if tab < 0 { cur().host.active_tab() } else { tab as usize };
    let (err, kind, value) = match cur().host.ext(tab, &name, &args) {
        Ok(v) => {
            let (k, t) = v.to_wire();
            (String::new(), k, t)
        }
        Err(e) => (if e.is_empty() { format!("{name} misslyckades") } else { e }, 0, String::new()),
    };
    if cur().stopped() {
        return Err(stopped_exc(vm));
    }
    Ok(vm.new_tuple((err, kind, value)))
}

// --- VRALib (`win32com.client.Dispatch("VRALib.Connection")`, se vralib.rs) ------------------

fn py_to_v(o: &rustpython_vm::PyObjectRef, vm: &VirtualMachine) -> crate::vralib::V {
    use crate::vralib::V;
    use rustpython_vm::builtins::{PyByteArray, PyBytes, PyFloat, PyInt, PyList, PyStr, PyTuple};
    if vm.is_none(o) {
        V::Empty
    } else if o.class().is(vm.ctx.types.bool_type) {
        V::Bool(o.is(&vm.ctx.true_value))
    } else if let Some(i) = o.downcast_ref::<PyInt>() {
        i.try_to_primitive::<i64>(vm).map(V::Int).unwrap_or(V::Empty)
    } else if let Some(f) = o.downcast_ref::<PyFloat>() {
        V::Num(f.to_f64())
    } else if let Some(b) = o.downcast_ref::<PyBytes>() {
        V::Bytes(b.as_bytes().to_vec())
    } else if let Some(b) = o.downcast_ref::<PyByteArray>() {
        V::Bytes(b.borrow_buf().to_vec())
    } else if let Some(s) = o.downcast_ref::<PyStr>() {
        let s = s.to_string_lossy();
        // datetime-argument (prelude.py): "\x01DATE<sekunder sedan 1970>".
        match s.strip_prefix("\u{1}DATE").and_then(|t| t.parse::<f64>().ok()) {
            Some(t) => V::Date(t),
            None => V::Str(s.into_owned()),
        }
    } else if let Some(l) = o.downcast_ref::<PyList>() {
        V::List(l.borrow_vec().iter().map(|x| py_to_v(x, vm)).collect())
    } else if let Some(t) = o.downcast_ref::<PyTuple>() {
        V::List(t.as_slice().iter().map(|x| py_to_v(x, vm)).collect())
    } else {
        o.str(vm).map(|s| V::Str(s.to_string_lossy().into_owned())).unwrap_or(V::Empty)
    }
}

/// Objekt blir tupeln `(handtag, typnamn)`, som `prelude.py` gör om till `_VraObject`.
fn v_to_py(v: crate::vralib::V, vm: &VirtualMachine) -> rustpython_vm::PyObjectRef {
    use crate::vralib::V;
    match v {
        V::Empty => vm.ctx.none(),
        V::Bool(b) => vm.ctx.new_bool(b).into(),
        V::Int(i) => vm.ctx.new_int(i).into(),
        V::Num(f) => vm.ctx.new_float(f).into(),
        V::Str(s) => vm.ctx.new_str(s.as_str()).into(),
        V::List(l) => vm.ctx.new_list(l.into_iter().map(|x| v_to_py(x, vm)).collect()).into(),
        V::Obj(o) => {
            let name = o.type_name();
            let h = VRA.with(|r| r.borrow_mut().add(o));
            vm.new_tuple((h, name)).into()
        }
        V::Bytes(b) => vm.ctx.new_bytes(b).into(),
        // `datetime` i prelude.py.
        V::Date(t) => vm.new_tuple(("\u{1}DATE", t)).into(),
    }
}

/// `(fel, värde)`; fel = "" vid lyckat anrop.
fn n_vra_create(progid: String, vm: &VirtualMachine) -> PyTupleRef {
    match crate::vralib::create(&progid, &cur()) {
        Some(Ok(o)) => vm.new_tuple((String::new(), v_to_py(crate::vralib::V::Obj(o), vm))),
        Some(Err(e)) => vm.new_tuple((e, vm.ctx.none())),
        None => vm.new_tuple((format!("{progid} kan inte skapas i Remotish (bara VRALib-objekten)"), vm.ctx.none())),
    }
}

/// Egenskaper och metoder för objektet.
fn n_vra_members(handle: u64, vm: &VirtualMachine) -> PyTupleRef {
    let (p, m) = VRA.with(|r| r.borrow().get(handle)).map(|o| o.members()).unwrap_or((&[], &[]));
    let list = |l: &[&str]| vm.ctx.new_list(l.iter().map(|s| vm.ctx.new_str(*s).into()).collect());
    vm.new_tuple((list(p), list(m)))
}

/// Anropar en medlem: `(fel, värde)`. Stopp blir `KeyboardInterrupt`.
fn n_vra_call(
    handle: u64,
    name: String,
    args: Vec<rustpython_vm::PyObjectRef>,
    put: bool,
    vm: &VirtualMachine,
) -> PyResult<PyTupleRef> {
    use crate::vralib::VErr;
    let Some(o) = VRA.with(|r| r.borrow().get(handle)) else {
        return Ok(vm.new_tuple(("VRALib: objektet finns inte längre".to_string(), vm.ctx.none())));
    };
    // VRALib-objekt som argument (t.ex. `PortForwards.Add(pf)`) kommer som "\x01VRA<handtag>".
    let args: Vec<crate::vralib::V> = args
        .iter()
        .map(|a| match py_to_v(a, vm) {
            crate::vralib::V::Str(s) if s.starts_with("\u{1}VRA") => s[4..]
                .parse::<u64>()
                .ok()
                .and_then(|h| VRA.with(|r| r.borrow().get(h)))
                .map_or(crate::vralib::V::Empty, crate::vralib::V::Obj),
            v => v,
        })
        .collect();
    // ReadUntil(…, MatchIndex): Python har inga utparametrar; som pywin32 returneras då
    // (text, MatchIndex) när anroparen skickar med MatchIndex (ett heltal eller None sist).
    let wants_index = name.eq_ignore_ascii_case("ReadUntil")
        && args.len() > 1
        && matches!(args.last(), Some(crate::vralib::V::Int(_) | crate::vralib::V::Empty));
    match o.invoke(&name, args, put, &cur()) {
        Ok(v) if wants_index => {
            let pair: rustpython_vm::PyObjectRef = vm.new_tuple((v_to_py(v, vm), o.last_match())).into();
            Ok(vm.new_tuple((String::new(), pair)))
        }
        Ok(v) => Ok(vm.new_tuple((String::new(), v_to_py(v, vm)))),
        Err(VErr::Stopped) => Err(stopped_exc(vm)),
        Err(VErr::NotFound) => Ok(vm.new_tuple((format!("{} har ingen medlem {name}", o.type_name()), vm.ctx.none()))),
        Err(VErr::Msg(m)) => Ok(vm.new_tuple((m, vm.ctx.none()))),
    }
}

fn n_wait_cursor(tab: usize, timeout_ms: i64, vm: &VirtualMachine) -> PyResult<bool> {
    cur()
        .wait_cursor(tab, timeout(timeout_ms))
        .map_err(|()| stopped_exc(vm))
}

/// Kör ett skript till slut på den aktuella tråden.
pub(crate) fn run(
    opts: ScriptOptions,
    shared: Arc<Shared>,
    signals: UserSignalReceiver,
) -> Result<(), String> {
    CURRENT.with(|c| *c.borrow_mut() = Some(shared.clone()));
    let r = run_inner(opts, &shared, signals);
    // Förbindelser som skriptet lämnat öppna stängs när körningen slutar.
    VRA.with(|v| v.borrow_mut().clear());
    CURRENT.with(|c| *c.borrow_mut() = None);
    r
}

fn run_inner(
    opts: ScriptOptions,
    shared: &Arc<Shared>,
    signals: UserSignalReceiver,
) -> Result<(), String> {
    let script_tab = opts.script_tab.unwrap_or_else(|| shared.host.active_tab());
    let path = opts.path.to_string_lossy().into_owned();

    ensure_std_fds();
    let mut settings = Settings::default();
    // Inbäddat läge: rör aldrig processens signalhanterare.
    settings.install_signal_handlers = false;
    settings.import_site = false;
    settings.argv = std::iter::once(path.clone()).chain(opts.args.iter().cloned()).collect();

    let interp = Interpreter::builder(settings)
        .init_stdlib()
        .init_hook(move |vm| vm.set_user_signal_channel(signals))
        .build();

    interp.enter(|vm| {
        let fmt_exc = |exc: &rustpython_vm::builtins::PyBaseExceptionRef| {
            let mut s = String::new();
            let _ = vm.write_exception(&mut s, exc);
            s
        };

        let prelude = vm.new_scope_with_builtins();
        let g = &prelude.globals;
        macro_rules! natives {
            ($($name:literal => $f:expr),* $(,)?) => {
                $( g.set_item($name, vm.new_function($name, $f).into(), vm)
                    .map_err(|e| fmt_exc(&e))?; )*
            };
        }
        natives! {
            "_n_send" => n_send,
            "_n_print_screen" => n_print_screen,
            "_n_send_special" => n_send_special,
            "_n_tab_count" => n_tab_count,
            "_n_active_tab" => n_active_tab,
            "_n_activate" => n_activate,
            "_n_caption" => n_caption,
            "_n_connected" => n_connected,
            "_n_screen_text" => n_screen_text,
            "_n_rows" => n_rows,
            "_n_cols" => n_cols,
            "_n_cursor_row" => n_cursor_row,
            "_n_cursor_col" => n_cursor_col,
            "_n_selection" => n_selection,
            "_n_log" => n_log,
            "_n_message_box" => n_message_box,
            "_n_prompt" => n_prompt,
            "_n_file_dialog" => n_file_dialog,
            "_n_clipboard_set" => n_clipboard_set,
            "_n_clipboard_get" => n_clipboard_get,
            "_n_connect" => n_connect,
            "_n_last_error" => n_last_error,
            "_n_set_last_error" => n_set_last_error,
            "_n_disconnect" => n_disconnect,
            "_n_remote_address" => n_remote_address,
            "_n_log_file" => n_log_file,
            "_n_set_log_file" => n_set_log_file,
            "_n_logging" => n_logging,
            "_n_set_logging" => n_set_logging,
            "_n_open_path" => n_open_path,
            "_n_quit" => n_quit,
            "_n_sleep" => n_sleep,
            "_n_get_flag" => n_get_flag,
            "_n_set_flag" => n_set_flag,
            "_n_match_index" => n_match_index,
            "_n_wait" => n_wait,
            "_n_wait_cursor" => n_wait_cursor,
            "_n_ext" => n_ext,
            "_n_vra_create" => n_vra_create,
            "_n_vra_members" => n_vra_members,
            "_n_vra_call" => n_vra_call,
        }
        let set = |k: &str, v: rustpython_vm::PyObjectRef| {
            g.set_item(k, v, vm).map_err(|e| fmt_exc(&e))
        };
        set("_script_path", vm.ctx.new_str(path.as_str()).into())?;
        set(
            "_script_args",
            vm.ctx
                .new_list(opts.args.iter().map(|a| vm.ctx.new_str(a.as_str()).into()).collect())
                .into(),
        )?;
        set("_script_tab", vm.ctx.new_int(script_tab).into())?;
        set("_crt_version", vm.ctx.new_str(CRT_VERSION).into())?;
        let env = opts
            .env
            .iter()
            .map(|(k, v)| {
                vm.new_tuple((vm.ctx.new_str(k.as_str()), vm.ctx.new_str(v.as_str())))
                    .into()
            })
            .collect();
        set("_script_env", vm.ctx.new_list(env).into())?;

        vm.run_string(prelude.clone(), PRELUDE, "<remotish-prelude>")
            .map_err(|e| format!("prelude: {}", fmt_exc(&e)))?;

        let main = vm.new_scope_with_builtins();
        main.globals
            .set_item("__name__", vm.ctx.new_str("__main__").into(), vm)
            .map_err(|e| fmt_exc(&e))?;
        main.globals
            .set_item("__file__", vm.ctx.new_str(path.as_str()).into(), vm)
            .map_err(|e| fmt_exc(&e))?;

        let source = opts.source.strip_prefix('\u{feff}').unwrap_or(&opts.source);
        let result = vm.run_string(main, source, &path);

        // Töm eventuell radbuffrad utskrift.
        if let Ok(flush) = prelude.globals.get_item("_flush_output", vm) {
            let _ = flush.call((), vm);
        }

        match result {
            Ok(_) => Ok(()),
            Err(exc) => {
                if shared.stopped() {
                    return Err(STOPPED_MESSAGE.to_owned());
                }
                if exc.fast_isinstance(vm.ctx.exceptions.system_exit) {
                    let ok = prelude
                        .globals
                        .get_item("_exit_ok", vm)
                        .and_then(|f| f.call((exc.clone(),), vm))
                        .map(|v| v.is(&vm.ctx.true_value))
                        .unwrap_or(false);
                    if ok {
                        return Ok(());
                    }
                }
                Err(fmt_exc(&exc))
            }
        }
    })
}

/// Tolken öppnar fd 0/1/2 som `sys.stdin/stdout/stderr` vid start och avbryter hela initieringen
/// om de saknas. Ett Windows GUI-program (appen startad utan konsol) har inga sådana, så de
/// kopplas till `NUL` en gång per process. Skriptens utdata går ändå till värdens logg (prelude.py).
fn ensure_std_fds() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[cfg(windows)]
        // SAFETY: anrop till CRT med giltiga argument; påverkar bara fd som saknar handtag.
        unsafe {
            for fd in 0..3 {
                // -1 = stängd, -2 = GUI-process utan konsol (_NO_CONSOLE_FILENO).
                if libc::get_osfhandle(fd) < 0 {
                    let flags = if fd == 0 { libc::O_RDONLY } else { libc::O_WRONLY };
                    let nul = libc::open(c"NUL".as_ptr(), flags);
                    if nul >= 0 && nul != fd {
                        libc::dup2(nul, fd);
                        libc::close(nul);
                    }
                }
            }
        }
    });
}
