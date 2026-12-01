//! Integrationstester: kör de medföljande VBScript-exemplen för crt-skript-API:t
//! **oförändrade**, direkt från installationskatalogen `SCRIPT_DIR` (de är
//! tredjepartsskript och kopieras aldrig in i repot), mot samma fejkvärd som Python-skripten.
//!
//! Saknas katalogen eller VBScript-motorn hoppas testerna över, utom när
//! miljövariabeln `REMOTISH_REQUIRE_INTEGRATION` är satt – då blir det fel.
#![cfg(windows)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use common::{FakeHost, FakeTab, finish, shell_device, temp_dir, vbscript_or_skip};
use remotish_pyscript::{ConnectTarget, STOPPED_MESSAGE, ScriptOptions, ScriptRun, consts};

const SCRIPT_DIR: &str = r"C:\Program Files\VanDyke Software\SecureCRT\Scripts";

/// Alla .vbs-skript som har ett test här.
const COVERED: &[&str] = &[
    "AddCommentToLogFile.vbs",
    "AutoResponder.vbs",
    "BasicReadStringExample.vbs",
    "ConnectToMultipleSessionsAndSendCommands.vbs",
    "CopyOutputToClipboard.vbs",
    "GoogleSelectedText.vbs",
    "LogOutputOfSpecificCommand-UseReadString.vbs",
    "SaveSelectedTextToFile.vbs",
    "SendCommandToAllTabs.vbs",
    "example1.vbs",
    "example2.vbs",
    "example3.vbs",
];

/// Skript som medvetet inte körs: de styr Internet Explorer
/// (`InternetExplorer.Application`) som dialog och kräver en användare.
const NOT_RUN: &[&str] = &["UseIEAsCustomDialog.vbs", "UseIEAsListOutput.vbs"];

fn script_dir() -> Option<PathBuf> {
    if !vbscript_or_skip() {
        return None;
    }
    let dir = PathBuf::from(SCRIPT_DIR);
    if dir.is_dir() {
        return Some(dir);
    }
    if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
        panic!("exempelskripten saknas i {SCRIPT_DIR} men REMOTISH_REQUIRE_INTEGRATION är satt");
    }
    eprintln!("hoppar över: exempelskripten saknas i {SCRIPT_DIR}");
    None
}

/// Läser ett skript från installationen; `None` = hoppa över testet.
fn load(name: &str) -> Option<ScriptOptions> {
    let path = script_dir()?.join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("kan inte läsa {}: {e}", path.display()));
    // Exemplen är ANSI (Windows-1252); läs dem som Latin-1 om de inte är UTF-8.
    let source = String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
    Some(ScriptOptions {
        source,
        path,
        ..Default::default()
    })
}

fn run(host: &Arc<FakeHost>, opts: ScriptOptions) -> ScriptRun {
    host.run_vbs_with(opts)
}

fn wait_waiting(host: &FakeHost, run: &ScriptRun, tab: usize) {
    let f = run.feeder();
    host.wait_until("skriptet väntar på data", Duration::from_secs(30), |_| f.is_waiting(tab));
}

/// Hemkatalog för skriptet (`USERPROFILE`); "Mina dokument" blir
/// `<hem>\Documents` via `WScript.Shell.SpecialFolders`.
fn with_home(opts: &mut ScriptOptions, name: &str) -> (PathBuf, PathBuf) {
    let home = temp_dir(name);
    let docs = home.join("Documents");
    std::fs::create_dir_all(&docs).unwrap();
    opts.env = vec![("USERPROFILE".into(), home.to_string_lossy().into_owned())];
    (home, docs)
}

#[test]
fn all_bundled_scripts_covered() {
    let Some(dir) = script_dir() else { return };
    let mut missing = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        if name.to_ascii_lowercase().ends_with(".vbs")
            && !COVERED.contains(&name.as_str())
            && !NOT_RUN.contains(&name.as_str())
        {
            missing.push(name);
        }
    }
    assert!(missing.is_empty(), "skript utan test: {missing:?}");
}

// ---------------------------------------------------------------------------
// example1.vbs, example2.vbs, example3.vbs (inloggning)
// ---------------------------------------------------------------------------

