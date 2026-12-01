//! VRALib ("VRALib Objects Reference"): `VRALib.Connection` med
//! IRemoteExecute/ITextStream/IFileSystemObject, `VRALib.GlobalConfig` och
//! `VRALib.HostKeyDatabase` – samma skript i Python, VBScript och JScript mot en riktig
//! OpenSSH-server (`REMOTISH_TEST_SSH=värd,port,användare,lösenord`).

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{FakeHost, FakeTab, fake_known_hosts, finish, temp_dir};
use remotish_pyscript::{ScriptOptions, ScriptRun};

fn ssh_env() -> Option<(String, u16, String, String)> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_SSH") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men REMOTISH_TEST_SSH är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_SSH är inte satt");
        return None;
    };
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some((p[0].into(), p[1].parse().unwrap(), p[2].into(), p[3].into()))
}

/// Argumenten skripten får: värd, port, användare, lösenord, db1 (tom), db2 (tom), lokal fil,
/// publik nyckelfil (serverns), nedladdningsmapp.
struct Fixture {
    args: Vec<String>,
    db1: PathBuf,
    db2: PathBuf,
    download: PathBuf,
}

fn fixture(lang: &str, pub_key: &Path) -> Option<Fixture> {
    let (host, port, user, pw) = ssh_env()?;
    let dir = temp_dir(&format!("vralib-{lang}"));
    let local = dir.join("upp ladda.txt");
    std::fs::write(&local, "rad ett\nåäö\n").unwrap();
    let download = dir.join("ned");
    std::fs::create_dir_all(&download).unwrap();
    let (db1, db2) = (dir.join("known_hosts1"), dir.join("known_hosts2"));
    let args = vec![
        host,
        port.to_string(),
        user,
        pw,
        db1.display().to_string(),
        db2.display().to_string(),
        local.display().to_string(),
        pub_key.display().to_string(),
        download.display().to_string(),
    ];
    Some(Fixture { args, db1, db2, download })
}

/// Serverns publika värdnyckel (hämtas en gång med VRALib själv och AutoAcceptHostKey).
fn server_pub_key() -> Option<PathBuf> {
    static KEY: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let (host, port, user, pw) = ssh_env()?;
        let dir = temp_dir("vralib-key");
        let db = dir.join("kh");
        let host_ = FakeHost::new(vec![FakeTab::new("t1", true)]);
        let src = format!(
            "import win32com.client\nc = win32com.client.Dispatch('VRALib.Connection')\nc.HostKeyDatabasePath = r'{}'\nc.AutoAcceptHostKey = True\nc.Username = '{user}'\nc.Password = '{pw}'\nc.Connect('{host}:{port}')\nc.Disconnect()\n",
            db.display()
        );
        let run = host_.run_source(&src);
        finish(&run).unwrap();
        let line = std::fs::read_to_string(&db).unwrap();
        let (_, key) = line.trim().split_once(' ').unwrap();
        let file = dir.join("server.pub");
        std::fs::write(&file, format!("{key} server\n")).unwrap();
        Some(file)
    })
    .clone()
}

const PY: &str = r#"
import win32com.client
a = [crt.Arguments.GetArg(i) for i in range(crt.Arguments.Count)]
host, port, user, pw, db1, db2, local, pubkey, down = a
def say(x):
    crt.Dialog.MessageBox(str(x))

gc = win32com.client.Dispatch("VRALib.GlobalConfig")
say(gc.HostKeyDatabase.Path)
say(gc.CommonHostKeyDatabase.Path.lower().endswith("known_hosts"))

c = win32com.client.Dispatch("VRALib.Connection")
c.HostKeyDatabasePath = db1
c.Hostname = host
c.Port = int(port)
c.Username = user
c.Password = pw
c.AuthenticationMethods = "password,keyboard-interactive"
try:
    c.Connect()
    say("ansluten utan känd nyckel")
except ScriptError as e:
    say("nekad: " + str(e))
c.AutoAcceptHostKey = True
c.Connect()
say("ansluten " + str(c.IsConnected))
say(c.RemoteProduct + " " + str("curve25519-sha256" in c.ServerKexAlgorithms) + " " + str(c.RemoteIdentString.startswith("SSH-2.0-")))
try:
    c.Hostname = "annan"
