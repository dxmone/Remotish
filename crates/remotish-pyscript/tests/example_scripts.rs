//! Integrationstester: kör de medföljande exempelskripten för crt-skript-API:t
//! **oförändrade**, direkt från installationskatalogen `SCRIPT_DIR` (de är
//! tredjepartsskript och kopieras aldrig in i repot), mot en skriptad fejkvärd.
//!
//! Saknas katalogen hoppas testerna över, utom när miljövariabeln
//! `REMOTISH_REQUIRE_INTEGRATION` är satt – då blir det fel.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use common::{FakeHost, FakeTab, finish, shell_device, temp_dir};
use remotish_pyscript::{ConnectTarget, STOPPED_MESSAGE, ScriptOptions, ScriptRun, consts};

const SCRIPT_DIR: &str = r"C:\Program Files\VanDyke Software\SecureCRT\Scripts";

/// Alla .py-skript som har ett test här. Testet `all_bundled_scripts_covered`
/// larmar om katalogen får fler.
const COVERED: &[&str] = &[
    "AddCommentToLogFile.py",
    "AutoResponder.py",
    "BasicReadStringExample.py",
    "ConnectToMultipleSessionsAndSendCommands.py",
    "CopyOutputToClipboard.py",
    "LogOutputOfSpecificCommand-UseReadString.py",
    "SaveSelectedTextToFile.py",
    "SendCommandToAllTabs.py",
];

fn script_dir() -> Option<PathBuf> {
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
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("kan inte läsa {}: {e}", path.display()));
    Some(ScriptOptions {
        source,
        path,
        ..Default::default()
    })
}

fn wait_waiting(host: &FakeHost, run: &ScriptRun, tab: usize) {
    let f = run.feeder();
    host.wait_until("skriptet väntar på data", Duration::from_secs(30), |_| f.is_waiting(tab));
}

#[test]
fn all_bundled_scripts_covered() {
    let Some(dir) = script_dir() else { return };
    let mut missing = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        if name.ends_with(".py") && !COVERED.contains(&name.as_str()) {
            missing.push(name);
        }
    }
    assert!(missing.is_empty(), "skript utan test: {missing:?}");
}

// ---------------------------------------------------------------------------
// SendCommandToAllTabs.py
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
    let Some(opts) = load("SendCommandToAllTabs.py") else { return };
    let host = three_tabs();
    host.answer_box(consts::IDYES);
    finish(&host.run(opts)).unwrap();

    // Prompt med förval "ls -al" (värden svarar med förvalet).
    let rec = host.rec.lock().unwrap();
    assert_eq!(rec.prompts.len(), 1);
    assert_eq!(rec.prompts[0].1, "Send To All Connected Tabs");
    assert_eq!(rec.prompts[0].2, "ls -al");
    assert_eq!(rec.messages[0].1, "Send Command To All Tabs - Confirm");
    assert_eq!(rec.messages[0].2, consts::BUTTON_YESNO);
    // Varje flik aktiveras i tur och ordning, sedan skriptets flik igen.
    assert_eq!(rec.activations, vec![0, 1, 2, 2]);
    let last = &rec.messages[1].0;
    assert!(last.contains("connected tabs:\n\tls -al"), "{last}");
    assert!(last.ends_with("they were not connected at the time:\n\t2"), "{last}");
    drop(rec);
    assert_eq!(host.sent(0), "ls -al\n");
    assert_eq!(host.sent(1), "");
    assert_eq!(host.sent(2), "ls -al\n");
}

#[test]
fn send_command_to_all_tabs_declined_and_cancelled() {
    let Some(opts) = load("SendCommandToAllTabs.py") else { return };
    let host = three_tabs();
    host.answer_prompt(Some("show version"));
    host.answer_box(consts::IDNO);
    finish(&host.run(opts.clone())).unwrap();
    assert_eq!(host.messages().len(), 1);
    assert!(host.messages()[0].ends_with("show version"));

    host.answer_prompt(None); // Avbryt i prompten
    finish(&host.run(opts)).unwrap();
    assert_eq!(host.messages().len(), 1, "inget nytt meddelande efter avbrott");
    for t in 0..3 {
        assert_eq!(host.sent(t), "");
    }
}

// ---------------------------------------------------------------------------
// AutoResponder.py
// ---------------------------------------------------------------------------

