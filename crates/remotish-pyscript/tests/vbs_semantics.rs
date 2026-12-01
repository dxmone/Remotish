//! VBScript: samma semantik som Python-testerna (väntan, tidsgränser,
//! stopp, objektmodellen) mot samma fejkvärd, i Windows egen VBScript-motor.
#![cfg(windows)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{FakeHost, FakeTab, finish, temp_dir, vbscript_or_skip};
use remotish_pyscript::{STOPPED_MESSAGE, ScriptLanguage, ScriptOptions, ScriptRun, consts};

fn one_tab() -> Arc<FakeHost> {
    FakeHost::new(vec![FakeTab::new("t1", true)])
}

fn wait_waiting(host: &FakeHost, run: &ScriptRun, tab: usize) {
    let f = run.feeder();
    host.wait_until("skriptet väntar", Duration::from_secs(30), |_| f.is_waiting(tab));
}

#[test]
fn header_global_code_then_main() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        "# $language = \"VBScript\"\r\n# $interface = \"1.0\"\r\n\
         crt.Dialog.MessageBox \"global \" & crt.Version\r\n\
         Sub main\r\n  crt.Dialog.MessageBox \"main\"\r\nEnd Sub\r\n",
    );
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["global 9.7.0 (Remotish)", "main"]);

    // Utan Main körs bara den globala koden; LF-radslut går också bra.
    let run = host.run_vbs("crt.Dialog.MessageBox \"bara global\"\n");
    finish(&run).unwrap();
    assert_eq!(host.messages().last().unwrap(), "bara global");
}

#[test]
fn wait_for_strings_returns_one_based_index_and_match_index() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
crt.Screen.Synchronous = True
i = crt.Screen.WaitForStrings(Array("alpha", "beta", "gamma"))
crt.Dialog.MessageBox i & " " & crt.Screen.MatchIndex
j = crt.Screen.WaitForStrings("x1", "y2", 5)
crt.Dialog.MessageBox j & " " & crt.Screen.MatchIndex
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "noise beta gamma");
    wait_waiting(&host, &run, 0);
    host.emit(0, "...y2");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["2 2", "2 2"]);
}

#[test]
fn earliest_completed_match_wins() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
crt.Screen.Synchronous = True
v = Array("Waiting for 10", "Waiting for 1")
crt.Dialog.MessageBox crt.Screen.WaitForStrings(v)
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "Waiting for 10");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["2"]);
}

#[test]
fn timeouts_return_false_zero_and_empty() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let start = Instant::now();
    let run = host.run_vbs(
        r##"
Set s = crt.Screen
a = s.WaitForString("never", 1)
b = s.WaitForStrings(Array("x", "y"), 1)
c = s.ReadString("never", 1)
d = s.WaitForString("never", 200, False, True)   ' millisekunder
crt.Dialog.MessageBox (a = False) & "|" & b & "|" & c & "|" & (d = False) & "|" & s.MatchIndex
"##,
    );
    finish(&run).unwrap();
    let el = start.elapsed();
    assert_eq!(host.messages(), vec!["True|0||True|0"]);
    assert!(el >= Duration::from_millis(3200), "för kort: {el:?}");
    assert!(el < Duration::from_secs(20), "för långt: {el:?}");
}

#[test]
fn read_string_captures_text_before_match_and_consumes_it() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
crt.Screen.Synchronous = True
out = crt.Screen.ReadString(Array("$ ", "# "))
idx = crt.Screen.MatchIndex
rest = crt.Screen.ReadString("END")
crt.Dialog.MessageBox Replace(out, vbCrLf, "\n") & "|" & idx & "|" & rest
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "line1\r\nline2\r\nroot# tailEND");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec![r"line1\nline2\nroot|2|tail"]);
}

#[test]
fn synchronous_buffers_data_arriving_between_waits() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
crt.Screen.Synchronous = True
crt.Screen.WaitForString "first"
crt.Sleep 300
crt.Dialog.MessageBox crt.Screen.WaitForString("second", 2) & "|" & crt.Screen.Synchronous
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "first");
    host.emit(0, " second");
    finish(&run).unwrap();
    // Booleska värden blir text enligt användarens språkinställning.
    let m = host.messages();
    let (a, b) = m[0].split_once('|').unwrap();
    assert_eq!(a, b, "{m:?}");
    assert_ne!(a, "0");
}

#[test]
fn not_synchronous_drops_data_outside_waits() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
crt.Screen.Synchronous = False
crt.Screen.WaitForString "first"
crt.Sleep 500
crt.Dialog.MessageBox CInt(crt.Screen.WaitForString("second", 1))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "first");
    std::thread::sleep(Duration::from_millis(150));
    host.emit(0, "second");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["0"]);
}