except ScriptError as e:
    say("skrivskydd")

x = c.CreateExec()
x.UsePty = False
x.Command = "echo hej; echo fel 1>&2; exit 3"
x.Begin()
say("[%s|%s|%d|%d]" % (x.StdOut.ReadAll(), x.StdErr.ReadAll(), x.ExitCode, x.Status))
y = c.Exec("printf 'a\\nb\\nc'")
o = y.StdOut
say(o.ReadLine() + "/" + o.ReadLine() + "/" + str(o.Line) + "/" + o.ReadAll() + "/" + str(o.AtEndOfStream))

sh = c.Shell(False)
sh.StdIn.WriteLine("echo $((6*7))")
out = sh.StdOut
out.ReadTimeOut = 15000
say(out.ReadLine())
sh.StdIn.WriteLine("echo start; sleep 1; echo SLUT")
say(out.ReadUntil(["SLUT", "aldrig"]).strip())
out.ReadTimeOut = 0
rest = out.ReadLine()
say(out.ReadLine() + "|" + str(out.LastReadTimedOut))
sh.StdIn.WriteLine("exit 0")
sh.Wait()
say("skal " + str(sh.Status))

fs = c.FileSystemObject
tmp = fs.GetTempFolder(True)
fs.ChangeDirectory(tmp)
fs.Put(local, "fil.txt")
say(str(fs.FileExists("fil.txt")) + " " + str(fs.FolderExists("fil.txt")))
fs.CreateFolder("sub")
fs.MoveFile("fil.txt", "sub")
fs.Get(tmp + "/sub/*.txt", down)
t = fs.CreateTextFile("ny.txt")
t.WriteLine("skrivet")
t.Close()
say(fs.OpenTextFile("ny.txt").ReadAll().strip())
try:
    fs.CreateTextFile("ny.txt")
except ScriptError as e:
    say("finns redan")
fs.DeleteFile("ny.txt")
fs.DeleteFolder(tmp, True)
say(fs.FolderExists(tmp))
try:
    fs.Stat("x")
except ScriptError as e:
    say("stöds inte")
c.Disconnect()
say("frånkopplad " + str(c.IsConnected))

h = win32com.client.Dispatch("VRALib.HostKeyDatabase")
h.Path = db2
h.AddKey(host + ":" + port, "", pubkey)
c2 = win32com.client.Dispatch("VRALib.Connection")
c2.HostKeyDatabasePath = db2
c2.Username = user
c2.Password = pw
c2.Connect(host + ":" + port)
say("med AddKey " + str(c2.IsConnected))
c2.Disconnect()
"#;

const VBS: &str = r#"# $language = "VBScript"
Sub Say(x)
  crt.Dialog.MessageBox CStr(x)
End Sub
Function B(x)
  If x Then B = "True" Else B = "False"
End Function