#[test]
fn auto_responder_answers_triggers_until_stopped() {
    let Some(opts) = load("AutoResponder.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    let run = host.run(opts);
    let mut expected = String::new();
    for n in 1..=9 {
        wait_waiting(&host, &run, 0);
        host.emit(0, &format!("some output\r\nWaiting for {n}\r\n"));
        // Skriptet indexerar svarslistan med WaitForStrings 1-baserade
        // returvärde, så "Waiting for n" besvaras med "Command n+1"
        // (som skriptet förväntar sig).
        expected.push_str(&format!("Command {}\n", n + 1));
        let want = expected.clone();
        host.wait_until("svar", Duration::from_secs(30), |h| h.sent(0) == want);
    }
    wait_waiting(&host, &run, 0);
    assert!(run.finished().is_none());
    run.stop();
    assert_eq!(finish(&run), Err(STOPPED_MESSAGE.to_string()));
}

#[test]
fn auto_responder_ends_when_session_disconnects() {
    let Some(opts) = load("AutoResponder.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    let run = host.run(opts);
    wait_waiting(&host, &run, 0);
    host.emit(0, "Waiting for 3");
    host.wait_until("svar", Duration::from_secs(30), |h| h.sent(0) == "Command 4\n");
    wait_waiting(&host, &run, 0);
    host.set_connected(0, false);
    let err = finish(&run).unwrap_err();
    assert!(err.contains("ScriptError") && err.contains("not connected"), "{err}");
}

#[test]
fn auto_responder_requires_connection() {
    let Some(opts) = load("AutoResponder.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", false)]);
    finish(&host.run(opts)).unwrap();
    assert!(host.messages()[0].contains("launched after a valid connection"));
    assert_eq!(host.sent(0), "");
}

// ---------------------------------------------------------------------------
// BasicReadStringExample.py
// ---------------------------------------------------------------------------

const LS_COLOR: &str = "total 8\r\n\
-rw-r--r-- 1 user user 12 Jan  1 12:00 \x1b[01;32mrun.sh\x1b[0m\r\n\
drwxr-xr-x 2 user user 40 Jan  1 12:00 \x1b[01;34mdocs\x1b[0m\r\n";

#[test]
fn basic_read_string_example() {
    let Some(opts) = load("BasicReadStringExample.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("linux", true).with_device(Box::new(
        |line: &str| {
            assert_eq!(line, "ls -l");
            format!("ls -l\r\n{LS_COLOR}[user@box ~]-> ")
        },
    ))]);
    finish(&host.run(opts)).unwrap();
    assert_eq!(host.sent(0), "ls -l\r\n");
    // IgnoreEscape = True: färgkoderna är borta; prompten före "]->" följer med.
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
// CopyOutputToClipboard.py
// ---------------------------------------------------------------------------