/// Enhet som frågar efter användarnamn och lösenord.
fn login_device() -> common::Device {
    Box::new(|line: &str| match line {
        "" => "\r\nlogin: ".into(),
        "username" => "username\r\nPassword: ".into(),
        _ => "\r\nWelcome\r\n$ ".into(),
    })
}

#[test]
fn example1_logs_in() {
    let Some(opts) = load("example1.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true).with_device(login_device())]);
    let r = run(&host, opts);
    wait_waiting(&host, &r, 0);
    host.emit(0, "Login: ");
    finish(&r).unwrap();
    assert_eq!(host.sent(0), "username\rpassword\r");
}

#[test]
fn example2_prompts_for_password() {
    let Some(opts) = load("example2.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true).with_device(login_device())]);
    host.answer_prompt(Some("hemligt"));
    let r = run(&host, opts);
    wait_waiting(&host, &r, 0);
    host.emit(0, "login: ");
    finish(&r).unwrap();
    assert_eq!(host.sent(0), "username\rhemligt\r");
    let rec = host.rec.lock().unwrap();
    assert_eq!(
        rec.prompts,
        vec![("Please enter your password:".into(), "Enter Password".into(), String::new(), true)]
    );
}

#[test]
fn example3_kicks_host_when_no_login_prompt() {
    let Some(opts) = load("example3.vbs") else { return };
    // Ingen inloggningsprompt först: efter 5 s skickas CR och prompten kommer.
    let host = FakeHost::new(vec![FakeTab::new("srv", true).with_device(login_device())]);
    finish(&run(&host, opts.clone())).unwrap();
    assert_eq!(host.sent(0), "\rusername\rpassword\r");

    // Prompten finns direkt: ingen extra CR.
    let host = FakeHost::new(vec![FakeTab::new("srv", true).with_device(login_device())]);
    let r = run(&host, opts);
    wait_waiting(&host, &r, 0);
    host.emit(0, "login: ");
    finish(&r).unwrap();
    assert_eq!(host.sent(0), "username\rpassword\r");
}

// ---------------------------------------------------------------------------
// SendCommandToAllTabs.vbs
// ---------------------------------------------------------------------------

fn three_tabs() -> Arc<FakeHost> {
    let host = FakeHost::new(vec![
        FakeTab::new("router1", true),
        FakeTab::new("offline", false),
        FakeTab::new("router3", true),
    ]);
    *host.active.lock().unwrap() = 2;
    host
}

#[test]
fn send_command_to_all_tabs_confirmed() {
    let Some(opts) = load("SendCommandToAllTabs.vbs") else { return };
    let host = three_tabs();
    host.answer_box(consts::IDYES);
    finish(&run(&host, opts)).unwrap();

    let rec = host.rec.lock().unwrap();
    assert_eq!(rec.prompts.len(), 1);
    assert_eq!(rec.prompts[0].1, "Send To All Connected Tabs");
    assert_eq!(rec.prompts[0].2, "ls -alR");
    assert!(!rec.prompts[0].3);
    assert_eq!(rec.messages[0].1, "Send Command To All Tabs - Confirm");
    assert_eq!(rec.messages[0].2, consts::BUTTON_YESNO);
    assert!(rec.messages[0].0.ends_with("__ALL__ tabs?\r\n\r\nls -alR"), "{}", rec.messages[0].0);
    assert_eq!(rec.activations, vec![0, 1, 2, 2]);
    assert_eq!(
        rec.messages[1].0,
        "The following command was sent to all connected tabs:\r\n\tls -alR\r\n\r\n\
The following tabs did not receive the command because\r\n\
they were not connected at the time:\r\n\t2"
    );
    drop(rec);
    assert_eq!(host.sent(0), "ls -alR\r");
    assert_eq!(host.sent(1), "");
    assert_eq!(host.sent(2), "ls -alR\r");
}

#[test]
fn send_command_to_all_tabs_declined_and_cancelled() {
    let Some(opts) = load("SendCommandToAllTabs.vbs") else { return };
    let host = three_tabs();
    host.answer_prompt(Some("show version"));
    host.answer_box(consts::IDNO);
    finish(&run(&host, opts.clone())).unwrap();
    assert_eq!(host.messages().len(), 1);
    assert!(host.messages()[0].ends_with("show version"));

    host.answer_prompt(None);
    finish(&run(&host, opts)).unwrap();
    assert_eq!(host.messages().len(), 1, "inget nytt meddelande efter avbrott");
    for t in 0..3 {
        assert_eq!(host.sent(t), "");
    }
}

// ---------------------------------------------------------------------------
// AutoResponder.vbs
// ---------------------------------------------------------------------------

#[test]
fn auto_responder_answers_triggers_until_stopped() {
    let Some(opts) = load("AutoResponder.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    let r = run(&host, opts);
    let mut expected = String::new();
    for n in 1..=9 {
        wait_waiting(&host, &r, 0);
        host.emit(0, &format!("some output\r\nWaiting for {n}\r\n"));
        // nIndex är 1-baserat och fältet 0-baserat: "Waiting for n" besvaras
        // med "Command n" (rätt i VBScript-versionen).
        expected.push_str(&format!("Command {n}\r"));
        let want = expected.clone();
        host.wait_until("svar", Duration::from_secs(30), |h| h.sent(0) == want);
    }
    wait_waiting(&host, &r, 0);
    assert!(r.finished().is_none());
    r.stop();
    assert_eq!(finish(&r), Err(STOPPED_MESSAGE.to_string()));
}

#[test]
fn auto_responder_ends_when_session_disconnects() {
    let Some(opts) = load("AutoResponder.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    let r = run(&host, opts);
    wait_waiting(&host, &r, 0);
    host.emit(0, "Waiting for 3");
    host.wait_until("svar", Duration::from_secs(30), |h| h.sent(0) == "Command 3\r");
    wait_waiting(&host, &r, 0);
    host.set_connected(0, false);
    let err = finish(&r).unwrap_err();
    assert!(err.contains("not connected") && err.contains("AutoResponder.vbs("), "{err}");
}

#[test]
fn auto_responder_requires_connection() {
    let Some(opts) = load("AutoResponder.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", false)]);
    finish(&run(&host, opts)).unwrap();
    assert!(host.messages()[0].contains("launched after a valid connection"));
    assert_eq!(host.sent(0), "");
}

// ---------------------------------------------------------------------------
// BasicReadStringExample.vbs
// ---------------------------------------------------------------------------

const LS_COLOR: &str = "total 8\r\n\
-rw-r--r-- 1 user user 12 Jan  1 12:00 \x1b[01;32mrun.sh\x1b[0m\r\n\
drwxr-xr-x 2 user user 40 Jan  1 12:00 \x1b[01;34mdocs\x1b[0m\r\n";

#[test]
fn basic_read_string_example() {
    let Some(opts) = load("BasicReadStringExample.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("linux", true).with_device(Box::new(
        |line: &str| {
            assert_eq!(line, "ls -l");
            format!("ls -l\r\n{LS_COLOR}[user@box ~]-> ")
        },
    ))]);
    finish(&run(&host, opts)).unwrap();
    assert_eq!(host.sent(0), "ls -l\r");
    assert_eq!(
        host.messages(),
        vec![
            "total 8\r\n\
-rw-r--r-- 1 user user 12 Jan  1 12:00 run.sh\r\n\
drwxr-xr-x 2 user user 40 Jan  1 12:00 docs\r\n[user@box ~"
        ]
    );
}

