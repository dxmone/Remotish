//! Tester av väntesemantik, tidsgränser, stopp och objektmodellen.

mod common;

use std::time::{Duration, Instant};

use common::{FakeHost, FakeTab, finish};
use remotish_pyscript::{STOPPED_MESSAGE, ScriptOptions};

fn one_tab() -> std::sync::Arc<FakeHost> {
    FakeHost::new(vec![FakeTab::new("t1", true)])
}

fn wait_waiting(host: &FakeHost, run: &remotish_pyscript::ScriptRun, tab: usize) {
    let f = run.feeder();
    host.wait_until("skriptet väntar", Duration::from_secs(30), |_| f.is_waiting(tab));
}

#[test]
fn hello_print_goes_to_log() {
    let host = one_tab();
    let run = host.run_source("print('hej', crt.Version)\nprint('utan radslut', end='')\n");
    finish(&run).unwrap();
    let logs = host.rec.lock().unwrap().logs.clone();
    assert_eq!(logs, vec!["hej 9.7.0 (Remotish)".to_string(), "utan radslut".to_string()]);
}

#[test]
fn wait_for_strings_returns_one_based_index_and_match_index() {
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Screen.Synchronous = True
i = crt.Screen.WaitForStrings(["alpha", "beta", "gamma"])
crt.Dialog.MessageBox("%d %d" % (i, crt.Screen.MatchIndex))
j = crt.Screen.WaitForStrings("x1", "y2", 5)
crt.Dialog.MessageBox("%d %d" % (j, crt.Screen.MatchIndex))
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
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Screen.Synchronous = True
crt.Dialog.MessageBox(str(crt.Screen.WaitForStrings(["Waiting for 10", "Waiting for 1"])))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "Waiting for 10");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["2"]);
}

#[test]
fn timeouts_return_false_zero_and_empty() {
    let host = one_tab();
    let start = Instant::now();
    let run = host.run_source(
        r##"
s = crt.Screen
a = s.WaitForString("never", 1)
b = s.WaitForStrings(["x", "y"], 1)
c = s.ReadString("never", 1)
d = s.WaitForString("never", 200, False, True)   # millisekunder
crt.Dialog.MessageBox(repr((a, b, c, d, s.MatchIndex)))
"##,
    );
    finish(&run).unwrap();
    let el = start.elapsed();
    assert_eq!(host.messages(), vec!["(False, 0, '', False, 0)"]);
    assert!(el >= Duration::from_millis(3200), "för kort: {el:?}");
    assert!(el < Duration::from_secs(20), "för långt: {el:?}");
}

#[test]
fn read_string_captures_text_before_match_and_consumes_it() {
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Screen.Synchronous = True
out = crt.Screen.ReadString(["$ ", "# "])
idx = crt.Screen.MatchIndex
rest = crt.Screen.ReadString("END")
crt.Dialog.MessageBox(repr((out, idx, rest)))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "line1\r\nline2\r\nroot# tailEND");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec![r"('line1\r\nline2\r\nroot', 2, 'tail')"]);
}

#[test]
fn synchronous_buffers_data_arriving_between_waits() {
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Screen.Synchronous = True
crt.Screen.WaitForString("first")
crt.Sleep(300)          # "second" kommer medan vi sover
crt.Dialog.MessageBox(str(crt.Screen.WaitForString("second", 2)))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "first");
    host.emit(0, " second");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["True"]);
}

#[test]
fn not_synchronous_drops_data_outside_waits() {
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Screen.Synchronous = False
crt.Screen.WaitForString("first")
crt.Sleep(500)
crt.Dialog.MessageBox(str(crt.Screen.WaitForString("second", 1)))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "first");
    // Kommer medan skriptet sover – ska inte ses.
    std::thread::sleep(Duration::from_millis(150));
    host.emit(0, "second");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["False"]);
}

#[test]
fn ignore_case_property_and_argument() {
    let host = one_tab();
    let run = host.run_source(
        r##"
s = crt.Screen
s.Synchronous = True
a = s.WaitForString("password:", 2, True)
s.IgnoreCase = True
b = s.WaitForString("LOGIN", 2)
s.IgnoreCase = False
c = s.WaitForString("abc", 1)
crt.Dialog.MessageBox(repr((a, b, c)))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "Password: login: ABC");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["(True, True, False)"]);
}