/// Cisco PIX-liknande enhet med lägen: > , # och (config)#.
fn pix_device() -> common::Device {
    let mut mode = 0; // 0 = user, 1 = lösenord, 2 = enable, 3 = config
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
    let Some(opts) = load("CopyOutputToClipboard.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("pix", true).with_device(pix_device())]);
    finish(&host.run(opts)).unwrap();

    assert_eq!(
        host.sent(0),
        "enable\r\rconfigure terminal\rpager 0\rshow config\rshow serial\rshow sysopt\rexit\rexit\r"
    );
    // Varje fångst är texten efter ekots '\r' fram till "(config)# ".
    let expected = "\nhostname pix\r\ninterface ethernet0 auto\r\npix\
\nSerial Number: 480430455\r\npix\
\nsysopt connection tcpmss 1380\r\npix"
        .replace("\n\r", "\r\n");
    assert_eq!(host.rec.lock().unwrap().clipboard, expected);
    assert_eq!(
        host.messages(),
        vec![format!("Text is now in the clipboard: \n\n{expected}")]
    );
}

#[test]
fn copy_output_to_clipboard_requires_connection() {
    let Some(opts) = load("CopyOutputToClipboard.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("pix", false)]);
    finish(&host.run(opts)).unwrap();
    assert!(host.messages()[0].contains("requires a valid connection"));
    assert_eq!(host.rec.lock().unwrap().clipboard, "");
}

// ---------------------------------------------------------------------------
// AddCommentToLogFile.py
// ---------------------------------------------------------------------------

#[test]
fn add_comment_to_log_file() {
    let Some(opts) = load("AddCommentToLogFile.py") else { return };
    let dir = temp_dir("addcomment");
    let log = dir.join("session.log");
    std::fs::write(&log, "existing log line\n").unwrap();
    let mut tab = FakeTab::new("srv", true);
    tab.log_file = Some(log.clone());
    tab.logging = true;
    let host = FakeHost::new(vec![tab]);
    host.answer_prompt(Some("first line\r\nsecond line"));
    finish(&host.run(opts)).unwrap();

    let rec = host.rec.lock().unwrap();
    assert_eq!(rec.prompts[0].1.lines().next(), Some("Add Comment To SecureCRT Log File"));
    // Loggningen stoppas, filen skrivs, loggningen startas igen i append-läge.
    assert_eq!(rec.logging_calls, vec![(0, false, false), (0, true, true)]);
    drop(rec);
    let content = std::fs::read_to_string(&log).unwrap().replace("\r\n", "\n");
    assert!(content.starts_with("existing log line\n\n/****"), "{content}");
    assert!(content.contains(": \n* first line\n* second line\n/****"), "{content}");
    // Tidsstämpel från datetime.now(), t.ex. "* 2026-11-23 10:11:12.123456: ".
    let stamp = content.lines().nth(3).unwrap();
    assert!(stamp.starts_with("* 20") && stamp.ends_with(": "), "{stamp}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn add_comment_to_log_file_without_log_file_or_with_cancel() {
    let Some(opts) = load("AddCommentToLogFile.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    finish(&host.run(opts.clone())).unwrap();
    assert!(host.messages()[0].contains("requires a session configuration in which a log file is defined"));

    let dir = temp_dir("addcomment-cancel");
    let log = dir.join("s.log");
    std::fs::write(&log, "x\n").unwrap();
    let mut tab = FakeTab::new("srv", true);
    tab.log_file = Some(log.clone());
    let host = FakeHost::new(vec![tab]);
    host.answer_prompt(None);
    finish(&host.run(opts)).unwrap();
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "x\n");
    // Avbrott: loggningen stoppades men startas inte om (som i originalet).
    assert_eq!(host.rec.lock().unwrap().logging_calls, vec![(0, false, false)]);
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// SaveSelectedTextToFile.py
// ---------------------------------------------------------------------------

#[test]
fn save_selected_text_to_file_write_then_append() {
    let Some(opts) = load("SaveSelectedTextToFile.py") else { return };
    let dir = temp_dir("savesel");
    let file = dir.join("MyFile.txt");
    let mut tab = FakeTab::new("srv", true);
    tab.selection = "line one\nline two".into();
    let host = FakeHost::new(vec![tab]);
    let file_s = file.to_string_lossy().into_owned();

    host.answer_prompt(Some(&file_s));
    finish(&host.run(opts.clone())).unwrap();
    {
        let rec = host.rec.lock().unwrap();
        assert_eq!(rec.prompts[0].2, "MyFile.txt");
        assert_eq!(rec.messages[0].0, format!("Wrote 17 bytes to file:\n\n{file_s}"));
        assert_eq!(rec.opened, vec![file.clone()]);
    }
    // Skriptet skriver os.linesep i textläge; precis som CPython på Windows
    // blir det "\r\r\n".
    let first = std::fs::read_to_string(&file).unwrap();
    assert_eq!(first, "line one\r\r\nline two\r\r\n");
    let first = first.replace('\r', "");
    assert_eq!(first, "line one\nline two\n");

    // Filen finns: svara "Nej" = lägg till.
    host.answer_prompt(Some(&file_s));
    host.answer_box(consts::IDNO);
    finish(&host.run(opts.clone())).unwrap();
    {
        let rec = host.rec.lock().unwrap();
        assert_eq!(rec.messages[1].1, "Replace contents");
        assert_eq!(rec.messages[1].2, consts::BUTTON_YESNOCANCEL);
        assert!(rec.messages[2].0.starts_with("Appended 17 bytes"));
    }
    let both = std::fs::read_to_string(&file).unwrap().replace('\r', "");
    assert_eq!(both, "line one\nline two\nline one\nline two\n");

    // "Avbryt" lämnar filen orörd.
    host.answer_prompt(Some(&file_s));
    host.answer_box(consts::IDCANCEL);
    finish(&host.run(opts)).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap().replace('\r', ""), both);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn save_selected_text_to_file_nothing_selected() {
    let Some(opts) = load("SaveSelectedTextToFile.py") else { return };
    let host = FakeHost::new(vec![FakeTab::new("srv", true)]);
    finish(&host.run(opts)).unwrap();
    assert_eq!(host.messages(), vec!["Nothing to save!"]);
    assert!(host.rec.lock().unwrap().prompts.is_empty());
}

// ---------------------------------------------------------------------------
// LogOutputOfSpecificCommand-UseReadString.py
// ---------------------------------------------------------------------------

#[test]
fn log_output_of_specific_command() {
    let Some(mut opts) = load("LogOutputOfSpecificCommand-UseReadString.py") else { return };
    let home = temp_dir("logoutput");
    opts.env = vec![("USERPROFILE".into(), home.to_string_lossy().into_owned())];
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
    finish(&host.run(opts)).unwrap();

    assert_eq!(
        host.sent(0),
        "pwd\rls -lR --color /tmp\rps -eaf | grep vshelld\rtail -100 /var/log/messages\r"
    );
    let dir = home.join("LogOutputOfSpecificCommand");
    let read = |n: u32| {
        std::fs::read_to_string(dir.join(format!("Command_{n:02}_Results.txt")))
            .unwrap()
            .replace("\r\n", "\n")
    };
    assert_eq!(read(1), "Results of command: pwd\n/home/user\n");
    assert_eq!(read(2), "Results of command: ls -lR --color /tmp\n/tmp:\ntotal 0\nsub\n");
    assert_eq!(read(3), "Results of command: ps -eaf | grep vshelld\nroot 123 1 0 vshelld\n");
    assert_eq!(read(4), "Results of command: tail -100 /var/log/messages\nNov 23 boot ok\n");
    // os.startfile(LOG_DIRECTORY) går via värden.
    assert_eq!(host.rec.lock().unwrap().opened, vec![dir]);
    let _ = std::fs::remove_dir_all(home);
}

// ---------------------------------------------------------------------------
// ConnectToMultipleSessionsAndSendCommands.py
// ---------------------------------------------------------------------------

#[test]
fn connect_to_multiple_sessions_and_send_commands() {
    let Some(mut opts) = load("ConnectToMultipleSessionsAndSendCommands.py") else { return };
    let home = temp_dir("multisession");
    std::fs::write(home.join("SessionList.txt"), "router1\n\nbadhost\nrouter2\n").unwrap();
    opts.env = vec![("USERPROFILE".into(), home.to_string_lossy().into_owned())];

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
            vec![
                ("ls -l", "total 0"),
                ("pwd", "/home/admin"),
                ("who", "admin pts/0"),
            ],
        );
        let (cmds, name2) = (cmds.clone(), name.to_owned());
        let dev: common::Device = Box::new(move |line: &str| {
            cmds.lock().unwrap().push(format!("{name2}: {line}"));
            shell(line)
        });
        Ok((name.to_owned(), dev, format!("Welcome to {name}\r\nLast login: never\r\n{prompt}")))
    });
    finish(&host.run(opts)).unwrap();

    let rec = host.rec.lock().unwrap();
    let specs: Vec<_> = rec.connects.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(specs, vec!["/S \"router1\"", "/S \"badhost\"", "/S \"router2\""]);
    assert!(rec.connects.iter().all(|c| c.1 == ConnectTarget::Tab(0)));
    assert_eq!(
        rec.messages.last().unwrap().0,
        "Tasks completed.  The following errors occurred:\n\n\
*** Error connecting to badhost: Unable to resolve hostname badhost"
    );
    assert!(rec.quit, "crt.Quit() ska nå värden");
    drop(rec);
    // Nedkopplade flikar återanvänds, så allt sker i flik 0.
    assert_eq!(host.tabs.lock().unwrap().len(), 1);
    assert!(!host.tabs.lock().unwrap()[0].connected);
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
    let Some(mut opts) = load("ConnectToMultipleSessionsAndSendCommands.py") else { return };
    let home = temp_dir("multisession-missing");
    opts.env = vec![("USERPROFILE".into(), home.to_string_lossy().into_owned())];
    let host = FakeHost::new(vec![FakeTab::new("", false)]);
    finish(&host.run(opts)).unwrap();
    assert!(host.messages()[0].starts_with("Session list file not found:"));
    assert!(host.rec.lock().unwrap().connects.is_empty());
    let _ = std::fs::remove_dir_all(home);
}