Sub Main
  host = crt.Arguments(0) : port = crt.Arguments(1) : user = crt.Arguments(2) : pw = crt.Arguments(3)
  db1 = crt.Arguments(4) : db2 = crt.Arguments(5) : local = crt.Arguments(6) : pubkey = crt.Arguments(7) : down = crt.Arguments(8)

  Set gc = CreateObject("VRALib.GlobalConfig")
  Say gc.HostKeyDatabase.Path
  Say B(LCase(Right(gc.CommonHostKeyDatabase.Path, 11)) = "known_hosts")

  Set c = CreateObject("VRALib.Connection")
  c.HostKeyDatabasePath = db1
  c.Hostname = host
  c.Port = CLng(port)
  c.Username = user
  c.Password = pw
  c.AuthenticationMethods = "password,keyboard-interactive"
  On Error Resume Next
  c.Connect
  If Err.Number <> 0 Then Say "nekad: " & Err.Description Else Say "ansluten utan känd nyckel"
  On Error GoTo 0
  c.AutoAcceptHostKey = True
  c.Connect
  Say "ansluten " & B(c.IsConnected)
  Say c.RemoteProduct & " " & B(InStr(c.ServerKexAlgorithms, "curve25519-sha256") > 0) & " " & B(Left(c.RemoteIdentString, 8) = "SSH-2.0-")
  On Error Resume Next
  c.Hostname = "annan"
  If Err.Number <> 0 Then Say "skrivskydd"
  On Error GoTo 0

  Set x = c.CreateExec
  x.UsePty = False
  x.Command = "echo hej; echo fel 1>&2; exit 3"
  x.Begin
  Say "[" & x.StdOut.ReadAll & "|" & x.StdErr.ReadAll & "|" & x.ExitCode & "|" & x.Status & "]"
  Set y = c.Exec("printf 'a\nb\nc'")
  Set o = y.StdOut
  l1 = o.ReadLine : l2 = o.ReadLine
  Say l1 & "/" & l2 & "/" & o.Line & "/" & o.ReadAll & "/" & B(o.AtEndOfStream)

  Set sh = c.Shell(False)
  sh.StdIn.WriteLine "echo $((6*7))"
  Set out = sh.StdOut
  out.ReadTimeOut = 15000
  Say out.ReadLine
  sh.StdIn.WriteLine "echo start; sleep 1; echo SLUT"
  Say Trim(Replace(out.ReadUntil(Array("SLUT", "aldrig")), vbLf, " "))
  out.ReadTimeOut = 0
  rest = out.ReadLine
  Say out.ReadLine & "|" & B(out.LastReadTimedOut)
  sh.StdIn.WriteLine "exit 0"
  sh.Wait
  Say "skal " & sh.Status

  Set fs = c.FileSystemObject
  tmp = fs.GetTempFolder(True)
  fs.ChangeDirectory tmp
  fs.Put local, "fil.txt"
  Say B(fs.FileExists("fil.txt")) & " " & B(fs.FolderExists("fil.txt"))
  fs.CreateFolder "sub"
  fs.MoveFile "fil.txt", "sub"
  fs.Get tmp & "/sub/*.txt", down
  Set t = fs.CreateTextFile("ny.txt")
  t.WriteLine "skrivet"
  t.Close
  Say Trim(Replace(fs.OpenTextFile("ny.txt").ReadAll, vbLf, ""))
  On Error Resume Next
  fs.CreateTextFile "ny.txt"
  If Err.Number <> 0 Then Say "finns redan"
  On Error GoTo 0
  fs.DeleteFile "ny.txt"
  fs.DeleteFolder tmp, True
  Say B(fs.FolderExists(tmp))
  On Error Resume Next
  Set st = fs.Stat("x")
  If Err.Number <> 0 Then Say "stöds inte"
  On Error GoTo 0
  c.Disconnect
  Say "frånkopplad " & B(c.IsConnected)

  Set h = CreateObject("VRALib.HostKeyDatabase")
  h.Path = db2
  h.AddKey host & ":" & port, "", pubkey
  Set c2 = CreateObject("VRALib.Connection")
  c2.HostKeyDatabasePath = db2
  c2.Username = user
  c2.Password = pw
  c2.Connect host & ":" & port
  Say "med AddKey " & B(c2.IsConnected)
  c2.Disconnect
End Sub
"#;

const JS: &str = r#"# $language = "JScript"
function say(x) { crt.Dialog.MessageBox(String(x)); }
function B(x) { return x ? "True" : "False"; }