#[test]
fn ignore_case_property_and_argument() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
Set s = crt.Screen
s.Synchronous = True
a = s.WaitForString("password:", 2, True)
s.IgnoreCase = True
b = s.WaitForString("LOGIN", 2)
s.IgnoreCase = False
c = s.WaitForString("abc", 1)
crt.Dialog.MessageBox CInt(a) & CInt(b) & CInt(c)
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "Password: login: ABC");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["-1-10"]);
}

#[test]
fn ignore_escape_strips_ansi_sequences() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
Set s = crt.Screen
s.Synchronous = True
s.IgnoreEscape = True
crt.Dialog.MessageBox Replace(s.ReadString("$"), vbCrLf, "\n") & "|" & CInt(s.IgnoreEscape)
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "\x1b[01;34mdir\x1b[0m file\r\n\x1b]0;title\x07$");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec![r"dir file\n|-1"]);
}

#[test]
fn disconnect_during_wait_raises_catchable_error() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
On Error Resume Next
crt.Screen.WaitForString "never"
crt.Dialog.MessageBox "err: " & Err.Description
"##,
    );
    wait_waiting(&host, &run, 0);
    host.set_connected(0, false);
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["err: Screen: Session is not connected"]);
}

#[test]
fn stop_interrupts_blocking_wait_even_with_on_error_resume_next() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        "On Error Resume Next\r\ncrt.Screen.WaitForString \"never\"\r\ncrt.Dialog.MessageBox \"nås inte\"\r\n",
    );
    wait_waiting(&host, &run, 0);
    let t = Instant::now();
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(host.messages().is_empty(), "{:?}", host.messages());
}

#[test]
fn stop_interrupts_sleep() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs("crt.Dialog.MessageBox \"in\"\r\ncrt.Sleep 600000\r\n");
    host.wait_until("sover", Duration::from_secs(30), |h| !h.messages().is_empty());
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
}

#[test]
fn stop_interrupts_pure_loop_even_if_errors_are_ignored() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
Sub Main
    On Error Resume Next
    crt.Dialog.MessageBox "loop"
    n = 0
    Do
        n = n + 1
        x = 1 / 0
    Loop
End Sub
"##,
    );
    host.wait_until("loopar", Duration::from_secs(30), |h| !h.messages().is_empty());
    std::thread::sleep(Duration::from_millis(100));
    assert!(run.finished().is_none());
    let t = Instant::now();
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn errors_report_line_and_description() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    // Rubrikraderna räknas: felet ligger på rad 5 i filen.
    let run = host.run_vbs(
        "# $language = \"VBScript\"\r\n# $interface = \"1.0\"\r\n\r\nx = 1\r\ny = x / 0\r\n",
    );
    let err = finish(&run).unwrap_err();
    assert!(err.starts_with("test.vbs(5, 1)"), "{err}");
    assert!(err.contains("Division by zero") || err.contains("Division med noll"), "{err}");
    assert!(err.contains("y = x / 0"), "{err}");

    // Fel inne i Main och fel från objektmodellen.
    let run = host.run_vbs("Sub Main\r\n  crt.GetTab 7\r\nEnd Sub\r\n");
    let err = finish(&run).unwrap_err();
    assert!(err.starts_with("test.vbs(2, 3)"), "{err}");
    assert!(err.contains("GetTab: invalid tab index 7"), "{err}");

    // Syntaxfel.
    let run = host.run_vbs("x = 1\r\nIf x Then\r\n");
    let err = finish(&run).unwrap_err();
    assert!(err.starts_with("test.vbs(3,") || err.starts_with("test.vbs(2,"), "{err}");
    assert!(err.contains("compilation error") || err.contains("kompileringsfel"), "{err}");
}

#[test]
fn quit_is_success_and_ends_script() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    finish(&host.run_vbs("crt.Quit\r\ncrt.Dialog.MessageBox \"nås inte\"\r\n")).unwrap();
    finish(&host.run_vbs(
        "Sub Main\r\nOn Error Resume Next\r\ncrt.Quit\r\ncrt.Dialog.MessageBox \"nås inte\"\r\nEnd Sub\r\n",
    ))
    .unwrap();
    assert!(host.rec.lock().unwrap().quit);
    assert!(host.messages().is_empty(), "{:?}", host.messages());
}