// ---------------------------------------------------------------------------
// CopyOutputToClipboard.vbs
// ---------------------------------------------------------------------------

/// Cisco PIX-liknande enhet med lägen: > , # och (config)#.
fn pix_device() -> common::Device {
    let mut mode = 0;
    Box::new(move |line: &str| {
        let (out, next): (&str, i32) = match (mode, line) {
            (0, "enable") => ("", 1),
            (1, _) => ("", 2),
            (2, "configure terminal") => ("", 3),
            (3, "pager 0") => ("", 3),
            (3, "show config") => ("hostname pix\r\ninterface ethernet0 auto", 3),
            (3, "show serial") => ("Serial Number: 480430455", 3),
            (3, "show sysopt") => ("sysopt connection tcpmss 1380", 3),
            (3, "exit") => ("", 2),
            (2, "exit") => ("", 0),
            _ => ("% Invalid input", mode),
        };
        mode = next;
        let echo = if mode == 2 && line.is_empty() { String::new() } else { line.to_owned() };
        let prompt = match mode {
            0 => "pix> ",
            1 => "Password: ",
            2 => "pix# ",
            _ => "pix(config)# ",
        };
        if out.is_empty() {
            format!("{echo}\r\n{prompt}")
        } else {
            format!("{echo}\r\n{out}\r\n{prompt}")
        }
    })
}

