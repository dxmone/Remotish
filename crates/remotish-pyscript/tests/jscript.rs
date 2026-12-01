//! JScript (`# $language = "JScript"`, `.js`) i Windows egen JScript-motor via
//! Active Scripting – samma `crt`-objektmodell, värd och väntesemantik som VBScript och Python.
#![cfg(windows)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{FakeHost, FakeTab, finish};
use remotish_pyscript::{STOPPED_MESSAGE, ScriptLanguage, ScriptOptions, ScriptRun};

/// Finns JScript-motorn? Den följer med alla Windows-versioner; saknas den är det ett fel när
/// `REMOTISH_REQUIRE_INTEGRATION` är satt.
fn jscript_or_skip() -> bool {
    if remotish_pyscript::jscript_available() {
        return true;
    }
    if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
        panic!("JScript-motorn saknas (jscript.dll) men REMOTISH_REQUIRE_INTEGRATION är satt");
    }
    eprintln!("hoppar över: JScript-motorn saknas på den här datorn");
    false
}

fn run_js(host: &Arc<FakeHost>, source: &str) -> ScriptRun {
    host.run_with(
        ScriptRun::start_auto,
        ScriptOptions { source: source.into(), path: "test.js".into(), ..Default::default() },
    )
}

fn one_tab() -> Arc<FakeHost> {
    FakeHost::new(vec![FakeTab::new("t1", true)])
}

fn wait_waiting(host: &FakeHost, run: &ScriptRun, tab: usize) {
    let f = run.feeder();
    host.wait_until("skriptet väntar", Duration::from_secs(30), |_| f.is_waiting(tab));
}

#[test]
fn language_detection_for_jscript() {
    let d = ScriptLanguage::detect;
    assert_eq!(d("# $language = \"JScript\"\r\n# $interface = \"1.0\"\r\nx", Path::new("a.txt")), Some(ScriptLanguage::JScript));
    assert_eq!(d("#$language=\"javascript\"\n", Path::new("a")), Some(ScriptLanguage::JScript));
    assert_eq!(d("crt.Screen.Send(\"x\");", Path::new("x.JS")), Some(ScriptLanguage::JScript));
    // Rubriken vinner över filändelsen.
    assert_eq!(d("# $language = \"VBScript\"\nx", Path::new("a.js")), Some(ScriptLanguage::VBScript));
}

#[test]
fn jscript_header_global_code_then_main() {
    if !jscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = run_js(
        &host,
        "# $language = \"JScript\"\r\n# $interface = \"1.0\"\r\n\r\n\
         crt.Dialog.MessageBox(\"global \" + crt.Version);\r\n\
         function main() {\r\n  crt.Dialog.MessageBox(\"main \" + crt.GetScriptTab().Caption);\r\n}\r\n",
    );
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["global 9.7.0 (Remotish)", "main t1"]);

    // `Main` med versal fungerar också, och utan main körs bara den globala koden.
    let run = run_js(&host, "function Main() { crt.Dialog.MessageBox('Main'); }\n");
    finish(&run).unwrap();
    let run = run_js(&host, "crt.Dialog.MessageBox('bara global');\n");
    finish(&run).unwrap();
    let m = host.messages();
    assert_eq!(&m[2..], ["Main", "bara global"]);
}

#[test]
fn jscript_waits_send_and_arrays() {
    if !jscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = run_js(
        &host,
        r##"
crt.Screen.Synchronous = true;
crt.Screen.Send("show version\r");
var i = crt.Screen.WaitForStrings(["alpha", "beta", "gamma"], 10);
crt.Dialog.MessageBox(i + " " + crt.Screen.MatchIndex);
var t = crt.Screen.ReadString("#", 10);
crt.Dialog.MessageBox("[" + t + "]");
var ok = crt.Screen.WaitForString("finns inte", 1);
crt.Dialog.MessageBox("timeout " + ok);
crt.Screen.IgnoreCase = true;
crt.Dialog.MessageBox("ic " + crt.Screen.IgnoreCase + " rader " + crt.Screen.Rows);
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "noise beta");
    wait_waiting(&host, &run, 0);
    host.emit(0, "Version 1.2\r\nrouter#");
    finish(&run).unwrap();
    assert_eq!(host.sent(0), "show version\r");
    assert_eq!(host.messages(), vec!["2 2", "[Version 1.2\r\nrouter]", "timeout false", "ic true rader 24"]);
}

#[test]
fn jscript_errors_are_catchable_and_reported_with_line() {
    if !jscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = run_js(
        &host,
        r#"
try {
    crt.GetTab(9);
} catch (e) {
    crt.Dialog.MessageBox("fångat: " + e.message);
}
crt.Dialog.MessageBox(crt.Arguments.Count);
nonexistent.call();
"#,
    );
    let err = finish(&run).unwrap_err();
    assert_eq!(host.messages(), vec!["fångat: GetTab: invalid tab index 9", "0"]);
    assert!(err.contains("test.js(8, 1)"), "{err}");
    assert!(err.contains("nonexistent"), "{err}");
}

#[test]
fn jscript_activexobject_goes_through_host() {
    if !jscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = run_js(
        &host,
        r#"
var sh = new ActiveXObject("WScript.Shell");
sh.Run("\"C:\\Temp\\rapport.txt\"");
var fso = new ActiveXObject("Scripting.FileSystemObject");
crt.Dialog.MessageBox(fso.GetExtensionName("a.b.txt"));
try { new ActiveXObject("Finns.Inte"); } catch (e) { crt.Dialog.MessageBox(e.message); }
"#,
    );
    finish(&run).unwrap();
    assert_eq!(host.rec.lock().unwrap().opened, vec![Path::new("C:\\Temp\\rapport.txt").to_path_buf()]);
    let m = host.messages();
    assert_eq!(m[0], "txt");
    assert!(m[1].contains("Finns.Inte"), "{m:?}");
}

#[test]
fn jscript_quit_and_stop() {
    if !jscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = run_js(&host, "crt.Dialog.MessageBox('före'); crt.Quit(); crt.Dialog.MessageBox('efter');\n");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["före"]);
    assert!(host.rec.lock().unwrap().quit);

    // Stopp avbryter både väntan och en ren JScript-loop.
    let run = run_js(&host, "crt.Screen.WaitForString('kommer aldrig');\n");
    wait_waiting(&host, &run, 0);
    run.stop();
    assert_eq!(finish(&run).unwrap_err(), STOPPED_MESSAGE);
    let run = run_js(&host, "while (true) { var x = 1; }\n");
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    run.stop();
    assert_eq!(finish(&run).unwrap_err(), STOPPED_MESSAGE);
    assert!(t.elapsed() < Duration::from_secs(10));
}