function main() {
  var a = [];
  for (var i = 0; i < crt.Arguments.Count; i++) a.push(crt.Arguments.GetArg(i));
  var host = a[0], port = a[1], user = a[2], pw = a[3], db1 = a[4], db2 = a[5], local = a[6], pubkey = a[7], down = a[8];

  var gc = new ActiveXObject("VRALib.GlobalConfig");
  say(gc.HostKeyDatabase.Path);
  say(B(/known_hosts$/i.test(gc.CommonHostKeyDatabase.Path)));

  var c = new ActiveXObject("VRALib.Connection");
  c.HostKeyDatabasePath = db1;
  c.Hostname = host;
  c.Port = parseInt(port, 10);
  c.Username = user;
  c.Password = pw;
  c.AuthenticationMethods = "password,keyboard-interactive";
  try { c.Connect(); say("ansluten utan känd nyckel"); } catch (e) { say("nekad: " + e.message); }
  c.AutoAcceptHostKey = true;
  c.Connect();
  say("ansluten " + B(c.IsConnected));
  say(c.RemoteProduct + " " + B(c.ServerKexAlgorithms.indexOf("curve25519-sha256") >= 0) + " " + B(c.RemoteIdentString.indexOf("SSH-2.0-") == 0));
  try { c.Hostname = "annan"; } catch (e) { say("skrivskydd"); }

  var x = c.CreateExec();
  x.UsePty = false;
  x.Command = "echo hej; echo fel 1>&2; exit 3";
  x.Begin();
  say("[" + x.StdOut.ReadAll() + "|" + x.StdErr.ReadAll() + "|" + x.ExitCode + "|" + x.Status + "]");
  var y = c.Exec("printf 'a\\nb\\nc'");
  var o = y.StdOut;
  var l1 = o.ReadLine(), l2 = o.ReadLine();
  say(l1 + "/" + l2 + "/" + o.Line + "/" + o.ReadAll() + "/" + B(o.AtEndOfStream));

  var sh = c.Shell(false);
  sh.StdIn.WriteLine("echo $((6*7))");
  var out = sh.StdOut;
  out.ReadTimeOut = 15000;
  say(out.ReadLine());
  sh.StdIn.WriteLine("echo start; sleep 1; echo SLUT");
  say(out.ReadUntil(["SLUT", "aldrig"]).replace(/\n/g, " ").replace(/^\s+|\s+$/g, ""));
  out.ReadTimeOut = 0;
  var rest = out.ReadLine();
  say(out.ReadLine() + "|" + B(out.LastReadTimedOut));
  sh.StdIn.WriteLine("exit 0");
  sh.Wait();
  say("skal " + sh.Status);

  var fs = c.FileSystemObject;
  var tmp = fs.GetTempFolder(true);
  fs.ChangeDirectory(tmp);
  fs.Put(local, "fil.txt");
  say(B(fs.FileExists("fil.txt")) + " " + B(fs.FolderExists("fil.txt")));
  fs.CreateFolder("sub");
  fs.MoveFile("fil.txt", "sub");
  fs.Get(tmp + "/sub/*.txt", down);
  var t = fs.CreateTextFile("ny.txt");
  t.WriteLine("skrivet");
  t.Close();
  say(fs.OpenTextFile("ny.txt").ReadAll().replace(/\s+$/, ""));
  try { fs.CreateTextFile("ny.txt"); } catch (e) { say("finns redan"); }
  fs.DeleteFile("ny.txt");
  fs.DeleteFolder(tmp, true);
  say(B(fs.FolderExists(tmp)));
  try { fs.Stat("x"); } catch (e) { say("stöds inte"); }
  c.Disconnect();
  say("frånkopplad " + B(c.IsConnected));

  var h = new ActiveXObject("VRALib.HostKeyDatabase");
  h.Path = db2;
  h.AddKey(host + ":" + port, "", pubkey);
  var c2 = new ActiveXObject("VRALib.Connection");
  c2.HostKeyDatabasePath = db2;
  c2.Username = user;
  c2.Password = pw;
  c2.Connect(host + ":" + port);
  say("med AddKey " + B(c2.IsConnected));
  c2.Disconnect();
}
"#;