#[test]
fn copy_output_to_clipboard() {
    let Some(opts) = load("CopyOutputToClipboard.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("pix", true).with_device(pix_device())]);
    finish(&run(&host, opts)).unwrap();

    assert_eq!(
        host.sent(0),
        "enable\r\rconfigure terminal\rpager 0\rshow config\rshow serial\rshow sysopt\rexit\rexit\r"
    );
    // Fångsten efter ekots CR börjar med LF; Replace(LF CR → CRLF) slår
    // ihop "\n" + "\r\n" mellan fångsterna.
    let expected = "\nhostname pix\r\ninterface ethernet0 auto\r\npix\
\nSerial Number: 480430455\r\npix\
\nsysopt connection tcpmss 1380\r\npix"
        .replace("\n\r", "\r\n");
    assert_eq!(host.rec.lock().unwrap().clipboard, expected);
    // MsgBox går via värden.
    assert_eq!(
        host.messages(),
        vec![format!("Text is now in the clipboard: \r\n\r\n{expected}")]
    );
}

#[test]
fn copy_output_to_clipboard_requires_connection() {
    let Some(opts) = load("CopyOutputToClipboard.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("pix", false)]);
    finish(&run(&host, opts)).unwrap();
    assert!(host.messages()[0].contains("requires a valid connection"));
    assert_eq!(host.rec.lock().unwrap().clipboard, "");
}

// ---------------------------------------------------------------------------
// AddCommentToLogFile.vbs
// ---------------------------------------------------------------------------

#[test]
fn add_comment_to_log_file() {
    let Some(opts) = load("AddCommentToLogFile.vbs") else { return };
    let dir = temp_dir("vbs-addcomment");
    let log = dir.join("session.log");
    std::fs::write(&log, "existing log line\r\n").unwrap();
    let mut tab = FakeTab::new("srv", true);
    tab.log_file = Some(log.clone());
    tab.logging = true;
    let host = FakeHost::new(vec![tab]);
    // InputBox går via värden; "\r\n" i svaret blir radbrytningar.
    host.answer_prompt(Some(r"first line\r\nsecond line"));
    finish(&run(&host, opts)).unwrap();

    let rec = host.rec.lock().unwrap();
    assert!(rec.prompts[0].0.starts_with("Add comment to log file"), "{:?}", rec.prompts);
    assert_eq!(rec.prompts[0].1.lines().next(), Some("Add Comment To SecureCRT Log File"));
    assert_eq!(rec.logging_calls, vec![(0, false, false), (0, true, true)]);
    drop(rec);
    let content = std::fs::read_to_string(&log).unwrap();
    assert!(content.starts_with("existing log line\r\n\r\n/****"), "{content:?}");
    assert!(content.contains(": \r\n* first line\r\n* second line\r\n/****"), "{content:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn add_comment_to_log_file_without_log_file_or_with_cancel() {
    let Some(opts) = load("AddCommentToLogFile.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    finish(&run(&host, opts.clone())).unwrap();
    assert!(host.messages()[0].contains("requires a session configuration in which a log file is defined"));

    let dir = temp_dir("vbs-addcomment-cancel");
    let log = dir.join("s.log");
    std::fs::write(&log, "x\n").unwrap();
    let mut tab = FakeTab::new("srv", true);
    tab.log_file = Some(log.clone());
    let host = FakeHost::new(vec![tab]);
    host.answer_prompt(None);
    finish(&run(&host, opts)).unwrap();
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "x\n");
    assert_eq!(host.rec.lock().unwrap().logging_calls, vec![(0, false, false)]);
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// SaveSelectedTextToFile.vbs
// ---------------------------------------------------------------------------

#[test]
fn save_selected_text_to_file_write_append_cancel() {
    let Some(mut opts) = load("SaveSelectedTextToFile.vbs") else { return };
    let (home, docs) = with_home(&mut opts, "vbs-savesel");
    let file = docs.join("MyFile.txt");
    let file_s = file.to_string_lossy().into_owned();
    let mut tab = FakeTab::new("srv", true);
    tab.selection = "line one\nline two".into();
    let host = FakeHost::new(vec![tab]);

    // InputBox föreslår "Mina dokument\MyFile.txt"; värden svarar med förvalet.
    finish(&run(&host, opts.clone())).unwrap();
    {
        let rec = host.rec.lock().unwrap();
        assert_eq!(rec.prompts[0].1, "SecureCRT - Save Selected Text To File");
        assert_eq!(rec.prompts[0].2, file_s);
        assert_eq!(rec.messages[0].0, format!("Wrote 17 bytes to file:\r\n\r\n{file_s}"));
        assert_eq!(rec.opened, vec![file.clone()]);
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "line one\nline two\r\n");

    // Filen finns: "Nej" = lägg till.
    host.answer_box(consts::IDNO);
    finish(&run(&host, opts.clone())).unwrap();
    {
        let rec = host.rec.lock().unwrap();
        assert_eq!(rec.messages[1].2, consts::BUTTON_YESNOCANCEL);
        assert!(rec.messages[1].0.starts_with("Do you want to replace the contents of"));
        assert!(rec.messages[2].0.starts_with("Appended 17 bytes"));
    }
    let both = "line one\nline two\r\nline one\nline two\r\n";
    assert_eq!(std::fs::read_to_string(&file).unwrap(), both);

    // "Avbryt" lämnar filen orörd.
    host.answer_box(consts::IDCANCEL);
    finish(&run(&host, opts)).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), both);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn save_selected_text_to_file_nothing_selected() {
    let Some(opts) = load("SaveSelectedTextToFile.vbs") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    finish(&run(&host, opts)).unwrap();
    assert_eq!(host.messages(), vec!["Nothing to save!"]);
    assert!(host.rec.lock().unwrap().prompts.is_empty());
}

// ---------------------------------------------------------------------------
// GoogleSelectedText.vbs
// ---------------------------------------------------------------------------

#[test]
fn google_selected_text_opens_url_via_host() {
    let Some(opts) = load("GoogleSelectedText.vbs") else { return };
    let mut tab = FakeTab::new("srv", true);
    tab.selection = "  kernel panic  ".into();
    let host = FakeHost::new(vec![tab, FakeTab::new("empty", true)]);
    finish(&run(&host, opts.clone())).unwrap();
    *host.active.lock().unwrap() = 1;
    finish(&run(&host, opts)).unwrap();
    assert_eq!(
        host.rec.lock().unwrap().opened,
        vec![
            PathBuf::from("http://www.google.com/search?hl=en&q=kernel panic"),
            PathBuf::from("http://www.google.com/"),
        ]
    );
}

// ---------------------------------------------------------------------------
// LogOutputOfSpecificCommand-UseReadString.vbs
// ---------------------------------------------------------------------------

#[test]
fn log_output_of_specific_command() {
    let Some(mut opts) = load("LogOutputOfSpecificCommand-UseReadString.vbs") else { return };
    let (home, docs) = with_home(&mut opts, "vbs-logoutput");
    let prompt = "[user@box ~]$ ";
    let device = shell_device(
        prompt,
        vec![
            ("pwd", "/home/user"),
            ("ls -lR --color /tmp", "/tmp:\r\ntotal 0\r\n\x1b[01;34msub\x1b[0m"),
            ("ps -eaf | grep vshelld", "root 123 1 0 vshelld"),
            ("tail -100 /var/log/messages", "Nov 23 boot ok"),
        ],
    );
    let host = FakeHost::new(vec![FakeTab::new("linux", true).with_screen(prompt).with_device(device)]);
    finish(&run(&host, opts)).unwrap();

    assert_eq!(
        host.sent(0),
        "pwd\rls -lR --color /tmp\rps -eaf | grep vshelld\rtail -100 /var/log/messages\r"
    );
    let read = |n: u32| std::fs::read_to_string(docs.join(format!("Command#{n:02}_Results.txt"))).unwrap();
    assert_eq!(read(1), "Results of command: pwd\r\n/home/user\r\n\r\n");
    assert_eq!(read(2), "Results of command: ls -lR --color /tmp\r\n/tmp:\r\ntotal 0\r\nsub\r\n\r\n");
    assert_eq!(read(3), "Results of command: ps -eaf | grep vshelld\r\nroot 123 1 0 vshelld\r\n\r\n");
    assert_eq!(read(4), "Results of command: tail -100 /var/log/messages\r\nNov 23 boot ok\r\n\r\n");
    // `explorer /e,/select,"…Command#01_Results.txt"` visar katalogen via värden.
    assert_eq!(host.rec.lock().unwrap().opened, vec![docs]);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn log_output_of_specific_command_requires_connection() {
    let Some(mut opts) = load("LogOutputOfSpecificCommand-UseReadString.vbs") else { return };
    let (home, _) = with_home(&mut opts, "vbs-logoutput-nc");
    let host = FakeHost::new(vec![FakeTab::new("linux", false)]);
    finish(&run(&host, opts)).unwrap();
    assert_eq!(host.messages(), vec!["Not Connected.  Please connect before running this script."]);
    let _ = std::fs::remove_dir_all(home);
}

// ---------------------------------------------------------------------------
// ConnectToMultipleSessionsAndSendCommands.vbs
// ---------------------------------------------------------------------------

#[test]
fn connect_to_multiple_sessions_and_send_commands() {
    let Some(mut opts) = load("ConnectToMultipleSessionsAndSendCommands.vbs") else { return };
    let (home, docs) = with_home(&mut opts, "vbs-multisession");
    std::fs::write(docs.join("SessionList.txt"), "router1\r\n\r\nbadhost\r\n  router2  \r\n").unwrap();

    let host = FakeHost::new(vec![FakeTab::new("", false)]);
    let commands = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let cmds = commands.clone();
    host.set_connector(move |spec| {
        let name = spec
            .strip_prefix("/S \"")
            .and_then(|s| s.strip_suffix('"'))
            .ok_or_else(|| format!("okänd syntax: {spec}"))?;
        if name == "badhost" {
            return Err("Unable to resolve hostname badhost".into());
        }
        let prompt = format!("{name}$ ");
        let mut shell = shell_device(
            &prompt,
            vec![("ls -l", "total 0"), ("pwd", "/home/admin"), ("who", "admin pts/0")],
        );
        let (cmds, name2) = (cmds.clone(), name.to_owned());
        let dev: common::Device = Box::new(move |line: &str| {
            cmds.lock().unwrap().push(format!("{name2}: {line}"));
            shell(line)
        });
        Ok((name.to_owned(), dev, format!("Welcome to {name}\r\nLast login: never\r\n{prompt}")))
    });
    finish(&run(&host, opts)).unwrap();

    let rec = host.rec.lock().unwrap();
    let specs: Vec<_> = rec.connects.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(specs, vec!["/S \"router1\"", "/S \"badhost\"", "/S \"router2\""]);
    assert!(rec.connects.iter().all(|c| c.1 == ConnectTarget::Tab(0)));
    // Felet fångas med On Error Resume Next och Err.Description.
    assert_eq!(
        rec.messages.last().unwrap().0,
        "Tasks completed.  The following errors occurred:\r\n\r\n\
*** Error connecting to badhost: Unable to resolve hostname badhost"
    );
    assert!(rec.quit, "crt.Quit ska nå värden");
    drop(rec);
    assert_eq!(host.tabs.lock().unwrap().len(), 1);
    assert_eq!(
        *commands.lock().unwrap(),
        vec![
            "router1: ls -l",
            "router1: pwd",
            "router1: who",
            "router2: ls -l",
            "router2: pwd",
            "router2: who",
        ]
    );
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn connect_to_multiple_sessions_without_list_file() {
    let Some(mut opts) = load("ConnectToMultipleSessionsAndSendCommands.vbs") else { return };
    let (home, _) = with_home(&mut opts, "vbs-multisession-missing");
    let host = FakeHost::new(vec![FakeTab::new("", false)]);
    finish(&run(&host, opts)).unwrap();
    assert!(host.messages()[0].starts_with("Session list file not found:"));
    assert!(host.rec.lock().unwrap().connects.is_empty());
    let _ = std::fs::remove_dir_all(home);
}