#[test]
fn tabs_are_one_based_and_bound() {
    if !vbscript_or_skip() {
        return;
    }
    let host = FakeHost::new(vec![
        FakeTab::new("a", true),
        FakeTab::new("b", false),
        FakeTab::new("c", true),
    ]);
    *host.active.lock().unwrap() = 2;
    let run = host.run_vbs(
        r##"
out = crt.GetTabCount
Set t = crt.GetTab(2)
out = out & "|" & t.Index & "," & t.Caption & "," & CInt(t.Session.Connected)
out = out & "|" & crt.GetScriptTab.Index
crt.GetTab(1).Activate
out = out & "|" & crt.GetActiveTab().Caption
crt.GetScriptTab.Screen.Send "to-c"
crt.Screen.Send "to-active"
On Error Resume Next
crt.GetTab 4
If Err.Number <> 0 Then out = out & "|" & Err.Description
On Error Goto 0
crt.Dialog.MessageBox out
"##,
    );
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["3|2,b,0|3|a|GetTab: invalid tab index 4"]);
    assert_eq!(host.sent(2), "to-c");
    assert_eq!(host.sent(0), "to-active");
}

#[test]
fn screen_get_get2_and_cursor() {
    if !vbscript_or_skip() {
        return;
    }
    let host = FakeHost::new(vec![
        FakeTab::new("t", true).with_screen("first line\nsecond line\nprompt$ "),
    ]);
    let run = host.run_vbs(
        r##"
Set s = crt.Screen
crt.Dialog.MessageBox s.CurrentRow & "," & s.CurrentColumn & "," & s.Rows & "," & s.Columns
crt.Dialog.MessageBox "[" & s.Get(1, 1, 2, 6) & "]"
crt.Dialog.MessageBox "[" & Replace(s.Get2(1, 1, 2, 6), vbCrLf, "\r\n") & "]"
crt.Dialog.MessageBox "[" & Trim(s.Get(3, 0, 3, s.CurrentColumn - 1)) & "]"
"##,
    );
    finish(&run).unwrap();
    assert_eq!(
        host.messages(),
        vec!["3,9,24,80", "[first second]", r"[first \r\nsecond]", "[prompt$]"]
    );
}

#[test]
fn wait_for_cursor_detects_movement_and_times_out() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs(
        r##"
crt.Dialog.MessageBox "start"
a = crt.Screen.WaitForCursor(10)
b = crt.Screen.WaitForCursor(1)
crt.Dialog.MessageBox CInt(a) & "," & CInt(b)
"##,
    );
    host.wait_until("start", Duration::from_secs(30), |h| !h.messages().is_empty());
    std::thread::sleep(Duration::from_millis(200));
    host.emit(0, "text");
    finish(&run).unwrap();
    assert_eq!(host.messages()[1], "-1,0");
}

#[test]
fn send_keys_arguments_clipboard_and_script_name() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_vbs_with(ScriptOptions {
        source: r##"
crt.Screen.SendKeys "ls~{TAB}^c{UP}"
crt.Clipboard.Text = "klipp"
crt.Clipboard.Format = "CF_UNICODETEXT"
Set a = crt.Arguments
crt.Dialog.MessageBox a.Count & "|" & a.GetArg(1) & "|" & crt.Arguments(0) & "|" & a(1) & "|" & _
    crt.Clipboard.Text & "|" & crt.Clipboard.Format & "|" & crt.ScriptFullName
"##
        .into(),
        path: r"C:\scripts\x.vbs".into(),
        args: vec!["one".into(), "two".into()],
        ..Default::default()
    });
    finish(&run).unwrap();
    assert_eq!(host.sent(0), "ls\r\t\x03\x1b[A");
    assert_eq!(
        host.messages(),
        vec![r"2|two|one|two|klipp|CF_UNICODETEXT|C:\scripts\x.vbs"]
    );
}

#[test]
fn dialogs_msgbox_and_inputbox_go_to_host() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    host.answer_prompt(Some("svar"));
    host.answer_prompt(None);
    host.answer_prompt(Some("ib"));
    host.answer_box(consts::IDNO);
    host.answer_box(consts::IDYES);
    let run = host.run_vbs(
        r##"
a = crt.Dialog.Prompt("fråga", "titel", "förval", True)
b = crt.Dialog.Prompt("fråga2")
c = InputBox("fråga3", "t", "def")
d = InputBox("fråga4", "t", "def")
r = crt.Dialog.MessageBox("ok?", "rubrik", BUTTON_YESNO Or ICON_QUESTION)
r2 = MsgBox("ok2?", vbYesNo, "rubrik2")
MsgBox a & "|" & b & "|" & c & "|" & d & "|" & (r = vbNo) & "|" & (r2 = vbYes)
"##,
    );
    // BUTTON_* finns inte i VBScript: odefinierade
    // variabler blir Empty, så knapparna blir 0.
    finish(&run).unwrap();
    let rec = host.rec.lock().unwrap();
    assert_eq!(rec.prompts[0], ("fråga".into(), "titel".into(), "förval".into(), true));
    assert_eq!(rec.prompts[2], ("fråga3".into(), "t".into(), "def".into(), false));
    assert_eq!(rec.messages[0], ("ok?".into(), "rubrik".into(), 0));
    assert_eq!(rec.messages[1], ("ok2?".into(), "rubrik2".into(), 4));
    let last = &rec.messages[2].0;
    let parts: Vec<_> = last.split('|').collect();
    assert_eq!(&parts[..4], &["svar", "", "ib", "def"], "{last}");
    assert_eq!(parts[4], parts[5], "{last}");
}