fn run_lang(lang: &str, start: fn(ScriptOptions, Arc<dyn remotish_pyscript::ScriptHost>) -> ScriptRun, source: &str, file: &str) {
    let Some(key) = server_pub_key() else { return };
    let Some(f) = fixture(lang, &key) else { return };
    let host = FakeHost::new(vec![FakeTab::new("t1", true)]);
    let run = host.run_with(start, ScriptOptions { source: source.into(), path: file.into(), args: f.args.clone(), ..Default::default() });
    finish(&run).unwrap_or_else(|e| panic!("{lang}: {e}\n{:#?}", host.messages()));
    let m = host.messages();
    let expect: Vec<String> = vec![
        fake_known_hosts().display().to_string(),
        "True".into(),
        "nekad".into(),
        "ansluten True".into(),
        "OpenSSH True True".into(),
        "skrivskydd".into(),
        "[hej\n|fel\n|3|1]".into(),
        "a/b/3/c/True".into(),
        "42".into(),
        "start".into(),
        "|True".into(),
        "skal 1".into(),
        "True False".into(),
        "skrivet".into(),
        "finns redan".into(),
        "False".into(),
        "stöds inte".into(),
        "frånkopplad False".into(),
        "med AddKey True".into(),
    ];
    assert_eq!(m.len(), expect.len(), "{lang}: {m:#?}");
    for (i, (got, want)) in m.iter().zip(&expect).enumerate() {
        if want == "nekad" {
            assert!(got.starts_with("nekad: ") && got.contains("Okänd värdnyckel"), "{lang} #{i}: {got}");
        } else {
            assert_eq!(got, want, "{lang} #{i}");
        }
    }
    // AutoAcceptHostKey sparade nyckeln i db1; AddKey skrev db2; nedladdningen kom fram.
    let db1 = std::fs::read_to_string(&f.db1).unwrap();
    assert_eq!(db1.lines().count(), 1, "{db1}");
    assert!(std::fs::read_to_string(&f.db2).unwrap().contains(db1.split_once(' ').unwrap().1.trim()));
    assert_eq!(std::fs::read_to_string(f.download.join("fil.txt")).unwrap(), "rad ett\nåäö\n");
    assert!(!fake_known_hosts().exists(), "appens databas ska inte röras när HostKeyDatabasePath är satt");
}

#[test]
fn vralib_python() {
    run_lang("py", ScriptRun::start_with, PY, "vralib.py");
}

#[cfg(windows)]
#[test]
fn vralib_vbscript() {
    if !common::vbscript_or_skip() {
        return;
    }
    run_lang("vbs", ScriptRun::start_vbscript, VBS, "vralib.vbs");
}

#[cfg(windows)]
#[test]
fn vralib_jscript() {
    if !remotish_pyscript::jscript_available() {
        return;
    }
    run_lang("js", ScriptRun::start_jscript, JS, "vralib.js");
}

/// Stopp avbryter en VRALib-väntan (ReadLine utan tidsgräns).
#[test]
fn vralib_stop_interrupts_read() {
    let Some((host, port, user, pw)) = ssh_env() else { return };
    let dir = temp_dir("vralib-stop");
    let h = FakeHost::new(vec![FakeTab::new("t1", true)]);
    let src = format!(
        "import win32com.client\nc = win32com.client.Dispatch('VRALib.Connection')\nc.HostKeyDatabasePath = r'{}'\nc.AutoAcceptHostKey = True\nc.Username = '{user}'\nc.Password = '{pw}'\nc.Connect('{host}:{port}')\ncrt.Dialog.MessageBox('uppe')\nx = c.Exec('sleep 60', False)\nx.StdOut.ReadLine()\n",
        dir.join("kh").display()
    );
    let run = h.run_source(&src);
    h.wait_until("ansluten", std::time::Duration::from_secs(30), |h| !h.messages().is_empty());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let t = std::time::Instant::now();
    run.stop();
    assert_eq!(finish(&run).unwrap_err(), remotish_pyscript::STOPPED_MESSAGE);
    assert!(t.elapsed() < std::time::Duration::from_secs(5));
}