#[test]
fn ignore_escape_strips_ansi_sequences() {
    let host = one_tab();
    let run = host.run_source(
        r##"
s = crt.Screen
s.Synchronous = True
s.IgnoreEscape = True
crt.Dialog.MessageBox(repr(s.ReadString("$")))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.emit(0, "\x1b[01;34mdir\x1b[0m file\r\n\x1b]0;title\x07$");
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec![r"'dir file\r\n'"]);
}

#[test]
fn disconnect_during_wait_raises_script_error() {
    let host = one_tab();
    let run = host.run_source(
        r##"
try:
    crt.Screen.WaitForString("never")
except ScriptError as e:
    crt.Dialog.MessageBox("err: " + str(e))
"##,
    );
    wait_waiting(&host, &run, 0);
    host.set_connected(0, false);
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec!["err: Screen: Session is not connected"]);
}

#[test]
fn stop_interrupts_blocking_wait() {
    let host = one_tab();
    let run = host.run_source("crt.Screen.WaitForString('never')\n");
    wait_waiting(&host, &run, 0);
    let t = Instant::now();
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn stop_interrupts_sleep() {
    let host = one_tab();
    let run = host.run_source("crt.Dialog.MessageBox('in')\ncrt.Sleep(600000)\n");
    host.wait_until("sover", Duration::from_secs(30), |h| !h.messages().is_empty());
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
}

#[test]
fn stop_interrupts_pure_python_loop_even_if_exceptions_are_caught() {
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Dialog.MessageBox('loop')
n = 0
while True:
    try:
        n += 1
    except Exception:
        pass
"##,
    );
    host.wait_until("loopar", Duration::from_secs(30), |h| !h.messages().is_empty());
    std::thread::sleep(Duration::from_millis(100));
    assert!(run.finished().is_none());
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
}

#[test]
fn errors_are_reported_with_traceback() {
    let host = one_tab();
    let run = host.run_source("x = 1\nraise ValueError('trasigt')\n");
    let err = finish(&run).unwrap_err();
    assert!(err.contains("ValueError: trasigt"), "{err}");
    assert!(err.contains("test.py"), "{err}");

    let run = host.run_source("def f(:\n  pass\n");
    let err = finish(&run).unwrap_err();
    assert!(err.contains("SyntaxError"), "{err}");
}

#[test]
fn quit_and_sys_exit_are_success() {
    let host = one_tab();
    finish(&host.run_source("import sys\nsys.exit(0)\n")).unwrap();
    finish(&host.run_source("crt.Quit()\nraise ValueError('nås inte')\n")).unwrap();
    assert!(host.rec.lock().unwrap().quit);
    assert!(finish(&host.run_source("import sys\nsys.exit(3)\n")).is_err());
}

#[test]
fn tabs_are_one_based_and_bound() {
    let host = FakeHost::new(vec![
        FakeTab::new("a", true),
        FakeTab::new("b", false),
        FakeTab::new("c", true),
    ]);
    *host.active.lock().unwrap() = 2;
    let run = host.run_source(
        r##"
out = []
out.append(crt.GetTabCount())
t = crt.GetTab(2)
out.append((t.Index, t.Caption, t.Session.Connected))
out.append(crt.GetScriptTab().Index)
crt.GetTab(1).Activate()
out.append(crt.GetActiveTab().Caption)
crt.GetScriptTab().Screen.Send("to-c")
crt.Screen.Send("to-active")
try:
    crt.GetTab(4)
except ScriptError:
    out.append("bad index")
crt.Dialog.MessageBox(repr(out))
"##,
    );
    finish(&run).unwrap();
    assert_eq!(
        host.messages(),
        vec!["[3, (2, 'b', False), 3, 'a', 'bad index']"]
    );
    assert_eq!(host.sent(2), "to-c");
    assert_eq!(host.sent(0), "to-active");
}