#[test]
fn wscript_shell_run_and_special_folders_go_via_host() {
    if !vbscript_or_skip() {
        return;
    }
    let home = temp_dir("vbs-shell");
    let host = one_tab();
    let run = host.run_vbs_with(ScriptOptions {
        source: r##"
Set sh = CreateObject("WScript.Shell")
docs = sh.SpecialFolders("MyDocuments")
sh.Run Chr(34) & docs & "\a.txt" & Chr(34)
sh.Run "explorer /e,/select,""" & docs & "\b.txt"""
sh.Run "notepad.exe x"
Set fso = CreateObject("Scripting.FileSystemObject")
crt.Dialog.MessageBox docs & "|" & fso.GetFileName("C:\x\y.txt") & "|" & CInt(Len(sh.ExpandEnvironmentStrings("%SystemRoot%")) > 3)
"##
        .into(),
        path: "shell.vbs".into(),
        env: vec![("USERPROFILE".into(), home.to_string_lossy().into_owned())],
        ..Default::default()
    });
    finish(&run).unwrap();
    let docs = home.join("Documents");
    let rec = host.rec.lock().unwrap();
    assert_eq!(rec.opened, vec![docs.join("a.txt"), docs.clone()]);
    assert!(rec.logs.iter().any(|l| l.contains("notepad.exe x")), "{:?}", rec.logs);
    assert_eq!(rec.messages[0].0, format!("{}|y.txt|-1", docs.display()));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn session_connect_rebinds_tab_and_reports_errors() {
    if !vbscript_or_skip() {
        return;
    }
    let host = FakeHost::new(vec![FakeTab::new("old", false)]);
    host.set_connector(|spec| {
        if spec.contains("bad") {
            return Err("Unable to resolve hostname bad".into());
        }
        Ok(("new".into(), common::shell_device("$ ", vec![]), "hi\r\n$ ".into()))
    });
    let run = host.run_vbs(
        r##"
Set t = crt.GetScriptTab
t.Session.Connect "/S ""good"""
Set t2 = crt.Session.ConnectInTab("/S ""good2""")
On Error Resume Next
crt.Session.Connect "/S ""bad"""
e = Err.Description
On Error Goto 0
crt.Dialog.MessageBox t.Index & "|" & t.Caption & "|" & t2.Index & "|" & e & "|" & crt.GetLastErrorMessage
"##,
    );
    finish(&run).unwrap();
    assert_eq!(
        host.messages(),
        vec!["1|new|2|Unable to resolve hostname bad|Unable to resolve hostname bad"]
    );
}

#[test]
fn language_detection() {
    use std::path::Path;
    let d = ScriptLanguage::detect;
    assert_eq!(d("# $language = \"VBScript\"\r\nx", Path::new("a.txt")), Some(ScriptLanguage::VBScript));
    assert_eq!(d("#$language = \"Python\"\nx", Path::new("a.vbs")), Some(ScriptLanguage::Python));
    assert_eq!(d("\u{feff}#$language=\"python3\"\n", Path::new("a")), Some(ScriptLanguage::Python));
    assert_eq!(d("Sub Main\nEnd Sub", Path::new("x.VBS")), Some(ScriptLanguage::VBScript));
    assert_eq!(d("print(1)", Path::new("x.py")), Some(ScriptLanguage::Python));
    assert_eq!(d("print(1)", Path::new("x.rhai")), None);
}

#[test]
fn start_auto_picks_vbscript_from_header() {
    if !vbscript_or_skip() {
        return;
    }
    let host = one_tab();
    let run = host.run_with(
        ScriptRun::start_auto,
        ScriptOptions {
            source: "#$language = \"VBScript\"\r\ncrt.Dialog.MessageBox TypeName(crt)\r\n".into(),
            path: "noext".into(),
            ..Default::default()
        },
    );
    finish(&run).unwrap();
    assert_eq!(host.messages().len(), 1);
}