/// Porten som sshd lyssnar på inne i testservern (linuxserver/openssh-server: 2222), ändras med
/// `REMOTISH_TEST_SSH_INNER_PORT`.
fn inner_port() -> u16 {
    std::env::var("REMOTISH_TEST_SSH_INNER_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(2222)
}

/// PortForwardObject i PortForwards (lokal och dynamisk SOCKS5) och RemoteForwards (på servern),
/// startade av `Connect`; `Stop`, `Remove` och `Count`.
#[test]
fn vralib_port_forwards_local_dynamic_and_remote() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;
    let Some((host, port, user, pw)) = ssh_env() else { return };
    let dir = temp_dir("vralib-pf");
    // Mål för fjärrforwarden: en lyssnare här.
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    let tport = target.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = target.accept() {
            let mut b = String::new();
            let _ = s.read_to_string(&mut b);
            let _ = tx.send(b);
        }
    });
    let h = FakeHost::new(vec![FakeTab::new("t1", true)]);
    let src = format!(
        r#"import win32com.client
D = win32com.client.Dispatch
c = D("VRALib.Connection")
c.HostKeyDatabasePath = r"{db}"
c.AutoAcceptHostKey = True
c.Username = "{user}"
c.Password = "{pw}"
pf = D("VRALib.PortForwardObject")
pf.Name = "ssh"
pf.BindAddress = "127.0.0.1:0"
pf.DestinationAddress = "127.0.0.1:{inner}"
dyn = D("VRALib.PortForwardObject")
dyn.BindAddress = "127.0.0.1:0"
dyn.DynamicForward = True
rf = D("VRALib.PortForwardObject")
rf.BindAddress = "127.0.0.1:0"
rf.DestinationAddress = "127.0.0.1:{tport}"
c.PortForwards.Add(pf)
c.PortForwards.Add(dyn)
c.RemoteForwards.Add(rf)
c.Connect("{host}:{port}")
crt.Dialog.MessageBox("%d %d %d %d %s" % (c.PortForwards.Count, c.PortForwards.Item(0).BoundPort, dyn.BoundPort, rf.BoundPort, c.PortForwards.Item(0).Name))
x = c.Exec("echo via-fjarr | nc -q1 127.0.0.1 %d 2>/dev/null || echo via-fjarr | nc 127.0.0.1 %d 2>/dev/null || bash -c 'echo via-fjarr > /dev/tcp/127.0.0.1/%d'" % (rf.BoundPort, rf.BoundPort, rf.BoundPort))
crt.Screen.WaitForString("klar")
pf.Stop()
c.PortForwards.Remove(0)
crt.Dialog.MessageBox("%d %s" % (c.PortForwards.Count, c.PortForwards.Item(0).DynamicForward))
c.Disconnect()
"#,
        db = dir.join("kh").display(),
        inner = inner_port()
    );
    let run = h.run_source(&src);
    h.wait_until("vidarebefordringarna startade", Duration::from_secs(40), |h| !h.messages().is_empty() || run.finished().is_some());
    if let Some(r) = run.finished() {
        panic!("skriptet slutade: {r:?}");
    }
    let m = h.messages()[0].clone();
    let p: Vec<&str> = m.split(' ').collect();
    assert_eq!((p[0], p[4]), ("2", "ssh"), "{m}");
    let (lport, dport, rport): (u16, u16, u16) = (p[1].parse().unwrap(), p[2].parse().unwrap(), p[3].parse().unwrap());
    assert!(lport > 0 && dport > 0 && rport > 0, "{m}");
    let banner = |s: &mut TcpStream| {
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut b = [0u8; 8];
        s.read_exact(&mut b).unwrap();
        String::from_utf8_lossy(&b).into_owned()
    };
    // Lokal forward till serverns egen sshd (porten i containern).
    let mut s = TcpStream::connect(("127.0.0.1", lport)).unwrap();
    assert_eq!(banner(&mut s), "SSH-2.0-");
    // Dynamisk forward: SOCKS5 CONNECT till samma sshd.
    let mut s = TcpStream::connect(("127.0.0.1", dport)).unwrap();
    s.write_all(&[5, 1, 0]).unwrap();
    let mut r = [0u8; 2];
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.read_exact(&mut r).unwrap();
    assert_eq!(r, [5, 0]);
    let ip = inner_port().to_be_bytes();
    s.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, ip[0], ip[1]]).unwrap();
    let mut r = [0u8; 10];
    s.read_exact(&mut r).unwrap();
    assert_eq!(r[1], 0, "SOCKS-svaret {r:?}");
    assert_eq!(banner(&mut s), "SSH-2.0-");
    // Fjärrforward: kommandot på servern ansluter till porten där, data kommer hit.
    let got = rx.recv_timeout(Duration::from_secs(20)).expect("fjärrforwarden förde inte fram något");
    assert_eq!(got.trim(), "via-fjarr");
    let f = run.feeder();
    h.wait_until("skriptet väntar", Duration::from_secs(30), |_| f.is_waiting(0));
    h.emit(0, "klar");
    finish(&run).unwrap();
    assert_eq!(h.messages()[1], "1 True");
    // Den stoppade lokala forwarden lyssnar inte längre.
    std::thread::sleep(Duration::from_millis(300));
    assert!(TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], lport)), Duration::from_secs(2)).is_err());
}