#[test]
fn screen_get_get2_and_cursor() {
    let host = FakeHost::new(vec![
        FakeTab::new("t", true).with_screen("first line\nsecond line\nprompt$ "),
    ]);
    let run = host.run_source(
        r##"
s = crt.Screen
r = (s.CurrentRow, s.CurrentColumn, s.Rows, s.Columns)
crt.Dialog.MessageBox(repr(r))
crt.Dialog.MessageBox(repr(s.Get(1, 1, 2, 6)))
crt.Dialog.MessageBox(repr(s.Get2(1, 1, 2, 6)))
crt.Dialog.MessageBox(repr(s.Get(3, 0, 3, s.CurrentColumn - 1).strip()))
"##,
    );
    finish(&run).unwrap();
    assert_eq!(
        host.messages(),
        vec![
            "(3, 9, 24, 80)",
            "'first second'",
            r"'first \r\nsecond'",
            "'prompt$'",
        ]
    );
}

#[test]
fn wait_for_cursor_detects_movement_and_times_out() {
    let host = one_tab();
    let run = host.run_source(
        r##"
crt.Dialog.MessageBox("start")
a = crt.Screen.WaitForCursor(10)
b = crt.Screen.WaitForCursor(1)
crt.Dialog.MessageBox(repr((a, b)))
"##,
    );
    host.wait_until("start", Duration::from_secs(30), |h| !h.messages().is_empty());
    std::thread::sleep(Duration::from_millis(200));
    host.emit(0, "text");
    finish(&run).unwrap();
    assert_eq!(host.messages()[1], "(True, False)");
}

#[test]
fn send_keys_translation_arguments_and_clipboard() {
    let host = one_tab();
    let run = host.run(ScriptOptions {
        source: r##"
crt.Screen.SendKeys("ls~{TAB}^c{UP}")
crt.Clipboard.Text = "klipp"
a = crt.Arguments
crt.Dialog.MessageBox(repr((a.Count, a.GetArg(1), list(a), crt.Clipboard.Text, crt.ScriptFullName)))
import sys
crt.Dialog.MessageBox(repr(sys.argv))
"##
        .into(),
        path: r"C:\scripts\x.py".into(),
        args: vec!["one".into(), "two".into()],
        ..Default::default()
    });
    finish(&run).unwrap();
    assert_eq!(host.sent(0), "ls\r\t\x03\x1b[A");
    assert_eq!(
        host.messages(),
        vec![
            r"(2, 'two', ['one', 'two'], 'klipp', 'C:\\scripts\\x.py')".to_string(),
            r"['C:\\scripts\\x.py', 'one', 'two']".to_string(),
        ]
    );
}

#[test]
fn dialogs_pass_arguments_and_answers() {
    let host = one_tab();
    host.answer_prompt(Some("svar"));
    host.answer_prompt(None);
    host.answer_box(remotish_pyscript::consts::IDNO);
    let run = host.run_source(
        r##"
a = crt.Dialog.Prompt("fråga", "titel", "förval", True)
b = crt.Dialog.Prompt("fråga2")
c = crt.Dialog.Prompt("fråga3", "t", "def")
r = crt.Dialog.MessageBox("ok?", "rubrik", BUTTON_YESNO | ICON_QUESTION)
crt.Dialog.MessageBox(repr((a, b, c, r == IDNO)))
"##,
    );
    finish(&run).unwrap();
    let rec = host.rec.lock().unwrap();
    assert_eq!(rec.prompts[0], ("fråga".into(), "titel".into(), "förval".into(), true));
    assert_eq!(rec.messages[0], ("ok?".into(), "rubrik".into(), 4 | 32));
    assert_eq!(rec.messages[1].0, "('svar', '', 'def', True)");
}

#[test]
fn env_overlay_does_not_touch_process_environment() {
    let host = one_tab();
    let run = host.run(ScriptOptions {
        source: "import os\ncrt.Dialog.MessageBox(os.environ['REMOTISH_TEST_VAR'] + ' ' + os.path.expanduser('~'))\n".into(),
        path: "t.py".into(),
        env: vec![
            ("REMOTISH_TEST_VAR".into(), "satt".into()),
            ("USERPROFILE".into(), r"C:\fake\home".into()),
        ],
        ..Default::default()
    });
    finish(&run).unwrap();
    assert_eq!(host.messages(), vec![r"satt C:\fake\home"]);
    assert!(std::env::var("REMOTISH_TEST_VAR").is_err());
}
